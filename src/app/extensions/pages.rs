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
    managed: PathBuf,
    settings: Value,
    folders: HashMap<String, PathBuf>,
}

impl Pages {
    pub(super) fn read(
        profile: PathBuf,
        managed: PathBuf,
        folders: HashMap<String, PathBuf>,
    ) -> Self {
        let path = profile.join("Secure Preferences");
        let settings = read_json(&path, 32 * 1024 * 1024)
            .and_then(|mut data| data["extensions"].as_object_mut()?.remove("settings"))
            .unwrap_or_default();
        Self {
            profile,
            managed,
            settings,
            folders,
        }
    }

    pub(super) fn interface(&self, id: &str) -> Option<Interface> {
        if id.len() != 32 || !id.bytes().all(|c| (b'a'..=b'p').contains(&c)) {
            return None;
        }
        let path = self
            .folders
            .get(id)
            .cloned()
            .or_else(|| self.persisted_folder(id))?;
        let manifest = read_json(&path.join("manifest.json"), 1024 * 1024)?;
        let popup = manifest["action"]["default_popup"]
            .as_str()
            .filter(|s| !s.is_empty());
        let page = popup
            .or_else(|| {
                manifest["side_panel"]["default_path"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                manifest["options_ui"]["page"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| manifest["options_page"].as_str().filter(|s| !s.is_empty()))?;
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
        let icon = icon_path(&manifest["action"]["default_icon"])
            .or_else(|| icon_path(&manifest["icons"]))
            .and_then(|icon| read_icon(&path, icon));
        Some(Interface {
            page: url.to_string(),
            popup: popup.is_some(),
            icon,
        })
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
        let path = path.canonicalize().ok()?;

        let native = modules
            .canonicalize()
            .is_ok_and(|base| path.starts_with(base));
        let managed = self
            .managed
            .canonicalize()
            .is_ok_and(|base| path.starts_with(base));
        (native || managed).then_some(path)
    }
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
    if !bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        return None;
    }
    Some(format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
}

fn read_json(path: &Path, max: u64) -> Option<Value> {
    serde_json::from_slice(&read_bounded(path, max)?).ok()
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
