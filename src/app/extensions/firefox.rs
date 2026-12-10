//! Расширения из магазина Firefox (addons.mozilla.org).
//!
//! Магазин отдаёт `.xpi` — zip с WebExtension. Движок вкладок на Windows — Chromium
//! (WebView2), и почти всё он понимает сам: Manifest V2 с фоновой страницей и
//! блокирующим `webRequest`, пространство `browser.*` с промисами, ответ промисом из
//! `runtime.onMessage`. Здесь закрываем остальное:
//! - фон Manifest V3 в Firefox — скрипты (`background.scripts`) или страница, а Chromium
//!   запускает только service worker: собираем его из тех же скриптов;
//! - ID расширения Chromium считает из ключа `key`: ставим ключ из guid магазина, так ID
//!   не меняется от версии к версии и настройки расширения сохраняются;
//! - версию вида `1.0b2` Chromium не принимает: оставляем числа, исходная — в `version_name`;
//! - `browser.menus` (так в Firefox называется `contextMenus`) — маленькая прослойка;
//! - ключи только для Firefox, из-за которых WebView2 отказывается загрузить расширение.
//!
//! То, что держится на API только Firefox (прокси, контейнеры…), перечисляем в окошке
//! установки — человек сам решит, ставить ли. Совсем неподходящее (тема, словарь, версия
//! только для Android) отклоняем сразу с объяснением.
//!
//! Сеть — только по нажатию «Установить в Axiom»: запрос к API магазина (адрес файла и
//! его SHA-256) и скачивание файла; скачанный файл сверяется с хешем из ответа API.

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use super::store::{self, MAX_DOWNLOAD, MAX_MANIFEST, Package};

const HOST: &str = "addons.mozilla.org";
const MAX_API: u64 = 4 * 1024 * 1024;
/// Service worker, собранный из фоновых скриптов Firefox.
const BACKGROUND: &str = "axiom-background.js";
/// Прослойка `browser.menus` для фоновой части.
const SHIM: &str = "axiom-firefox.js";
const SHIM_CODE: &str = include_str!("firefox_shim.js");

/// Разрешения, за которыми стоят API только Firefox: в Axiom эти функции не заработают.
const FIREFOX_ONLY: &[(&str, &str)] = &[
    ("proxy", "прокси расширения"),
    ("contextualIdentities", "контейнеры Firefox"),
    ("nativeMessaging", "связь с программой на компьютере"),
    ("webRequestFilterResponse", "подмена ответов сайтов"),
    ("dns", "запросы DNS"),
    ("theme", "оформление браузера"),
    ("browserSettings", "настройки браузера"),
    ("find", "поиск по странице"),
    ("pkcs11", "сертификаты PKCS #11"),
    ("tabHide", "скрытие вкладок"),
    ("userScripts", "пользовательские скрипты"),
];

/// Адрес страницы расширения в магазине: `https://addons.mozilla.org/ru/firefox/addon/<slug>/`
/// (язык можно не указывать). Возвращает `slug` — по нему API магазина отдаёт расширение.
pub(super) fn addon_slug(page: &str) -> Option<String> {
    let url = Url::parse(page).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some(HOST)
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut segments: Vec<&str> = url.path_segments()?.collect();
    if segments.last() == Some(&"") {
        segments.pop();
    }
    let slug = match segments.as_slice() {
        ["firefox", "addon", slug] => *slug,
        [locale, "firefox", "addon", slug] if is_locale(locale) => *slug,
        _ => return None,
    };
    valid_slug(slug).then(|| slug.to_owned())
}

