use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf, Prefix},
};

use serde_json::Value;
use url::Url;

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

    pub(super) fn url(&self, id: &str) -> Option<String> {
        if id.len() != 32 || !id.bytes().all(|c| (b'a'..=b'p').contains(&c)) {
            return None;
        }
        let path = self
            .folders
            .get(id)
            .cloned()
            .or_else(|| self.persisted_folder(id))?;
        let manifest = read_json(&path.join("manifest.json"), 1024 * 1024)?;
        let page = manifest["action"]["default_popup"]
            .as_str()
            .filter(|s| !s.is_empty())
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
        (url.scheme() == base.scheme()
            && url.host_str() == base.host_str()
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none())
        .then(|| url.to_string())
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

fn read_json(path: &Path, max: u64) -> Option<Value> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}
