//! Плитки новой вкладки: закреплённые сайты (`storage::pinned`) и самые
//! посещаемые из истории — если их не выключили в настройках. Рисует плитки
//! `ui/newtab.js`: крестик убирает плитку, меню по правому щелчку закрепляет
//! и открепляет, плитка «+» добавляет сайт.

use super::App;
use crate::ipc::{Site, ToUi};
use crate::storage::pinned::{self, TILES};

impl App {
    /// Что показать на новой вкладке.
    pub(super) fn newtab_tiles(&self) -> Vec<Site> {
        // «Часто посещаемые сайты» выключены: только свои плитки.
        if !self.settings.newtab_frequent {
            return self.pinned.tiles(Vec::new());
        }
        // С запасом: часть частых сайтов может уже стоять среди закреплённых.
        self.pinned.tiles(self.history.top_sites(TILES * 2))
    }

    /// Крестик на плитке из истории и «Вернуть».
    pub(super) fn hide_site(&mut self, url: &str, hidden: bool) {
        if self.history.set_hidden(url, hidden) {
            self.save_hidden();
            self.push_state();
        }
    }

    /// «Закрепить», «Добавить сайт», «Изменить…» и «Вернуть» после «Открепить».
    pub(super) fn pin_site(
        &mut self,
        url: &str,
        title: &str,
        at: Option<usize>,
        replace: Option<&str>,
    ) {
        let Some(url) = pinned::normalize(url) else {
            self.send(&ToUi::Toast {
                text: "Это не похоже на адрес сайта",
            });
            return;
        };
        let changed = self.pinned.pin(url.clone(), title, at, replace);
        if !changed && !self.pinned.contains(&url) {
            self.send(&ToUi::Toast {
                text: "Закреплены все плитки: открепите одну, чтобы добавить сайт",
            });
            return;
        }
        if changed && let Err(err) = self.pinned.save(&self.paths) {
            eprintln!("закреплённые сайты не сохранены: {err:#}");
        }
        // Сайт, который закрепили, больше не числится убранным крестиком.
        let unhidden = self.history.set_hidden(&url, false);
        if unhidden {
            self.save_hidden();
        }
        if changed || unhidden {
            self.push_state();
        }
    }

    /// «Открепить» и крестик на закреплённой плитке.
    pub(super) fn unpin_site(&mut self, url: &str) {
        if !self.pinned.unpin(url) {
            return;
        }
        if let Err(err) = self.pinned.save(&self.paths) {
            eprintln!("закреплённые сайты не сохранены: {err:#}");
        }
        self.push_state();
    }

    fn save_hidden(&self) {
        if let Err(err) = self.history.save_hidden(&self.paths) {
            eprintln!("плитки не сохранены: {err:#}");
        }
    }
}