fn is_locale(locale: &str) -> bool {
    let mut parts = locale.split('-');
    let language = parts.next().unwrap_or_default();
    let region = parts.next();
    parts.next().is_none()
        && (2..=3).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_alphabetic())
        && region.is_none_or(|region| {
            (2..=4).contains(&region.len()) && region.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// Сегмент адреса, как он есть (`%D0%…` для не-латиницы): только безопасные символы,
/// и не `.` / `..` — иначе запрос ушёл бы в другой раздел API.
fn valid_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    let escapes_ok = bytes.iter().enumerate().all(|(at, &b)| {
        b != b'%'
            || bytes
                .get(at + 1..at + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    });
    (1..=200).contains(&slug.len())
        && escapes_ok
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~@+%".contains(&b))
        && !slug
            .to_ascii_lowercase()
            .replace("%2e", ".")
            .bytes()
            .all(|b| b == b'.')
}

/// Что магазин говорит о текущей версии расширения.
#[derive(Debug, PartialEq)]
struct Release {
    guid: String,
    name: String,
    url: Url,
    sha256: String,
}

fn release(addon: &Value, slug: &str) -> Result<Release> {
    match addon["type"].as_str().unwrap_or_default() {
        "extension" => {}
        "statictheme" => bail!("Это тема оформления Firefox — в Axiom ставятся только расширения"),
        "dictionary" => bail!(
            "Это словарь для проверки орфографии Firefox — в Axiom ставятся только расширения"
        ),
        "language" => bail!("Это языковой пакет Firefox — в Axiom ставятся только расширения"),
        _ => bail!("Это не расширение — в Axiom ставятся только расширения"),
    }
    ensure!(
        addon["status"] == "public" && addon["is_disabled"] != true,
        "Расширение недоступно в магазине Firefox"
    );
    let version = &addon["current_version"];
    ensure!(
        version["compatibility"].get("firefox").is_some(),
        "У этого расширения нет версии для Firefox на компьютере — только для Android"
    );
    let file = &version["file"];
    ensure!(
        file["status"] == "public",
        "Текущая версия расширения недоступна в магазине Firefox"
    );
    let url = file["url"]
        .as_str()
        .and_then(|raw| Url::parse(raw).ok())
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str() == Some(HOST)
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .context("Магазин Firefox не дал ссылку на файл расширения")?;
    let sha256 = file["hash"]
        .as_str()
        .and_then(|hash| hash.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Магазин Firefox не сообщил контрольную сумму файла")?
        .to_ascii_lowercase();
    ensure!(
        file["size"].as_u64().unwrap_or(0) <= MAX_DOWNLOAD,
        "Файл расширения слишком большой"
    );
    let guid = addon["guid"]
        .as_str()
        .filter(|guid| (1..=255).contains(&guid.len()))
        .context("Магазин Firefox не сообщил идентификатор расширения")?
        .to_owned();
    let name = localized(&addon["name"]).unwrap_or_else(|| slug.to_owned());
    Ok(Release {
        guid,
        name,
        url,
        sha256,
    })
}

/// Название: строка или `{"ru": "…"}`; без русского перевода — `{"_default": "en-US",
/// "en-US": "…"}`, где `_default` называет язык, а не само название.
fn localized(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => Some(text.as_str()),
        Value::Object(map) => {
            let default = map.get("_default").and_then(Value::as_str);
            ["ru"]
                .into_iter()
                .chain(default)
                .find_map(|locale| map.get(locale).and_then(Value::as_str))
                .or_else(|| {
                    map.iter()
                        .filter(|(locale, _)| !locale.starts_with('_'))
                        .find_map(|(_, text)| text.as_str())
                })
        }
        _ => None,
    }?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(120).collect())
}

/// Ключ `key` из guid магазина и ID, который Chromium из него посчитает: первые 16 байт
/// SHA-256 ключа, каждая половина байта — буква от `a` до `p`.
fn key_and_id(guid: &str) -> (String, String) {
    let key = format!("axiom-firefox-addon:{guid}");
    let id = Sha256::digest(key.as_bytes())[..16]
        .iter()
        .flat_map(|b| [char::from(b'a' + (b >> 4)), char::from(b'a' + (b & 15))])
        .collect();
    (STANDARD.encode(key), id)
}

fn fetch(url: &Url, output: Option<&Path>, limit: u64) -> Result<Vec<u8>> {
    let mut command = crate::update::curl();
    crate::net::route_curl(&mut command);
    command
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
        .arg(limit.to_string());
    if let Some(path) = output {
        command.arg("--output").arg(path);
    }
    let result = command
        .arg(url.as_str())
        .output()
        .context("Не удалось запустить загрузку")?;
    if !result.status.success() {
        // 22 — ответ 4xx/5xx: обычно расширение убрали или адрес неверный.
        bail!(if result.status.code() == Some(22) {
            "Магазин Firefox не отдал расширение. Возможно, его убрали из магазина."
        } else {
            "Нет связи с магазином Firefox. Проверьте подключение."
        });
    }
    match output {
        Some(path) => store::read_bounded(path, limit),
        None => {
            ensure!(
                result.stdout.len() as u64 <= limit,
                "Ответ магазина Firefox слишком большой"
            );
            Ok(result.stdout)
        }
    }
}

pub(super) fn prepare(root: &Path, slug: String) -> Result<Package> {
    let mut api = Url::parse(&format!("https://{HOST}/api/v5/addons/addon/{slug}/"))?;
    ensure!(
        api.host_str() == Some(HOST) && api.path().starts_with("/api/v5/addons/addon/"),
        "Неверный адрес расширения"
    );
    api.query_pairs_mut()
        .append_pair("app", "firefox")
        .append_pair("lang", "ru");
    let answer = fetch(&api, None, MAX_API)?;
    let addon: Value =
        serde_json::from_slice(&answer).context("Магазин Firefox ответил непонятно")?;
    let release = release(&addon, &slug)?;
    let (key, id) = key_and_id(&release.guid);

    let parent = root.join("extension-store").join("mozilla").join(&id);
    crate::storage::private_dir(&parent).context("Не удалось открыть хранилище расширений")?;
    let stage = tempfile::Builder::new()
        .prefix("download-")
        .tempdir_in(&parent)?;
    let downloaded = stage.path().join("extension.xpi");
    let bytes = fetch(&release.url, Some(&downloaded), MAX_DOWNLOAD)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == release.sha256,
        "Файл расширения не совпал с контрольной суммой магазина Firefox"
    );
    let extracted = stage.path().join("extension");
    store::unpack(&bytes, &extracted, &["_metadata", "META-INF", "__MACOSX"])
        .context("Не удалось распаковать расширение")?;
    check_names(&extracted)?;

    let manifest = extracted.join("manifest.json");
    let mut data = store::parse_manifest(&store::read_bounded(&manifest, MAX_MANIFEST)?)
        .context("Некорректный manifest.json")?;
    let mut info = store::describe(&extracted, &data, &id);
    info.name = release.name;
    info.unsupported = unsupported(&data);
    let legacy = data["manifest_version"].as_u64() == Some(2);
    convert(&mut data, &extracted, key)?;
    let converted = serde_json::to_vec(&data)?;
    // Папка — по пакету и по тому, как Axiom его переделал: та же версия расширения после
    // обновления Axiom не возьмёт файлы, переделанные по-старому.
    let mut digest = Sha256::new();
    digest.update(&bytes);
    digest.update(&converted);
    digest.update(SHIM_CODE);
    let folder = parent.join(format!("{:x}", digest.finalize()));
    fs::write(manifest, converted)?;
    let failure = if legacy {
        "WebView2 не принял расширение для Firefox (старый формат Manifest V2)"
    } else {
        "WebView2 не принял расширение для Firefox"
    };
    Ok(Package::new(stage, folder, id, info, failure))
}

