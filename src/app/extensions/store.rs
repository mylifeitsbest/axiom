use std::{
    fs::{self, File},
    io::{self, Cursor, Read},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

const STORE_HOST: &str = "chromewebstore.google.com";
pub(super) const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
pub(super) const MAX_MANIFEST: u64 = 1024 * 1024;

#[derive(Debug)]
pub(crate) struct Package {
    stage: tempfile::TempDir,
    folder: PathBuf,
    pub(super) id: String,
    pub(super) info: Info,
    /// Начало сообщения, если WebView2 не загрузит расширение.
    pub(super) failure: &'static str,
}

#[derive(Debug, Serialize)]
pub(crate) struct Info {
    pub(super) name: String,
    hosts: Vec<String>,
    permissions: Vec<String>,
    /// Что не заработает в Axiom (расширения Firefox на API только Firefox).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) unsupported: Vec<String>,
}

impl Package {
    /// `stage` — временная папка загрузки, в ней `extension` — готовые файлы;
    /// `folder` — куда они переедут после «Установить».
    pub(super) fn new(
        stage: tempfile::TempDir,
        folder: PathBuf,
        id: String,
        info: Info,
        failure: &'static str,
    ) -> Self {
        Self {
            stage,
            folder,
            id,
            info,
            failure,
        }
    }

    pub(super) fn commit(self) -> Result<PathBuf> {
        if !self.folder.join("manifest.json").is_file() {
            fs::rename(self.stage.path().join("extension"), &self.folder)
                .context("Не удалось сохранить файлы расширения")?;
        }
        Ok(self.folder)
    }
}

pub(super) fn extension_id(page: &str) -> Option<String> {
    let url = Url::parse(page).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some(STORE_HOST)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut segments = url.path_segments()?;
    if segments.next() != Some("detail") {
        return None;
    }
    let first = segments.next()?;
    let id = segments.next().unwrap_or(first);
    if segments.next().is_some()
        || id.len() != 32
        || !id.bytes().all(|b| (b'a'..=b'p').contains(&b))
    {
        return None;
    }
    Some(id.to_owned())
}

pub(super) fn prepare(root: &Path, id: String, chromium: u64) -> Result<Package> {
    let parent = root.join("extension-store").join("google").join(&id);
    crate::storage::private_dir(&parent).context("Не удалось открыть хранилище расширений")?;
    let stage = tempfile::Builder::new()
        .prefix("download-")
        .tempdir_in(&parent)?;
    let downloaded = stage.path().join("extension.crx");
    let mut url = Url::parse("https://clients2.google.com/service/update2/crx")?;
    url.query_pairs_mut()
        .append_pair("response", "redirect")
        .append_pair("prodversion", &format!("{chromium}.0.0.0"))
        .append_pair("acceptformat", "crx3")
        .append_pair("x", &format!("id={id}&installsource=ondemand&uc"));

    let mut command = crate::update::curl();
    crate::net::route_curl(&mut command);
    let output = command
        .args([
            "--fail",
            "--location",
            "--max-redirs",
            "5",
            "--max-time",
            "120",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-filesize",
        ])
        .arg(MAX_DOWNLOAD.to_string())
        .arg("--output")
        .arg(&downloaded)
        .arg(url.as_str())
        .output()
        .context("Не удалось запустить загрузку")?;
    if !output.status.success() {
        // 22 — ответ 4xx/5xx: расширение убрали, оно платное или закрыто для этой версии.
        anyhow::bail!(if output.status.code() == Some(22) {
            "Chrome Web Store не выдал пакет: расширение недоступно для установки."
        } else {
            "Нет связи с Chrome Web Store. Проверьте подключение или включите прокси."
        });
    }
    let bytes = read_bounded(&downloaded, MAX_DOWNLOAD)?;
    let (archive, developer) = super::crx::verified_archive(&bytes, &id)?;
    let extracted = stage.path().join("extension");
    unpack(archive, &extracted, &["_metadata"]).context("Не удалось распаковать расширение")?;

    let manifest = extracted.join("manifest.json");
    let mut data = parse_manifest(&read_bounded(&manifest, MAX_MANIFEST)?)
        .context("Некорректный manifest.json")?;
    ensure!(
        data["manifest_version"].as_u64() == Some(3),
        "Эта версия WebView2 поддерживает установку из магазина для Manifest V3"
    );
    let info = describe(&extracted, &data, &id);
    // WebView2 loads an unpacked directory. The signed key preserves the official extension ID.
    data["key"] = Value::String(STANDARD.encode(developer));
    let object = data.as_object_mut().context("Некорректный manifest.json")?;
    super::background::prepend(object, &extracted, &[&super::background::current_tab()])?;
    fs::write(manifest, serde_json::to_vec(&data)?)?;
    super::background::write_current_tab(&extracted)?;
    let digest = format!("{:x}", Sha256::digest(archive));
    let folder = parent.join(digest);
    Ok(Package::new(
        stage,
        folder,
        id,
        info,
        "WebView2 не загрузил расширение",
    ))
}

pub(super) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Файл расширения слишком большой"
    );
    Ok(bytes)
}

