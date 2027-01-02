use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf, Prefix},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use url::Url;

pub(super) struct Interface {
    pub page: String,
    pub popup: bool,
    pub icon: Option<String>,
}

pub(super) struct Pages {
    profile: PathBuf,
    settings: Value,
    folders: HashMap<String, PathBuf>,
}

impl Pages {
    pub(super) fn read(profile: PathBuf, folders: HashMap<String, PathBuf>) -> Self {
        let path = profile.join("Secure Preferences");
        let settings = read_json(&path, 32 * 1024 * 1024)
            .and_then(|mut data| data["extensions"].as_object_mut()?.remove("settings"))
            .unwrap_or_default();
        Self {
            profile,
            settings,
            folders,
        }
    }

    /// Папка расширения и его manifest.json.
    fn manifest(&self, id: &str) -> Option<(PathBuf, Value)> {
        if id.len() != 32 || !id.bytes().all(|c| (b'a'..=b'p').contains(&c)) {
            return None;
        }
        let path = self
            .folders
            .get(id)
            .cloned()
            .or_else(|| self.persisted_folder(id))?;
        let manifest = read_manifest(&path.join("manifest.json"))?;
        Some((path, manifest))
    }

    pub(super) fn newtab(&self, id: &str) -> Option<String> {
        let (_, manifest) = self.manifest(id)?;
        page_url(id, manifest["chrome_url_overrides"]["newtab"].as_str()?)
    }

    /// Страница истории, которой расширение заменяет историю браузера
    /// (`chrome_url_overrides.history`), и есть ли у него разрешение `history`.
    pub(super) fn history(&self, id: &str) -> (Option<String>, bool) {
        let Some((_, manifest)) = self.manifest(id) else {
            return (None, false);
        };
        let page = manifest["chrome_url_overrides"]["history"]
            .as_str()
            .and_then(|page| page_url(id, page));
        let api = manifest["permissions"]
            .as_array()
            .is_some_and(|list| list.iter().any(|p| p.as_str() == Some("history")));
        (page, api)
    }

    /// Когда расширение установили (микросекунды Chromium); `u64::MAX` — только что:
    /// профиль WebView2 пишет на диск не сразу.
    pub(super) fn installed_at(&self, id: &str) -> u64 {
        self.settings[id]["first_install_time"]
            .as_str()
            .and_then(|time| time.parse().ok())
            .unwrap_or(u64::MAX)
    }

    pub(super) fn interface(&self, id: &str) -> Option<Interface> {
        let (path, manifest) = self.manifest(id)?;
        // Кнопка расширения: `action` в Manifest V3, `browser_action` / `page_action` в V2.
        let button = ["action", "browser_action", "page_action"]
            .into_iter()
            .map(|key| &manifest[key])
            .find(|button| button.is_object())
            .unwrap_or(&Value::Null);
        let popup = button["default_popup"].as_str().filter(|s| !s.is_empty());
        let page = popup
            .or_else(|| {
                manifest["side_panel"]["default_path"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            // Боковая панель расширения для Firefox.
            .or_else(|| {
                manifest["sidebar_action"]["default_panel"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                manifest["options_ui"]["page"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| manifest["options_page"].as_str().filter(|s| !s.is_empty()))
            // Своя страница истории (Better History): других у таких расширений часто нет.
            .or_else(|| manifest["chrome_url_overrides"]["history"].as_str())?;
        let url = page_url(id, page)?;
        let icon = icon_path(&button["default_icon"])
            .or_else(|| icon_path(&manifest["icons"]))
            .and_then(|icon| read_icon(&path, icon));
        Some(Interface {
            page: url,
            popup: popup.is_some(),
            icon,
        })
    }
    /// Папки, откуда WebView2 может грузить расширение: записанная в его профиле и та,
    /// что мы ему только что передали (профиль он пишет на диск не сразу).
    pub(super) fn folders_of(&self, id: &str) -> Vec<PathBuf> {
        let given = self
            .folders
            .get(id)
            .and_then(|path| path.canonicalize().ok());
        given.into_iter().chain(self.persisted_folder(id)).collect()
    }

    fn persisted_folder(&self, id: &str) -> Option<PathBuf> {
        let modules = self.profile.join("Extensions");
        let path = PathBuf::from(self.settings[id]["path"].as_str()?);
        let path = if path.is_absolute() {
            path
        } else {
            if !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            {
                return None;
            }
            modules.join(path)
        };
        if path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return None;
        }
        if !matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        ) {
            return None;
        }
        // Абсолютный путь WebView2 записывает для распакованных расширений: и наших из
        // магазина (`extension-store`), и загруженных из своей папки («Для разработчиков»).
        // Читаем оттуда только manifest.json и значок PNG.
        path.canonicalize().ok()
    }
}

/// Убрать из `extension-store/google` (Chrome Web Store) и `extension-store/mozilla`
/// (магазин Firefox) то, что WebView2 больше не грузит: расширения, которые удалили,
/// прежние версии переустановленных и брошенные загрузки (Axiom закрыли, пока висел
/// вопрос об установке). `keep` — установленные расширения и их папки; папку, про которую
/// неизвестно, грузит ли её WebView2, не трогаем.
pub(super) fn sweep(managed: &Path, keep: &HashMap<String, Vec<PathBuf>>) {
    for store in ["google", "mozilla"] {
        sweep_store(&managed.join(store), keep);
    }
}

fn sweep_store(store: &Path, keep: &HashMap<String, Vec<PathBuf>>) {
    let Ok(ids) = std::fs::read_dir(store) else {
        return;
    };
    for dir in ids.flatten() {
        let path = dir.path();
        if !dir.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Some(used) = keep.get(&*dir.file_name().to_string_lossy()) else {
            let _ = std::fs::remove_dir_all(&path);
            continue;
        };
        let Ok(children) = std::fs::read_dir(&path) else {
            continue;
        };
        for child in children.flatten() {
            let child = child.path();
            let download = child
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("download-"));
            let in_use = child.canonicalize().is_ok_and(|real| used.contains(&real));
            if download || (!used.is_empty() && !in_use) {
                let _ = std::fs::remove_dir_all(&child);
            }
        }
    }
}

/// Адрес страницы `page` из manifest.json — только внутри самого расширения.
fn page_url(id: &str, page: &str) -> Option<String> {
    if page.is_empty() {
        return None;
    }
    let base = Url::parse(&format!("chrome-extension://{id}/")).ok()?;
    let url = base.join(page).ok()?;
    if url.scheme() != base.scheme()
        || url.host_str() != base.host_str()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    Some(url.into())
}

fn icon_path(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| {
        value
            .as_object()?
            .iter()
            .filter_map(|(size, path)| {
                Some((size.parse::<u32>().ok()?.abs_diff(32), path.as_str()?))
            })
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, path)| path)
    })
}