/// Имена на `_` в корне расширения Chromium оставляет себе и такое расширение не грузит
/// (кроме `_locales`). Без этой проверки WebView2 ответил бы только «ошибка 0x80004005».
fn check_names(root: &Path) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('_') && name != "_locales" {
            bail!("В расширении есть файл «{name}» — такие имена движок Chromium не принимает");
        }
    }
    Ok(())
}

/// Что не заработает: обязательные разрешения на API только Firefox.
fn unsupported(manifest: &Value) -> Vec<String> {
    let permissions: Vec<&str> = manifest["permissions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut found: Vec<String> = FIREFOX_ONLY
        .iter()
        .filter(|(permission, _)| permissions.contains(permission))
        .map(|(_, what)| (*what).to_owned())
        .collect();
    let scripts = "пользовательские скрипты".to_owned();
    if manifest.get("user_scripts").is_some() && !found.contains(&scripts) {
        found.push(scripts);
    }
    found
}

/// Привести manifest.json расширения Firefox к виду, который загрузит WebView2.
/// Нужные для этого файлы (service worker, прослойка) пишутся в `root`.
fn convert(manifest: &mut Value, root: &Path, key: String) -> Result<()> {
    let object = manifest
        .as_object_mut()
        .context("Некорректный manifest.json")?;
    let version = object.get("manifest_version").and_then(Value::as_u64);
    let modern = match version {
        Some(2) => false,
        Some(3) => true,
        _ => bail!("Неизвестная версия manifest.json"),
    };
    ensure!(
        !object.contains_key("experiment_apis"),
        "Расширение использует внутренние API Firefox — в Axiom оно работать не может"
    );
    // Только для Firefox. `update_url` убираем ещё и затем, чтобы движок сам не ходил
    // за обновлениями по адресу из пакета.
    for name in [
        "browser_specific_settings",
        "applications",
        "update_url",
        "protocol_handlers",
        "user_scripts",
    ] {
        object.remove(name);
    }
    object.insert("key".into(), Value::String(key));

    let original = object
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0")
        .to_owned();
    let numeric = chromium_version(&original);
    if numeric != original {
        object.insert("version".into(), Value::String(numeric));
        object
            .entry("version_name")
            .or_insert(Value::String(original));
    }

    commands(object, modern);
    let menus = has(object, "permissions", "menus");
    if menus {
        add(object, "permissions", "contextMenus");
    }
    let shim = if modern {
        // Адреса сайтов в Manifest V3 — только в host_permissions.
        if let Some(Value::Array(permissions)) = object.get_mut("permissions") {
            let (hosts, rest): (Vec<_>, Vec<_>) = permissions
                .drain(..)
                .partition(|value| value.as_str().is_some_and(store::is_host));
            *permissions = rest;
            for host in hosts.iter().filter_map(Value::as_str) {
                add(object, "host_permissions", host);
            }
        }
        if !object.contains_key("action")
            && let Some(page_action) = object.remove("page_action")
        {
            object.insert("action".into(), page_action);
        }
        modern_background(object, root, menus)?
    } else {
        legacy_shim(object, root)?
    };
    if shim {
        write_new(root, SHIM, SHIM_CODE)?;
    }
    Ok(())
}

/// Горячие клавиши: `_execute_sidebar_action` и прочие чужие `_execute_*` WebView2 не
/// принимает вовсе; в Manifest V3 кнопка расширения — `_execute_action`.
fn commands(object: &mut Map<String, Value>, modern: bool) {
    let Some(Value::Object(commands)) = object.get_mut("commands") else {
        return;
    };
    if modern
        && !commands.contains_key("_execute_action")
        && let Some(command) = commands.remove("_execute_browser_action")
    {
        commands.insert("_execute_action".into(), command);
    }
    commands.retain(|name, _| {
        !name.starts_with("_execute_")
            || if modern {
                name == "_execute_action"
            } else {
                name == "_execute_browser_action" || name == "_execute_page_action"
            }
    });
}

/// Фон Manifest V3: Firefox запускает скрипты фоновой страницей, Chromium — только
/// service worker. Собираем его из прослойки и тех же скриптов. `true` — прослойка нужна.
fn modern_background(object: &mut Map<String, Value>, root: &Path, menus: bool) -> Result<bool> {
    let Some(Value::Object(background)) = object.get_mut("background") else {
        return Ok(false);
    };
    let module = background.get("type").and_then(Value::as_str) == Some("module");
    let (scripts, module) = if let Some(worker) = background
        .get("service_worker")
        .and_then(Value::as_str)
        .filter(|worker| !worker.is_empty())
    {
        // Свой service worker уже есть — его Chromium и запустит. Трогаем, только
        // если впереди нужна прослойка `browser.menus`.
        if !menus {
            background.retain(|name, _| name == "service_worker" || name == "type");
            return Ok(false);
        }
        (vec![url_path(worker, "")?], module)
    } else if let Some(list) = background.get("scripts").and_then(Value::as_array) {
        let scripts = list
            .iter()
            .filter_map(Value::as_str)
            .map(|script| url_path(script, ""))
            .collect::<Result<Vec<_>>>()?;
        (scripts, module)
    } else if let Some(page) = background.get("page").and_then(Value::as_str) {
        let html =
            String::from_utf8_lossy(&store::read_bounded(&file_path(root, page)?, MAX_MANIFEST)?)
                .into_owned();
        let found = page_scripts(&html);
        let module = found.iter().any(|(_, module)| *module);
        let scripts = found
            .iter()
            .map(|(src, _)| url_path(src, page))
            .collect::<Result<Vec<_>>>()?;
        (scripts, module)
    } else {
        (Vec::new(), module)
    };
    if scripts.is_empty() {
        object.remove("background");
        return Ok(false);
    }
    let shim = format!("/{SHIM}");
    let all: Vec<&str> = std::iter::once(shim.as_str())
        .chain(scripts.iter().map(String::as_str))
        .collect();
    write_new(root, BACKGROUND, &worker(&all, module))?;
    let mut background = json!({ "service_worker": BACKGROUND });
    if module {
        background["type"] = json!("module");
    }
    object.insert("background".into(), background);
    Ok(true)
}

fn worker(scripts: &[&str], module: bool) -> String {
    let quoted: Vec<String> = scripts
        .iter()
        .map(|script| Value::from(*script).to_string())
        .collect();
    let body = if module {
        quoted
            .iter()
            .map(|script| format!("import {script};\n"))
            .collect()
    } else {
        format!("importScripts({});\n", quoted.join(", "))
    };
    format!(
        "// Axiom: фоновая часть расширения для Firefox. Firefox запускает эти скрипты\n\
         // фоновой страницей, движок Chromium — только service worker.\n{body}"
    )
}

/// Фон Manifest V2 остаётся страницей, как в Firefox; прослойка (`browser.menus`,
/// `browser.contentScripts`) должна выполниться раньше скриптов расширения. `true` — вставлена.
fn legacy_shim(object: &mut Map<String, Value>, root: &Path) -> Result<bool> {
    let Some(Value::Object(background)) = object.get_mut("background") else {
        return Ok(false);
    };
    if let Some(Value::Array(scripts)) = background.get_mut("scripts") {
        scripts.insert(0, Value::String(SHIM.into()));
        return Ok(true);
    }
    if let Some(page) = background.get("page").and_then(Value::as_str) {
        let path = file_path(root, page)?;
        let html = String::from_utf8_lossy(&store::read_bounded(&path, MAX_MANIFEST)?).into_owned();
        let tag = format!("<script src=\"/{SHIM}\"></script>");
        let lower = html.to_ascii_lowercase();
        let at = lower
            .find("<head")
            .and_then(|head| lower[head..].find('>').map(|end| head + end + 1))
            .unwrap_or(0);
        fs::write(path, format!("{}{tag}{}", &html[..at], &html[at..]))?;
        return Ok(true);
    }
    Ok(false)
}

/// Адрес файла расширения от корня (`/js/bg.js`): `relative` разрешается относительно
/// страницы `base` (для `background.scripts` — от корня), за пределы расширения не выходит.
fn url_path(relative: &str, base: &str) -> Result<String> {
    let root = Url::parse("https://extension.invalid/")?;
    let url = root
        .join(base)
        .and_then(|page| page.join(relative))
        .ok()
        .filter(|url| url.origin() == root.origin() && url.query().is_none())
        .with_context(|| format!("Неверный путь к фоновому скрипту: {relative}"))?;
    Ok(url.path().to_owned())
}

/// Файл внутри расширения по пути из manifest.json.
fn file_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative.trim_start_matches('/'));
    ensure!(
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_))),
        "Неверный путь в manifest.json"
    );
    Ok(root.join(relative))
}

