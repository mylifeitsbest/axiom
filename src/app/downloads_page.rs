//! Вкладка загрузок (`axiom://downloads`). Своего webview у неё нет: список рисует
//! интерфейс (`ui/dlpage.js`) из того же сообщения `downloads`, что и список у кнопки
//! загрузок. Здесь — открыть вкладку, убрать из списка сразу несколько строк или по
//! условию, скачать файл заново и отправить файлы в корзину.
//!
//! Интерфейс присылает только номера загрузок: путь к файлу и адрес Rust берёт из
//! своей записи. Скачать заново и удалить файлы можно, только пока вкладка загрузок
//! на экране, — как открыть страницу из истории (`history_page`).

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use super::App;
use crate::{
    downloads::{DownloadId, Prune, Status, trash},
    events::UserEvent,
    ipc::ToUi,
    tabs::{DOWNLOADS, DOWNLOADS_TITLE, TabId},
};

/// Столько ждём, что повтор загрузки начнётся. Позже новая загрузка — уже не его.
const RETRY_WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct State {
    /// «Скачать заново», которые ещё не начались.
    retries: Vec<Retry>,
}

/// Повтор загрузки: адрес открыт в фоновой вкладке, а движок вот-вот начнёт скачивать.
struct Retry {
    url: String,
    /// Вкладка запроса: начнётся загрузка — опустевшую вкладку закроем.
    tab: Option<TabId>,
    /// Прежняя строка (неудавшаяся или без файла): её заменит новая.
    replaces: Option<DownloadId>,
    /// Страница, с которой файл скачали в первый раз.
    page: String,
    at: Instant,
}

/// Откуда новая загрузка (см. [`App::download_origin`]).
pub(super) struct Origin {
    id: DownloadId,
    page: String,
    /// Вкладка, которая могла остаться пустой после начала загрузки.
    pub(super) tab: Option<TabId>,
    replaces: Option<DownloadId>,
}

