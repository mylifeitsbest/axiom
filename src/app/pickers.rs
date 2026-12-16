//! Системные окна выбора: папка загрузок. Файл CSV для переноса паролей выбирает
//! `passwords`.

use crate::{downloads, ipc::ToUi, system::dialog};

impl super::App {
    /// «Изменить…» у папки загрузок: системное окно выбора папки, начиная с нынешней.
    pub(super) fn pick_download_folder(&mut self) {
        let start = downloads::folder();
        let picked = dialog::pick(
            &self.win().window,
            dialog::Pick::Folder,
            "Папка для загрузок",
            start.as_deref(),
            None,
        );
        if let Some(dir) = picked {
            self.set_download_folder(dir.display().to_string());
        }
    }

    /// Своя папка загрузок (пусто — системная «Загрузки»): в настройки и сразу в дело —
    /// следующий файл уже ляжет туда.
    pub(super) fn set_download_folder(&mut self, dir: String) {
        let system = downloads::system_folder();
        // Выбрали системную «Загрузки» — значит, своей папки нет: так она и дальше
        // пойдёт за системной, если ту перенесут.
        let dir = if system
            .as_deref()
            .is_some_and(|s| s == std::path::Path::new(&dir))
        {
            String::new()
        } else {
            dir
        };
        downloads::set_folder(&dir);
        self.settings.download_dir = dir;
        self.persist_settings();
        self.send(&ToUi::Settings {
            settings: &self.settings,
        });
        let shown = downloads::folder()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        self.send(&ToUi::Toast {
            text: &format!("Загрузки сохраняются в {shown}"),
        });
    }
}