/// `<script src="…">` фоновой страницы (встроенные скрипты в расширениях запрещены).
fn page_scripts(html: &str) -> Vec<(String, bool)> {
    let lower = html.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<script").map(|offset| at + offset) {
        let end = lower[start..]
            .find('>')
            .map_or(lower.len(), |offset| start + offset);
        let tag = &html[start..end];
        if let Some(src) = attribute(tag, "src") {
            let module =
                attribute(tag, "type").is_some_and(|kind| kind.eq_ignore_ascii_case("module"));
            found.push((src, module));
        }
        at = end;
    }
    found
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name).map(|offset| from + offset) {
        from = at + name.len();
        let before = lower[..at].chars().next_back();
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let rest = lower[from..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let start = tag.len() - value.len();
        let (start, end) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let close = value[1..].find(quote)? + 1;
                (start + 1, start + close)
            }
            _ => (
                start,
                start
                    + value
                        .find(|c: char| c.is_whitespace() || c == '/')
                        .unwrap_or(value.len()),
            ),
        };
        return Some(tag[start..end].to_owned());
    }
    None
}

/// Chromium принимает версию из 1–4 чисел до 65535 через точку. У Firefox бывает
/// `1.0b2` или `2.3a`: берём числа до первой буквы.
fn chromium_version(raw: &str) -> String {
    let mut parts = Vec::new();
    for part in raw.split('.').take(4) {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            break;
        }
        let number = digits.parse::<u32>().map_or(65_535, |n| n.min(65_535));
        parts.push(number.to_string());
        if digits.len() != part.len() {
            break;
        }
    }
    if parts.is_empty() {
        "0".into()
    } else {
        parts.join(".")
    }
}

