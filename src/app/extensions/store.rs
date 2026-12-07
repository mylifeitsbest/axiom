use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::Entry;

const MAX_DOWNLOAD: usize = 8 * 1024 * 1024;
const MAX_UNPACKED: u64 = 32 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub(crate) struct Item {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    access: &'static str,
    source: &'static str,
    #[serde(skip)]
    url: &'static str,
    #[serde(skip)]
    sha256: &'static str,
}

const ITEMS: &[Item] = &[
    Item {
        id: "dark-reader",
        name: "Dark Reader",
        description: "Включает тёмный режим на сайтах.",
        access: "Доступ к страницам всех сайтов.",
        source: "https://github.com/darkreader/darkreader/releases/tag/v4.9.136",
        url: "https://github.com/darkreader/darkreader/releases/download/v4.9.136/darkreader-chrome-mv3.zip",
        sha256: "4e4727b8a61f0ba54d218753963b94ccec703d3a920d1c9aba6fc3e36d767869",
    },
    Item {
        id: "sponsorblock",
        name: "SponsorBlock",
        description: "Пропускает спонсорские вставки в видео на YouTube.",
        access: "Доступ к YouTube и сервису SponsorBlock.",
        source: "https://github.com/ajayyy/SponsorBlock/releases/tag/6.1.7",
        url: "https://github.com/ajayyy/SponsorBlock/releases/download/6.1.7/ChromeExtension.zip",
        sha256: "7c8e3dc8b5e560b480ae8efdf28f4f1101fce0cc32434562a336a89e4962eda3",
    },
    Item {
        id: "return-youtube-dislike",
        name: "Return YouTube Dislike",
        description: "Показывает оценку числа дизлайков под видео на YouTube.",
        access: "Доступ к YouTube и сервису Return YouTube Dislike.",
        source: "https://github.com/Anarios/return-youtube-dislike/releases/tag/v4.1.7",
        url: "https://github.com/Anarios/return-youtube-dislike/releases/download/v4.1.7/return-youtube-dislike-chrome-4.1.7.zip",
        sha256: "c63456be2c4c543b8ba85189aca95aeeedb56ef32326ec2eaf483374022d86db",
    },
];

#[derive(Debug, Serialize)]
pub(crate) struct Listing {
    #[serde(flatten)]
    item: &'static Item,
    installed: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Package {
    pub(super) folder: PathBuf,
    registration: PathBuf,
}

impl Package {
    pub(super) fn registered(&self, extension_id: &str) -> Result<()> {
        crate::storage::write_json(&self.registration, &extension_id)
            .context("Не удалось сохранить состояние магазина")
    }
}

fn item_dir(root: &Path, item: &Item) -> PathBuf {
    root.join("extension-store").join(item.id)
}

pub(super) fn catalog(root: &Path, entries: &[Entry]) -> Vec<Listing> {
    ITEMS
        .iter()
        .map(|item| {
            let path = item_dir(root, item).join("installed.json");
            let installed = crate::storage::read_json::<String>(&path)
                .filter(|id| entries.iter().any(|entry| &entry.id == id));
            Listing { item, installed }
        })
        .collect()
}

pub(super) fn prepare(root: &Path, id: &str) -> Result<Package> {
    let item = ITEMS
        .iter()
        .find(|item| item.id == id)
        .context("Расширение отсутствует в магазине")?;
    let parent = item_dir(root, item);
    crate::storage::private_dir(&parent).context("Не удалось открыть хранилище расширений")?;

    // WebView2 загружает файлы с этого места и после перезапуска Axiom.
    let folder = parent.join(&item.sha256[..16]);
    if !folder.join("manifest.json").is_file() {
        let work = tempfile::Builder::new()
            .prefix("download-")
            .tempdir_in(&parent)?;
        let archive = work.path().join("extension.zip");
        let output = crate::update::curl()
            .args([
                "--fail",
                "--location",
                "--max-redirs",
                "5",
                "--max-time",
                "75",
                "--max-filesize",
                "8388608",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--output",
            ])
            .arg(&archive)
            .arg(item.url)
            .output()
            .context("Не удалось запустить загрузку")?;
        ensure!(
            output.status.success(),
            "Не удалось скачать {} с GitHub. Попробуйте ещё раз.",
            item.name
        );
        ensure!(
            fs::metadata(&archive)?.len() <= MAX_DOWNLOAD as u64,
            "Архив расширения слишком большой"
        );
        let bytes = fs::read(&archive)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == item.sha256,
            "Контрольная сумма расширения не совпала"
        );

        let staged = work.path().join("extension");
        unpack(&bytes, &staged).context("Не удалось распаковать расширение")?;
        let manifest =
            fs::read(staged.join("manifest.json")).context("В архиве отсутствует manifest.json")?;
        let manifest: serde_json::Value = serde_json::from_slice(&manifest)?;
        ensure!(
            manifest["manifest_version"].as_u64() == Some(3),
            "Расширение должно использовать Manifest V3"
        );
        fs::rename(staged, &folder).context("Не удалось сохранить файлы расширения")?;
    }
    Ok(Package {
        folder,
        registration: parent.join("installed.json"),
    })
}

fn unpack(bytes: &[u8], target: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut size = 0u64;
    ensure!(archive.len() <= 4096, "Слишком много файлов расширения");
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        size = size.saturating_add(entry.size());
        ensure!(size <= MAX_UNPACKED, "Файлы расширения слишком большие");
        ensure!(
            entry.enclosed_name().is_some() && !entry.is_symlink() && !entry.name()?.contains(':'),
            "Недопустимый путь в архиве"
        );
    }
    archive.extract(target)?;
    Ok(())
}
