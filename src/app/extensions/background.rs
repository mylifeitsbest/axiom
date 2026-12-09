//! Прослойки Axiom в фоне расширений, которые Axiom ставит сам (из Chrome Web Store и из
//! магазина Firefox): их скрипты выполняются раньше скриптов расширения.
//!
//! Общая для всех — «какая вкладка сейчас открыта» (`current_tab.js`): фон расширения
//! получает вкладку под окном расширения, а не само окно. Тот же скрипт Axiom вставляет и в
//! само окно расширения (`popup.rs`).

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value};
use url::Url;

use super::store::{self, MAX_MANIFEST};

/// Файл прослойки «текущей вкладки» в корне расширения.
const CURRENT_TAB: &str = "axiom-current-tab.js";
/// Приставка к имени service worker расширения, когда на его место встаёт обёртка Axiom.
const ORIGINAL: &str = "axiom-original-";
const CURRENT_TAB_CODE: &str = include_str!("current_tab.js");

/// Скрипт «текущей вкладки»: `page` — адрес вкладки под окном расширения, `None` — для фона.
pub(super) fn current_tab_script(page: Option<&str>) -> String {
    let page = page.map_or_else(
        || "null".to_owned(),
        |page| serde_json::to_string(page).unwrap_or_else(|_| "\"\"".to_owned()),
    );
    CURRENT_TAB_CODE.replace("__AXIOM_PAGE__", &page)
}

/// Путь прослойки «текущей вкладки» от корня расширения — для `prepend`.
pub(super) fn current_tab() -> String {
    format!("/{CURRENT_TAB}")
}

/// Файл прослойки «текущей вкладки». Писать последним, после `prepend` и manifest.json:
/// по этому файлу `refresh` узнаёт, что расширение уже готово.
pub(super) fn write_current_tab(root: &Path) -> Result<()> {
    fs::write(root.join(CURRENT_TAB), current_tab_script(None))
        .context("Не удалось записать прослойку расширения")
}

/// Ставит `shims` — пути прослоек от корня расширения (`/axiom-current-tab.js`) — перед его
/// фоном: в начало `background.scripts`, первыми `<script>` фоновой страницы или в service
/// worker. Повторный вызов ничего не добавляет. `true` — что-то поменялось.
pub(super) fn prepend(
    object: &mut Map<String, Value>,
    root: &Path,
    shims: &[&str],
) -> Result<bool> {
    let Some(Value::Object(background)) = object.get_mut("background") else {
        return Ok(false);
    };
    if let Some(worker) = background
        .get("service_worker")
        .and_then(Value::as_str)
        .filter(|worker| !worker.is_empty())
    {
        let module = background.get("type").and_then(Value::as_str) == Some("module");
        return wrap_worker(root, worker, module, shims);
    }
    if let Some(Value::Array(scripts)) = background.get_mut("scripts") {
        let missing: Vec<Value> = shims
            .iter()
            .map(|shim| Value::from(shim.trim_start_matches('/')))
            .filter(|shim| !scripts.contains(shim))
            .collect();
        let changed = !missing.is_empty();
        scripts.splice(0..0, missing);
        return Ok(changed);
    }
    if let Some(page) = background.get("page").and_then(Value::as_str) {
        let path = file_path(root, page)?;
        let html = String::from_utf8_lossy(&store::read_bounded(&path, MAX_MANIFEST)?).into_owned();
        let tags: String = shims
            .iter()
            .map(|shim| format!("<script src=\"{shim}\"></script>"))
            .filter(|tag| !html.contains(tag.as_str()))
            .collect();
        if tags.is_empty() {
            return Ok(false);
        }
        let lower = html.to_ascii_lowercase();
        let at = lower
            .find("<head")
            .and_then(|head| lower[head..].find('>').map(|end| head + end + 1))
            .unwrap_or(0);
        fs::write(path, format!("{}{tags}{}", &html[..at], &html[at..]))?;
        return Ok(true);
    }
    Ok(false)
}

/// Service worker: на его место — обёртка, которая загружает прослойки, а затем его самого,
/// переехавшего рядом (`axiom-original-…`). Адрес в manifest.json не меняется: под этим
/// адресом движок service worker и зарегистрировал, а с новым адресом при прежней версии
/// расширения не запустил бы его вовсе. Папка та же — относительные пути в скрипте значат
/// то же, что и раньше.
fn wrap_worker(root: &Path, worker: &str, module: bool, shims: &[&str]) -> Result<bool> {
    let raw = worker.trim_start_matches('/');
    let script = file_path(root, raw)?;
    let code = fs::read(&script).context("Нет файла service worker расширения")?;
    let code = String::from_utf8_lossy(&code);
    if shims
        .iter()
        .all(|shim| code.contains(&Value::from(*shim).to_string()))
    {
        return Ok(false);
    }
    let (folder, name) = raw.rsplit_once('/').unwrap_or(("", raw));
    let moved = if folder.is_empty() {
        format!("{ORIGINAL}{name}")
    } else {
        format!("{folder}/{ORIGINAL}{name}")
    };
    let moved_path = file_path(root, &moved)?;
    ensure!(!moved_path.exists(), "В расширении уже есть файл {moved}");
    let scripts: Vec<String> = shims
        .iter()
        .map(|shim| (*shim).to_owned())
        .chain([url_path(&moved, "")?])
        .collect();
    let scripts: Vec<&str> = scripts.iter().map(String::as_str).collect();
    let fresh = script.with_file_name(format!("{ORIGINAL}{name}.new"));
    fs::write(&fresh, worker_code(&scripts, module))?;
    fs::rename(&script, &moved_path)?;
    if let Err(error) = fs::rename(&fresh, &script) {
        let _ = fs::rename(&moved_path, &script);
        return Err(error.into());
    }
    Ok(true)
}