fn has(object: &Map<String, Value>, list: &str, item: &str) -> bool {
    object
        .get(list)
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|value| value == item))
}

fn add(object: &mut Map<String, Value>, list: &str, item: &str) {
    if has(object, list, item) {
        return;
    }
    match object.get_mut(list) {
        Some(Value::Array(items)) => items.push(Value::from(item)),
        _ => {
            object.insert(list.into(), json!([item]));
        }
    }
}

fn write_new(root: &Path, name: &str, contents: &str) -> Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .and_then(|mut file| std::io::Write::write_all(&mut file, contents.as_bytes()))
        .with_context(|| format!("В расширении уже есть файл {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_addon_pages_on_the_official_https_origin() {
        for (url, slug) in [
            (
                "https://addons.mozilla.org/ru/firefox/addon/darkreader/",
                "darkreader",
            ),
            (
                "https://addons.mozilla.org/en-US/firefox/addon/ublock-origin/?utm_source=x",
                "ublock-origin",
            ),
            (
                "https://addons.mozilla.org/firefox/addon/sponsorblock",
                "sponsorblock",
            ),
            (
                "https://addons.mozilla.org/ru/firefox/addon/%D0%B0%D0%B1%D0%B2/",
                "%D0%B0%D0%B1%D0%B2",
            ),
        ] {
            assert_eq!(addon_slug(url).as_deref(), Some(slug), "{url}");
        }
        for url in [
            "http://addons.mozilla.org/ru/firefox/addon/darkreader/",
            "https://addons.mozilla.org.example.org/ru/firefox/addon/darkreader/",
            "https://evil@addons.mozilla.org/ru/firefox/addon/darkreader/",
            "https://addons.mozilla.org:444/ru/firefox/addon/darkreader/",
            "https://addons.mozilla.org/ru/android/addon/darkreader/",
            "https://addons.mozilla.org/ru/firefox/addon/darkreader/reviews/",
            "https://addons.mozilla.org/ru/firefox/extensions/",
            "https://addons.mozilla.org/ru/firefox/addon/%2e%2e/",
            "https://addons.mozilla.org/ru/firefox/addon/a%zz/",
            "https://addons.mozilla.org/not-a-locale/firefox/addon/darkreader/",
        ] {
            assert!(addon_slug(url).is_none(), "{url}");
        }
    }

    fn addon() -> Value {
        json!({
            "type": "extension",
            "status": "public",
            "is_disabled": false,
            "guid": "addon@darkreader.org",
            "name": {"ru": "Dark Reader"},
            "current_version": {
                "compatibility": {"firefox": {"min": "78.0"}},
                "file": {
                    "status": "public",
                    "size": 1000,
                    "hash": "sha256:3706DA506FFDE8C9F1D4DA6BF75B63652D2A2745A597675A598A2E01C397FE3D",
                    "url": "https://addons.mozilla.org/firefox/downloads/file/5370005/darkreader-4.9.137.xpi"
                }
            }
        })
    }

    #[test]
    fn reads_the_release_and_refuses_what_is_not_an_extension() -> Result<()> {
        let release = release(&addon(), "darkreader")?;
        assert_eq!(release.guid, "addon@darkreader.org");
        assert_eq!(release.name, "Dark Reader");
        let english = json!({"_default": "en-US", "de": "Einfach", "en-US": "Simple Translate"});
        assert_eq!(localized(&english).as_deref(), Some("Simple Translate"));
        assert_eq!(localized(&json!({"_default": "en-US"})), None);
        assert_eq!(
            release.sha256,
            "3706da506ffde8c9f1d4da6bf75b63652d2a2745a597675a598a2e01c397fe3d"
        );

        let refused = |change: &dyn Fn(&mut Value), expected: &str| {
            let mut value = addon();
            change(&mut value);
            let error = super::release(&value, "x").err().map(|e| e.to_string());
            assert!(
                error.as_deref().is_some_and(|e| e.contains(expected)),
                "{error:?}"
            );
        };
        refused(&|v| v["type"] = json!("statictheme"), "тема");
        refused(&|v| v["type"] = json!("dictionary"), "словарь");
        refused(&|v| v["is_disabled"] = json!(true), "недоступно");
        refused(
            &|v| v["current_version"]["compatibility"] = json!({"android": {}}),
            "Android",
        );
        refused(
            &|v| v["current_version"]["file"]["url"] = json!("https://example.org/a.xpi"),
            "ссылку",
        );
        refused(
            &|v| v["current_version"]["file"]["hash"] = json!("sha1:abc"),
            "контрольную",
        );
        Ok(())
    }

    #[test]
    fn id_comes_from_the_store_guid() {
        let (key, id) = key_and_id("probe@example.org");
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| (b'a'..=b'p').contains(&b)));
        assert_eq!(key_and_id("probe@example.org"), (key, id.clone()));
        assert_ne!(key_and_id("other@example.org").1, id);
    }

    #[test]
    fn versions_chromium_accepts() {
        for (raw, expected) in [
            ("4.9.137", "4.9.137"),
            ("1.0b2", "1.0"),
            ("2.3a.4", "2.3"),
            ("1.2.3.4.5", "1.2.3.4"),
            ("007.1", "7.1"),
            ("99999", "65535"),
            ("beta", "0"),
        ] {
            assert_eq!(chromium_version(raw), expected, "{raw}");
        }
    }

    fn converted(manifest: Value, files: &[(&str, &str)]) -> Result<(Value, tempfile::TempDir)> {
        let root = tempfile::tempdir()?;
        for (name, contents) in files {
            fs::write(root.path().join(name), contents)?;
        }
        let mut manifest = manifest;
        convert(&mut manifest, root.path(), "a2V5".into())?;
        Ok((manifest, root))
    }

    #[test]
    fn firefox_mv3_background_scripts_become_a_service_worker() -> Result<()> {
        let (manifest, root) = converted(
            json!({
                "manifest_version": 3,
                "version": "2.0b1",
                "background": {"scripts": ["lib/a.js", "b.js"], "persistent": false},
                "permissions": ["storage", "<all_urls>", "menus"],
                "page_action": {"default_popup": "p.html"},
                "browser_specific_settings": {"gecko": {"id": "x@y"}},
                "commands": {
                    "_execute_sidebar_action": {},
                    "_execute_browser_action": {"suggested_key": {"default": "Alt+X"}},
                    "toggle": {}
                }
            }),
            &[],
        )?;
        assert_eq!(
            manifest["background"],
            json!({"service_worker": BACKGROUND})
        );
        let worker = fs::read_to_string(root.path().join(BACKGROUND))?;
        assert!(
            worker.contains(r#"importScripts("/axiom-firefox.js", "/lib/a.js", "/b.js");"#),
            "{worker}"
        );
        assert!(root.path().join(SHIM).is_file());
        assert_eq!(manifest["key"], "a2V5");
        assert_eq!(manifest["version"], "2.0");
        assert_eq!(manifest["version_name"], "2.0b1");
        assert_eq!(
            manifest["permissions"],
            json!(["storage", "menus", "contextMenus"])
        );
        assert_eq!(manifest["host_permissions"], json!(["<all_urls>"]));
        assert_eq!(manifest["action"], json!({"default_popup": "p.html"}));
        assert!(manifest.get("page_action").is_none());
        assert!(manifest.get("browser_specific_settings").is_none());
        let commands = manifest["commands"]
            .as_object()
            .map(|c| c.keys().cloned().collect::<Vec<_>>());
        assert_eq!(
            commands,
            Some(vec!["_execute_action".to_owned(), "toggle".to_owned()])
        );
        Ok(())
    }

    #[test]
    fn firefox_mv3_background_page_and_modules() -> Result<()> {
        let page = r#"<!doctype html><html><head><script type="module" src="./main.js"></script>
            <SCRIPT data-src="no.js" src='/vendor/lib.js'></SCRIPT></head></html>"#;
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("bg"))?;
        fs::write(root.path().join("bg/index.html"), page)?;
        let mut manifest =
            json!({"manifest_version": 3, "version": "1", "background": {"page": "bg/index.html"}});
        convert(&mut manifest, root.path(), "a2V5".into())?;
        assert_eq!(
            manifest["background"],
            json!({"service_worker": BACKGROUND, "type": "module"})
        );
        let worker = fs::read_to_string(root.path().join(BACKGROUND))?;
        assert!(
            worker.contains("import \"/bg/main.js\";\nimport \"/vendor/lib.js\";\n"),
            "{worker}"
        );
        Ok(())
    }

    #[test]
    fn firefox_mv2_keeps_its_background_page_and_gets_the_menus_shim() -> Result<()> {
        let (manifest, root) = converted(
            json!({
                "manifest_version": 2,
                "version": "1.77.4",
                "background": {"page": "bg.html"},
                "permissions": ["menus", "<all_urls>", "webRequestBlocking"],
                "commands": {"_execute_sidebar_action": {}, "_execute_browser_action": {}},
                "update_url": "https://example.org/updates.json"
            }),
            &[(
                "bg.html",
                "<html><HEAD><title>x</title></head><script src=\"a.js\"></script></html>",
            )],
        )?;
        let html = fs::read_to_string(root.path().join("bg.html"))?;
        assert!(
            html.starts_with("<html><HEAD><script src=\"/axiom-firefox.js\"></script><title>"),
            "{html}"
        );
        assert_eq!(manifest["background"], json!({"page": "bg.html"}));
        assert_eq!(
            manifest["permissions"],
            json!(["menus", "<all_urls>", "webRequestBlocking", "contextMenus"])
        );
        assert!(manifest.get("update_url").is_none());
        assert!(manifest.get("version_name").is_none());
        let commands = manifest["commands"]
            .as_object()
            .map(|c| c.keys().cloned().collect::<Vec<_>>());
        assert_eq!(commands, Some(vec!["_execute_browser_action".to_owned()]));

        // Прослойка нужна и без `menus`: в ней же `browser.contentScripts`.
        let (manifest, root) = converted(
            json!({"manifest_version": 2, "version": "1", "background": {"scripts": ["a.js"]}}),
            &[],
        )?;
        assert_eq!(manifest["background"]["scripts"], json!([SHIM, "a.js"]));
        assert!(root.path().join(SHIM).is_file());
        assert!(manifest.get("permissions").is_none());

        // Без фона прослойке негде работать.
        let (manifest, root) = converted(json!({"manifest_version": 2, "version": "1"}), &[])?;
        assert!(manifest.get("background").is_none());
        assert!(!root.path().join(SHIM).exists());
        Ok(())
    }

    #[test]
    fn firefox_mv3_own_service_worker_is_left_alone() -> Result<()> {
        let (manifest, root) = converted(
            json!({
                "manifest_version": 3,
                "version": "1",
                "background": {"service_worker": "sw.js", "scripts": ["sw.js"], "type": "module"}
            }),
            &[],
        )?;
        assert_eq!(
            manifest["background"],
            json!({"service_worker": "sw.js", "type": "module"})
        );
        assert!(!root.path().join(BACKGROUND).exists());
        assert!(!root.path().join(SHIM).exists());
        Ok(())
    }

    #[test]
    fn refuses_what_chromium_cannot_run() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut manifest = json!({"manifest_version": 2, "version": "1", "experiment_apis": {}});
        assert!(convert(&mut manifest, root.path(), "a2V5".into()).is_err());
        let mut manifest = json!({"manifest_version": 3, "version": "1", "background": {"scripts": ["../../x.js"]}});
        assert!(convert(&mut manifest, root.path(), "a2V5".into()).is_ok());
        fs::write(root.path().join("_generated.js"), "")?;
        assert!(check_names(root.path()).is_err());
        Ok(())
    }

    #[test]
    fn lists_firefox_only_features() {
        let manifest = json!({
            "permissions": ["storage", "proxy", "contextualIdentities", "<all_urls>"],
            "optional_permissions": ["nativeMessaging"],
            "user_scripts": {}
        });
        assert_eq!(
            unsupported(&manifest),
            [
                "прокси расширения",
                "контейнеры Firefox",
                "пользовательские скрипты"
            ]
        );
    }
}