impl App {
    /// «Все загрузки»: вкладка загрузок одна — есть, так переходим на неё (из другого
    /// окна она переезжает сюда), нет — открываем рядом с активной (закроют — вернёмся
    /// туда же).
    pub(super) fn open_downloads(&mut self) {
        if !self.leave_private(DOWNLOADS) {
            return;
        }
        if let Some(id) = self.tabs.downloads() {
            self.bring_tab(id);
            return;
        }
        let from = self.active();
        let id = self.tabs.add(
            self.cur,
            DOWNLOADS.into(),
            DOWNLOADS_TITLE.into(),
            false,
            None,
        );
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.opener = from;
        }
        self.activate(id);
    }

    /// Активная вкладка — загрузки.
    fn downloads_tab(&self) -> Option<TabId> {
        self.active()
            .filter(|&id| self.tabs.downloads() == Some(id))
    }

    /// Выбранные строки — из списка. Файлы остаются, идущие загрузки — тоже.
    pub(super) fn downloads_remove(&mut self, ids: &[DownloadId]) {
        let mut changed = false;
        for &id in ids {
            changed |= self.downloads.remove(id);
        }
        if changed {
            self.push_downloads();
        }
    }

    /// «Очистить список» по условию. Список уходит в ответ всегда: интерфейс ждёт его,
    /// даже если убирать уже нечего (файл вернули на место).
    pub(super) fn downloads_prune(&mut self, what: Prune) {
        self.downloads.prune(what);
        self.push_downloads();
    }

    /// «Скачать заново»: тот же адрес — в фоновой вкладке рядом с загрузками. Начнётся
    /// загрузка — вкладка закроется сама, как у ссылки на файл в новой вкладке; адрес
    /// устарел и сайт ответил страницей — она останется открытой, видно почему.
    pub(super) fn download_retry(&mut self, id: DownloadId) {
        let Some(from) = self.downloads_tab() else {
            return;
        };
        let Some(item) = self
            .downloads
            .get(id)
            .filter(|d| d.status != Status::Active)
        else {
            return;
        };
        if !is_web(&item.url) {
            self.send(&ToUi::Toast {
                text: "Этот файл заново не скачать: у загрузки нет адреса",
            });
            return;
        }
        let url = item.url.clone();
        let page = item.page.clone();
        // Файл на месте — новая загрузка будет ещё одной копией, а строка останется.
        let replaces = (item.status != Status::Done || !item.path.exists()).then_some(id);
        self.add_page_tab(url.clone(), false, Some(from), true);
        let tab = self
            .tabs
            .iter()
            .filter(|t| t.opener == Some(from) && t.url == url)
            .map(|t| t.id)
            .max();
        let retries = &mut self.dl_page.retries;
        retries.retain(|r| r.at.elapsed() < RETRY_WAIT);
        retries.push(Retry {
            url,
            tab,
            replaces,
            page,
            at: Instant::now(),
        });
    }

    /// Новая загрузка: с какой она страницы и не повтор ли это со страницы загрузок.
    /// Вызывать до того, как загрузка попадёт в список (вкладка ещё на своей странице).
    pub(super) fn download_origin(
        &mut self,
        id: DownloadId,
        url: &str,
        tab: Option<TabId>,
    ) -> Origin {
        let retries = &mut self.dl_page.retries;
        retries.retain(|r| r.at.elapsed() < RETRY_WAIT);
        // Вкладку загрузки знает только WebView2; на Linux повтор узнаём по адресу.
        let retry = retries
            .iter()
            .rposition(|r| match tab {
                Some(tab) => r.tab == Some(tab),
                None => r.url == url,
            })
            .map(|i| retries.remove(i));
        let page = self.source_page(url, tab);
        match retry {
            Some(retry) => Origin {
                id,
                page: if page.is_empty() { retry.page } else { page },
                tab: tab.or(retry.tab),
                replaces: retry.replaces,
            },
            None => Origin {
                id,
                page,
                tab,
                replaces: None,
            },
        }
    }

    /// Загрузка уже в списке: запомнить её страницу, прежнюю строку повтора — убрать.
    pub(super) fn download_origin_apply(&mut self, origin: Origin) {
        if !origin.page.is_empty() {
            self.downloads.set_page(origin.id, &origin.page);
        }
        if let Some(old) = origin.replaces {
            self.downloads.remove(old);
        }
    }

    /// Страница, с которой скачивают: что показывает вкладка (переход к файлу её не
    /// меняет), её адрес или страница, открывшая её (ссылка на файл в новой вкладке).
    /// Вкладка от ссылки из другой программы помнит, куда вернуться, но сайт той
    /// вкладки к файлу отношения не имеет — его не берём.
    fn source_page(&self, url: &str, tab: Option<TabId>) -> String {
        let Some(tab) = tab.and_then(|id| self.tabs.get(id)) else {
            return String::new();
        };
        let shown = tab.webview.as_ref().and_then(|w| w.url().ok());
        let opener = tab
            .opener
            .filter(|_| tab.from_page)
            .and_then(|id| self.tabs.get(id))
            .map(|t| t.url.clone());
        [shown, Some(tab.url.clone()), opener]
            .into_iter()
            .flatten()
            .find(|u| is_web(u) && u != url)
            .unwrap_or_default()
    }

    /// «Удалить файлы»: файлы выбранных загрузок — в корзину (в фоновом потоке:
    /// Windows может спросить, удалить ли насовсем то, что в корзину не помещается),
    /// строки — из списка. У строки без файла на диске просто убираем строку.
    pub(super) fn downloads_trash(&mut self, ids: &[DownloadId]) {
        if self.downloads_tab().is_none() {
            return;
        }
        let mut files: Vec<(DownloadId, PathBuf)> = Vec::new();
        let mut changed = false;
        for &id in ids {
            let Some(item) = self.downloads.get(id) else {
                continue;
            };
            if item.status == Status::Active {
                continue;
            }
            if item.status == Status::Done && trash::is_file(&item.path) {
                files.push((id, item.path.clone()));
            } else {
                changed |= self.downloads.remove(id);
            }
        }
        if changed {
            self.push_downloads();
        }
        if files.is_empty() {
            self.send(&ToUi::DownloadsTrashed {
                moved: 0,
                failed: 0,
            });
            return;
        }
        // Окно «Удалить насовсем?» — над окном, где нажали «Удалить файлы».
        #[cfg(windows)]
        let owner = {
            use tao::platform::windows::WindowExtWindows;
            self.win().window.hwnd()
        };
        #[cfg(not(windows))]
        let owner = 0;
        let events = self.events.clone();
        std::thread::spawn(move || {
            let paths: Vec<PathBuf> = files.iter().map(|(_, path)| path.clone()).collect();
            let gone = trash::trash(&paths, owner);
            let result = files.into_iter().map(|(id, _)| id).zip(gone).collect();
            let _ = events.send_event(UserEvent::DownloadsTrashed(result));
        });
    }

    /// Файлы ушли в корзину: их строки — из списка. Оставшиеся на месте (файл открыт
    /// в другой программе, отказались удалять насовсем) остаются и в списке.
    pub(super) fn on_downloads_trashed(&mut self, result: Vec<(DownloadId, bool)>) {
        let mut moved = 0;
        for &(id, gone) in &result {
            if gone {
                moved += 1;
                self.downloads.remove(id);
            }
        }
        self.push_downloads();
        // Итог — странице загрузок, в каком бы окне она теперь ни была.
        if let Some(win) = self.tabs.downloads().and_then(|id| self.tabs.win_of(id)) {
            self.enter(win);
        }
        self.send(&ToUi::DownloadsTrashed {
            moved,
            failed: result.len() - moved,
        });
    }
}

/// Скачать заново можно только по адресу http(s): `data:` в списке хранится без
/// содержимого, а `blob:` жил только на своей странице.
fn is_web(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && url::Url::parse(url).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_only_web_addresses() {
        assert!(is_web("https://a.example/file.zip"));
        assert!(is_web("http://127.0.0.1:8080/x.bin"));
        for url in [
            "data:",
            "blob:https://a.example/1",
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "axiom://downloads",
            "https://",
            "",
        ] {
            assert!(!is_web(url), "{url}");
        }
    }
}