pub(super) fn describe(root: &Path, manifest: &Value, id: &str) -> Info {
    let raw = manifest["name"].as_str().unwrap_or(id);
    let name = match raw
        .strip_prefix("__MSG_")
        .and_then(|s| s.strip_suffix("__"))
    {
        Some(message) => localized_name(root, manifest, message).unwrap_or_else(|| id.to_owned()),
        None => raw.to_owned(),
    };
    let mut hosts = strings(&manifest["host_permissions"]);
    if let Some(scripts) = manifest["content_scripts"].as_array() {
        for script in scripts {
            hosts.extend(strings(&script["matches"]));
        }
    }
    // В Manifest V2 адреса сайтов перечислены вместе с остальными разрешениями.
    let (sites, permissions): (Vec<_>, Vec<_>) = strings(&manifest["permissions"])
        .into_iter()
        .partition(|permission| is_host(permission));
    hosts.extend(sites);
    hosts.sort_unstable();
    hosts.dedup();
    Info {
        name,
        hosts,
        permissions,
        unsupported: Vec::new(),
    }
}

/// Разрешение — адрес сайтов (`<all_urls>`, `*://*/*`), а не API.
pub(super) fn is_host(permission: &str) -> bool {
    permission == "<all_urls>" || permission.contains("://")
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn localized_name(root: &Path, manifest: &Value, key: &str) -> Option<String> {
    let locale = manifest["default_locale"].as_str()?;
    if locale.is_empty()
        || !locale
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return None;
    }
    let path = root.join("_locales").join(locale).join("messages.json");
    let bytes = read_bounded(&path, MAX_MANIFEST).ok()?;
    let messages = parse_manifest(&bytes).ok()?;
    let (_, value) = messages
        .as_object()?
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))?;
    value["message"].as_str().map(str::to_owned)
}

/// manifest.json и messages.json так, как их читает Chrome: с BOM в начале,
/// комментариями `//` и `/* */` и запятой перед `}` или `]`. Строгий JSON отверг бы
/// такие пакеты из магазина как «некорректные».
pub(super) fn parse_manifest(bytes: &[u8]) -> serde_json::Result<Value> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match serde_json::from_slice(bytes) {
        Ok(value) => Ok(value),
        Err(error) => serde_json::from_slice(&relaxed(bytes)).map_err(|_| error),
    }
}

/// Убрать комментарии и висящие запятые вне строк.
fn relaxed(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                // Строка целиком, с экранированными кавычками.
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(bytes.len());
                out.extend_from_slice(&bytes[start..i]);
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                out.push(b' ');
            }
            b'}' | b']' => {
                // Запятая перед закрывающей скобкой (через пробелы) — лишняя.
                let kept = out.iter().rposition(|c| !c.is_ascii_whitespace());
                if let Some(at) = kept.filter(|&at| out[at] == b',') {
                    out[at] = b' ';
                }
                out.push(bytes[i]);
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    out
}

/// Распаковать zip в новую папку `target`. Папки верхнего уровня из `skip` (служебные
/// файлы подписи магазина) пропускаются.
pub(super) fn unpack(bytes: &[u8], target: &Path, skip: &[&str]) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut remaining = MAX_UNPACKED;
    ensure!(archive.len() <= 16_384, "Слишком много файлов расширения");
    fs::create_dir(target)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry
            .enclosed_name()
            .context("Недопустимый путь в архиве")?;
        ensure!(
            !entry.is_symlink()
                && !entry.name()?.contains(':')
                && name.components().all(|c| matches!(c, Component::Normal(_))),
            "Недопустимый путь в архиве"
        );
        // Файлы проверки магазина: `_metadata` Chromium в распакованных расширениях не
        // принимает, `META-INF` — подпись Mozilla, движку она не нужна.
        if skip.iter().any(|folder| name.starts_with(folder)) {
            continue;
        }
        let path = target.join(name);
        if entry.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        let expected = entry.size();
        ensure!(expected <= remaining, "Файлы расширения слишком большие");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create_new(path)?;
        let written = io::copy(&mut entry.by_ref().take(expected + 1), &mut output)?;
        ensure!(written == expected, "Размер файла в архиве не совпал");
        remaining -= written;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{extension_id, parse_manifest};

    #[test]
    fn reads_manifests_chrome_accepts() -> serde_json::Result<()> {
        let raw = concat!(
            "\u{feff}{\n",
            "  // комментарий\n",
            "  \"name\": \"A // not a comment /* nor this */\",\n",
            "  /* block\n",
            "  */ \"manifest_version\": 3,\n",
            "  \"matches\": [\"https://*/*\", ],\n",
            "  \"quote\": \"\\\"//\",\n",
            "}\n"
        )
        .as_bytes();
        let value = parse_manifest(raw)?;
        assert_eq!(value["name"], "A // not a comment /* nor this */");
        assert_eq!(value["manifest_version"], 3);
        assert_eq!(value["matches"][0], "https://*/*");
        assert_eq!(value["quote"], "\"//");
        assert!(parse_manifest(b"{\"a\": }").is_err());
        Ok(())
    }

    #[test]
    fn only_accepts_product_urls_on_the_official_https_origin() {
        let id = "eimadpbcbfnmbkopoojfekhnkhdbieeh";
        for url in [
            format!("https://chromewebstore.google.com/detail/dark-reader/{id}?hl=ru"),
            format!("https://chromewebstore.google.com/detail/{id}"),
        ] {
            assert_eq!(extension_id(&url).as_deref(), Some(id));
        }
        for url in [
            format!("http://chromewebstore.google.com/detail/dark-reader/{id}"),
            format!("https://chromewebstore.google.com.example.org/detail/{id}"),
            format!("https://example.org/detail/{id}"),
            format!("https://evil@chromewebstore.google.com/detail/{id}"),
            format!("https://chromewebstore.google.com:444/detail/{id}"),
            format!("https://chromewebstore.google.com/detail/{id}/extra"),
            "https://chromewebstore.google.com/detail/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".into(),
            "https://chromewebstore.google.com/category/extensions".into(),
        ] {
            assert!(extension_id(&url).is_none(), "{url}");
        }
    }
}