/// Service worker из скриптов `scripts` (пути от корня) по порядку.
pub(super) fn worker_code(scripts: &[&str], module: bool) -> String {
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
        "// Axiom: фоновая часть расширения — сначала прослойки Axiom, затем скрипты\n\
         // самого расширения.\n{body}"
    )
}

/// Расширения из магазинов, поставленные прежними версиями Axiom: прослойки ещё нет — ставим,
/// есть, но прежняя — обновляем. Вызывать до запуска движка вкладок: фон расширения он
/// читает с диска, когда загружает расширение. Возвращает ID расширений, которые надо
/// выключить и включить: service worker (и всё, что он загружает) движок берёт из своей
/// копии, сделанной при регистрации, и заново регистрирует только так.
pub(super) fn refresh(managed: &Path) -> Vec<String> {
    let mut restart = Vec::new();
    for store in ["google", "mozilla"] {
        let Ok(ids) = fs::read_dir(managed.join(store)) else {
            continue;
        };
        for id in ids.flatten() {
            let Ok(folders) = fs::read_dir(id.path()) else {
                continue;
            };
            for folder in folders.flatten() {
                let download = folder
                    .file_name()
                    .to_string_lossy()
                    .starts_with("download-");
                if !download
                    && folder.file_type().is_ok_and(|kind| kind.is_dir())
                    && refresh_folder(&folder.path()).unwrap_or(false)
                {
                    restart.push(id.file_name().to_string_lossy().into_owned());
                }
            }
        }
    }
    restart.dedup();
    restart
}

/// `true` — у расширения service worker и прослойка в нём поменялась.
fn refresh_folder(root: &Path) -> Result<bool> {
    let manifest = root.join("manifest.json");
    let current = fs::read(root.join(CURRENT_TAB)).ok();
    if !manifest.is_file()
        || current
            .as_deref()
            .is_some_and(|code| code == current_tab_script(None).as_bytes())
    {
        return Ok(false);
    }
    let mut data = store::parse_manifest(&store::read_bounded(&manifest, MAX_MANIFEST)?)?;
    let object = data.as_object_mut().context("Некорректный manifest.json")?;
    let worker = object
        .get("background")
        .and_then(|background| background.get("service_worker"))
        .and_then(Value::as_str)
        .is_some_and(|worker| !worker.is_empty());
    let changed = if current.is_some() {
        true
    } else {
        let before = object.get("background").cloned();
        let changed = prepend(object, root, &[&current_tab()])?;
        if object.get("background") != before.as_ref() {
            fs::write(manifest, serde_json::to_vec(&data)?)?;
        }
        changed
    };
    write_current_tab(root)?;
    Ok(worker && changed)
}

/// Адрес файла расширения от корня (`/js/bg.js`): `relative` разрешается относительно
/// страницы `base` (для `background.scripts` — от корня), за пределы расширения не выходит.
pub(super) fn url_path(relative: &str, base: &str) -> Result<String> {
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
pub(super) fn file_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative.trim_start_matches('/'));
    ensure!(
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
        "Неверный путь в manifest.json"
    );
    Ok(root.join(relative))
}