fn read_icon(root: &Path, icon: &str) -> Option<String> {
    let relative = Path::new(icon.trim_start_matches('/'));
    if icon.contains(':')
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let base = root.canonicalize().ok()?;
    let path = base.join(relative).canonicalize().ok()?;
    if !path.starts_with(&base) {
        return None;
    }
    let bytes = read_bounded(&path, 128 * 1024)?;
    // Значок показывается картинкой (<img>): скрипты внутри SVG там не выполняются.
    let kind = if bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        "png"
    } else if icon.to_ascii_lowercase().ends_with(".svg")
        && String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).contains("<svg")
    {
        "svg+xml"
    } else {
        return None;
    };
    Some(format!(
        "data:image/{kind};base64,{}",
        STANDARD.encode(bytes)
    ))
}

fn read_json(path: &Path, max: u64) -> Option<Value> {
    serde_json::from_slice(&read_bounded(path, max)?).ok()
}

/// manifest.json — с теми вольностями, что прощает Chrome (BOM, комментарии, запятые).
fn read_manifest(path: &Path) -> Option<Value> {
    super::store::parse_manifest(&read_bounded(path, 1024 * 1024)?).ok()
}

fn read_bounded(path: &Path, max: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max {
        return None;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, fs};

    use super::sweep;

    #[test]
    fn sweep_keeps_only_folders_in_use() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let google = root.path().join("google");
        let dir = |path: &str| -> std::io::Result<std::path::PathBuf> {
            let path = google.join(path);
            fs::create_dir_all(&path)?;
            fs::write(path.join("manifest.json"), "{}")?;
            Ok(path)
        };
        let current = dir("aaaa/new")?;
        let old = dir("aaaa/old")?;
        let download = dir("aaaa/download-1")?;
        let removed = dir("bbbb/v1")?;
        let unknown = dir("cccc/v1")?;
        let unknown_download = dir("cccc/download-2")?;
        // Расширения из магазина Firefox лежат рядом, в `mozilla`.
        let firefox = root.path().join("mozilla");
        let firefox_current = firefox.join("dddd/new");
        let firefox_removed = firefox.join("eeee/v1");
        for path in [&firefox_current, &firefox_removed] {
            fs::create_dir_all(path)?;
        }
        let keep = HashMap::from([
            ("aaaa".to_string(), vec![current.canonicalize()?]),
            ("cccc".to_string(), Vec::new()),
            ("dddd".to_string(), vec![firefox_current.canonicalize()?]),
        ]);
        sweep(root.path(), &keep);
        assert!(current.exists());
        assert!(firefox_current.exists());
        assert!(unknown.exists(), "без известной папки ничего не удаляем");
        for gone in [old, download, unknown_download, removed, firefox_removed] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        assert!(!google.join("bbbb").exists());
        Ok(())
    }
}