/// Новый файл расширения; файл с таким именем у самого расширения не затираем.
pub(super) fn write_new(path: &Path, contents: &str) -> Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, contents.as_bytes()))
        .with_context(|| format!("В расширении уже есть файл {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    #[test]
    fn current_tab_script_embeds_the_page_as_a_js_string() {
        let script = current_tab_script(Some("https://a.test/\"';</script>\n"));
        assert!(script.contains(r#"const page = "https://a.test/\"';</script>\n";"#));
        assert!(!script.contains("__AXIOM_PAGE__"));
        assert!(current_tab_script(Some("")).contains(r#"const page = "";"#));
        assert!(current_tab_script(None).contains("const page = null;"));
    }

    #[test]
    fn service_worker_keeps_its_address_and_runs_after_the_shim() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("background"))?;
        fs::write(root.path().join("background/index.js"), "self.x = 1;")?;
        let mut manifest = object(json!({
            "manifest_version": 3,
            "background": {"service_worker": "background/index.js"}
        }));
        let before = manifest.clone();
        assert!(prepend(&mut manifest, root.path(), &[&current_tab()])?);
        assert_eq!(manifest, before);
        let worker = fs::read_to_string(root.path().join("background/index.js"))?;
        assert!(
            worker.contains(
                r#"importScripts("/axiom-current-tab.js", "/background/axiom-original-index.js");"#
            ),
            "{worker}"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("background/axiom-original-index.js"))?,
            "self.x = 1;"
        );

        // Второй раз ничего не меняется.
        assert!(!prepend(&mut manifest, root.path(), &[&current_tab()])?);
        assert_eq!(
            fs::read_to_string(root.path().join("background/index.js"))?,
            worker
        );

        fs::write(root.path().join("sw.js"), "export {};")?;
        let mut manifest = object(json!({
            "background": {"service_worker": "./sw.js", "type": "module"}
        }));
        assert!(prepend(&mut manifest, root.path(), &[&current_tab()])?);
        let worker = fs::read_to_string(root.path().join("sw.js"))?;
        assert!(
            worker
                .contains("import \"/axiom-current-tab.js\";\nimport \"/axiom-original-sw.js\";\n"),
            "{worker}"
        );

        let mut manifest = object(json!({"background": {"service_worker": "../sw.js"}}));
        assert!(prepend(&mut manifest, root.path(), &[&current_tab()]).is_err());
        Ok(())
    }

    #[test]
    fn scripts_and_pages_get_the_shims_first_once() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut manifest = object(json!({"background": {"scripts": ["a.js"]}}));
        assert!(prepend(&mut manifest, root.path(), &["/x.js", "/y.js"])?);
        assert!(!prepend(&mut manifest, root.path(), &["/x.js", "/y.js"])?);
        assert_eq!(
            manifest["background"]["scripts"],
            json!(["x.js", "y.js", "a.js"])
        );

        fs::write(
            root.path().join("bg.html"),
            "<html><HEAD><title>x</title></head><script src=\"a.js\"></script></html>",
        )?;
        let mut manifest = object(json!({"background": {"page": "bg.html"}}));
        assert!(prepend(&mut manifest, root.path(), &["/x.js"])?);
        assert!(!prepend(&mut manifest, root.path(), &["/x.js"])?);
        let html = fs::read_to_string(root.path().join("bg.html"))?;
        assert_eq!(
            html,
            "<html><HEAD><script src=\"/x.js\"></script><title>x</title></head>\
             <script src=\"a.js\"></script></html>"
        );

        let mut manifest = object(json!({"manifest_version": 3}));
        assert!(!prepend(&mut manifest, root.path(), &["/x.js"])?);
        Ok(())
    }

    #[test]
    fn refresh_updates_installed_extensions() -> Result<()> {
        let managed = tempfile::tempdir()?;
        let worker = managed.path().join("google/aaa/1");
        let page = managed.path().join("mozilla/bbb/2");
        let fresh = managed.path().join("google/ccc/3");
        let pending = managed.path().join("google/aaa/download-x");
        for folder in [&worker, &page, &fresh, &pending] {
            fs::create_dir_all(folder)?;
        }
        fs::write(
            worker.join("manifest.json"),
            r#"{"manifest_version": 3, "background": {"service_worker": "sw.js"}}"#,
        )?;
        fs::write(worker.join("sw.js"), "")?;
        fs::write(
            page.join("manifest.json"),
            r#"{"manifest_version": 2, "background": {"scripts": ["a.js"]}}"#,
        )?;
        fs::write(
            fresh.join("manifest.json"),
            r#"{"manifest_version": 3, "background": {"service_worker": "sw.js"}}"#,
        )?;
        fs::write(fresh.join(CURRENT_TAB), current_tab_script(None))?;
        fs::write(
            pending.join("manifest.json"),
            r#"{"background": {"scripts": []}}"#,
        )?;

        // Новые прослойки: service worker надо перезапустить, фоновую страницу — нет.
        assert_eq!(refresh(managed.path()), ["aaa"]);
        assert!(worker.join("axiom-original-sw.js").is_file());
        let manifest: Value = serde_json::from_slice(&fs::read(page.join("manifest.json"))?)?;
        assert_eq!(
            manifest["background"]["scripts"],
            json!(["axiom-current-tab.js", "a.js"])
        );
        for folder in [&worker, &page] {
            assert_eq!(
                fs::read_to_string(folder.join(CURRENT_TAB))?,
                current_tab_script(None)
            );
        }
        assert!(!pending.join(CURRENT_TAB).exists());
        assert!(refresh(managed.path()).is_empty());

        // Прежняя версия прослойки — обновить и перезапустить service worker.
        fs::write(fresh.join(CURRENT_TAB), "// прежняя версия")?;
        fs::write(page.join(CURRENT_TAB), "// прежняя версия")?;
        assert_eq!(refresh(managed.path()), ["ccc"]);
        assert_eq!(
            fs::read_to_string(fresh.join(CURRENT_TAB))?,
            current_tab_script(None)
        );
        Ok(())
    }
}
