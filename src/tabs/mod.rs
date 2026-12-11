//! Модель вкладок. Вкладка без webview — «спящая» или новая: память не занимает.

pub mod dark;
pub mod error_page;
pub mod external;
pub mod fullscreen;
pub mod identity;
pub mod links;
pub mod local_net;
pub mod media;
pub mod mini;
pub mod omnibox;
pub mod page_menu;
pub mod permissions;
pub mod popups;
pub mod script;
pub mod sleep;
pub mod snapshot;
pub mod sound;
pub mod tools;
pub mod tracking;
pub mod volume;
pub mod waking;
pub mod webview;
pub mod zoom;

use std::time::Instant;

use wry::WebView;

pub type TabId = u64;
/// Окно браузера (свой номер, не `tao::window::WindowId`: его можно сохранить).
pub type WinId = u64;

const MAX_CLOSED: usize = 25;

/// Внутренний адрес вкладки настроек. Своего webview у неё нет: настройкам нужен
/// IPC, а у вкладок его нет. Пока она активна, настройки показывает интерфейс.
pub const SETTINGS: &str = "axiom://settings";
pub const SETTINGS_TITLE: &str = "Настройки";
/// Внутренний адрес вкладки истории: так же без webview, страницу рисует интерфейс.
pub const HISTORY: &str = "axiom://history";
pub const HISTORY_TITLE: &str = "История";
/// Диспетчер задач (Shift+Esc): так же без webview, страницу рисует интерфейс.
pub const TASKS: &str = "axiom://tasks";
pub const TASKS_TITLE: &str = "Диспетчер задач";
/// Все загрузки: так же без webview, страницу рисует интерфейс.
pub const DOWNLOADS: &str = "axiom://downloads";
pub const DOWNLOADS_TITLE: &str = "Загрузки";

pub struct Tab {
    pub id: TabId,
    /// Окно, в полосе которого вкладка.
    pub win: WinId,
    pub title: String,
    pub url: String,
    pub loading: bool,
    /// Вкладка открыта из панели ИИ и ходит через её прокси.
    pub ai: bool,
    pub webview: Option<WebView>,
    pub last_active: Instant,
    /// Позиция прокрутки, сохранённая при усыплении.
    pub scroll: Option<f64>,
    /// Когда запрошено усыпление: ждём от страницы позицию прокрутки.
    pub sleep_requested: Option<Instant>,
    /// В странице недописанный текст: не усыпляем, пока вкладку снова не откроют.
    pub keep_alive: bool,
    /// Человек попросил эту вкладку не усыплять (кнопка в адресной строке).
    pub no_sleep: bool,
    /// Вкладка, с которой сайт открыл эту (`target=_blank`, `window.open`).
    pub opener: Option<TabId>,
    /// Запрос, с которым двойной поиск открыл для этой вкладки панель ИИ.
    pub ai_query: Option<String>,
    /// Страницу по адресу `url` уже открывали (в этом или прошлом запуске):
    /// её пробуждение показывает заглушку, а не пустой фон.
    pub loaded: bool,
    /// Вкладка просыпается: webview уже грузит страницу, но его не видно, пока
    /// в ней не появится что показать. На его месте заглушка «Просыпается…».
    pub waking: Option<Instant>,
    /// Звук вкладки выключен. Переживает усыпление: новый webview получает его снова.
    pub muted: bool,
    /// Страница играет звук: значок динамика на вкладке (с выдержкой на паузы, см. `sound`).
    pub sound: sound::Sound,
    /// Громкость вкладки, 0–100 % (см. `volume`). Переживает усыпление, перезапуск
    /// и Ctrl+Shift+T; новая страница во вкладке получает её снова.
    pub volume: u8,
    /// Масштаб страницы (1.0 — 100 %). Новая страница во вкладке получает масштаб
    /// своего сайта (см. `storage::zoom`), адрес без сайта — оставляет этот.
    pub zoom: f64,
    /// Вкладка окна инкогнито: страница — в отдельном окружении без записи на диск,
    /// в историю и сессию не попадает. Задаётся окном и не меняется: между обычными
    /// окнами и окнами инкогнито вкладки не переезжают.
    pub private: bool,
    /// Закреплена: узкая, только значок, стоит в начале полосы перед остальными.
    /// Меняют через [`TabStore::set_pinned`]; поменяли напрямую — потом
    /// [`TabStore::settle`]: закреплённые должны стоять первыми.
    pub pinned: bool,
}

impl Tab {
    pub fn is_newtab(&self) -> bool {
        self.url == omnibox::NEWTAB
    }

    pub fn is_settings(&self) -> bool {
        self.url == SETTINGS
    }

    pub fn is_history(&self) -> bool {
        self.url == HISTORY
    }

    pub fn is_tasks(&self) -> bool {
        self.url == TASKS
    }

    pub fn is_downloads(&self) -> bool {
        self.url == DOWNLOADS
    }

    /// Служебная вкладка без страницы и webview: новая вкладка, настройки, история,
    /// диспетчер задач или загрузки.
    pub fn is_internal(&self) -> bool {
        self.is_newtab()
            || self.is_settings()
            || self.is_history()
            || self.is_tasks()
            || self.is_downloads()
    }

    pub fn is_sleeping(&self) -> bool {
        self.webview.is_none() && !self.is_internal()
    }

    pub fn is_waking(&self) -> bool {
        self.waking.is_some() && self.webview.is_some()
    }

    /// Webview активной вкладки можно показывать. Просыпающаяся страница на Linux
    /// спрятана до загрузки, а на Windows лежит под окном интерфейса
    /// (см. `webview::WAKES_BEHIND`).
    pub fn page_visible(&self) -> bool {
        webview::WAKES_BEHIND || !self.is_waking()
    }

    /// Звук движка выключен: кнопкой или громкостью 0 % (см. `volume::ZERO_IS_MUTE`).
    pub fn engine_muted(&self) -> bool {
        volume::engine_muted(self.muted, self.volume)
    }

    /// Вкладку не усыпляют: попросили для неё самой или её сайт в списке `sites`
    /// (`settings.no_sleep_sites`).
    pub fn kept_awake(&self, sites: &[String]) -> bool {
        self.no_sleep || sleep::site_kept(sites, &self.url)
    }

    /// Флаги самой вкладки и список сайтов «не усыплять» не мешают её усыпить.
    /// Активность, звук и загрузки проверяет `App::sleep_candidates`: им нужен webview.
    pub fn may_sleep(&self, sites: &[String]) -> bool {
        !self.kept_awake(sites) && !self.keep_alive && self.sleep_requested.is_none()
    }
}

#[derive(Debug, Clone)]
pub struct ClosedTab {
    pub url: String,
    pub title: String,
    pub ai: bool,
    /// Ctrl+Shift+T возвращает вкладку вместе с «не усыплять» и громкостью.
    pub no_sleep: bool,
    pub volume: u8,
    /// Закреплённая возвращается закреплённой.
    pub pinned: bool,
    /// Место в полосе своего окна.
    pub index: usize,
    /// Окно, где вкладка была: Ctrl+Shift+T возвращает её туда, если оно ещё открыто.
    pub win: WinId,
    /// Из окна инкогнито: её вернёт только окно инкогнито, а с последним из них она
    /// забывается.
    pub private: bool,
}

/// Вкладки всех окон. Порядок в полосе окна — порядок его вкладок в общем списке.
#[derive(Default)]
pub struct TabStore {
    tabs: Vec<Tab>,
    /// Активная вкладка каждого окна.
    active: Vec<(WinId, TabId)>,
    next_id: TabId,
    closed: Vec<ClosedTab>,
    /// Окна инкогнито: их вкладки — `private`.
    private_wins: Vec<WinId>,
}

impl TabStore {
    /// Вкладки всех окон.
    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.tabs.iter_mut()
    }

    /// Вкладки окна `win` в порядке его полосы.
    pub fn in_window(&self, win: WinId) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().filter(move |t| t.win == win)
    }

    /// Сколько вкладок в окне `win`.
    pub fn count(&self, win: WinId) -> usize {
        self.in_window(win).count()
    }

    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Окно вкладки.
    pub fn win_of(&self, id: TabId) -> Option<WinId> {
        self.get(id).map(|t| t.win)
    }

    /// Окно `win` — окно инкогнито: новые вкладки в нём — `private`.
    pub fn mark_private(&mut self, win: WinId) {
        if !self.private_wins.contains(&win) {
            self.private_wins.push(win);
        }
    }

    /// Окно `win` — окно инкогнито.
    pub fn is_private_window(&self, win: WinId) -> bool {
        self.private_wins.contains(&win)
    }

    /// Вкладка из окна инкогнито.
    pub fn is_private(&self, id: TabId) -> bool {
        self.get(id).is_some_and(|t| t.private)
    }

    /// Активная вкладка окна `win`.
    pub fn active(&self, win: WinId) -> Option<TabId> {
        self.active
            .iter()
            .find(|(w, _)| *w == win)
            .map(|&(_, id)| id)
    }

    pub fn active_tab(&self, win: WinId) -> Option<&Tab> {
        self.active(win).and_then(|id| self.get(id))
    }

    /// Вкладка активна в своём окне (её страница на экране, если окно не свёрнуто).
    pub fn is_active(&self, id: TabId) -> bool {
        self.active.iter().any(|&(_, a)| a == id)
    }

    /// Делает вкладку активной в её окне.
    pub fn set_active(&mut self, id: TabId) {
        let Some(win) = self.win_of(id) else {
            return;
        };
        self.active.retain(|(w, _)| *w != win);
        self.active.push((win, id));
    }

    /// Место вкладки в полосе её окна.
    pub fn index_of(&self, id: TabId) -> Option<usize> {
        let win = self.win_of(id)?;
        self.in_window(win).position(|t| t.id == id)
    }

    /// Вкладка настроек, если она открыта (она всегда одна).
    pub fn settings(&self) -> Option<TabId> {
        self.tabs.iter().find(|t| t.is_settings()).map(|t| t.id)
    }

    /// Вкладка истории, если она открыта (она тоже всегда одна).
    pub fn history(&self) -> Option<TabId> {
        self.tabs.iter().find(|t| t.is_history()).map(|t| t.id)
    }

    /// Диспетчер задач, если он открыт (он тоже всегда один).
    pub fn tasks(&self) -> Option<TabId> {
        self.tabs.iter().find(|t| t.is_tasks()).map(|t| t.id)
    }

    /// Вкладка загрузок, если она открыта (она тоже всегда одна).
    pub fn downloads(&self) -> Option<TabId> {
        self.tabs.iter().find(|t| t.is_downloads()).map(|t| t.id)
    }

    /// Добавляет вкладку без webview в окно `win`. `at` — место в его полосе,
    /// `None` — после активной.
    pub fn add(
        &mut self,
        win: WinId,
        url: String,
        title: String,
        ai: bool,
        at: Option<usize>,
    ) -> TabId {
        self.next_id += 1;
        let id = self.next_id;
        self.insert(win, id, url, title, ai, at);
        id
    }

    /// Как [`add`](Self::add), но с готовым id: вкладка под окно сайта, webview
    /// которой уже создан (`popups::open_linked`, id не пересекаются с обычными).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn adopt(
        &mut self,
        win: WinId,
        id: TabId,
        url: String,
        title: String,
        ai: bool,
        at: Option<usize>,
    ) {
        if self.get(id).is_none() {
            self.insert(win, id, url, title, ai, at);
        }
    }

    fn insert(
        &mut self,
        win: WinId,
        id: TabId,
        url: String,
        title: String,
        ai: bool,
        at: Option<usize>,
    ) {
        let tab = Tab {
            id,
            win,
            title,
            url,
            loading: false,
            ai,
            webview: None,
            last_active: Instant::now(),
            scroll: None,
            sleep_requested: None,
            keep_alive: false,
            no_sleep: false,
            opener: None,
            ai_query: None,
            loaded: false,
            waking: None,
            muted: false,
            sound: sound::Sound::default(),
            volume: volume::FULL,
            zoom: 1.0,
            private: self.is_private_window(win),
            pinned: false,
        };
        self.place(tab, at);
    }

    /// Места вкладок окна `win` в общем списке, по порядку его полосы.
    fn slots(&self, win: WinId) -> Vec<usize> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.win == win)
            .map(|(i, _)| i)
            .collect()
    }

    /// Сколько закреплённых вкладок в окне `win` (они всегда первые в полосе).
    pub fn pinned_count(&self, win: WinId) -> usize {
        self.in_window(win).filter(|t| t.pinned).count()
    }

    /// Ставит вкладку в полосу её окна: `at` — место в полосе, `None` — после активной.
    /// Закреплённая встаёт только среди закреплённых, обычная — только после них.
    fn place(&mut self, tab: Tab, at: Option<usize>) {
        let win = tab.win;
        let at = at
            .or_else(|| {
                self.active(win)
                    .and_then(|a| self.index_of(a))
                    .map(|i| i + 1)
            })
            .unwrap_or(usize::MAX);
        let pinned = self.pinned_count(win);
        let at = if tab.pinned {
            at.min(pinned)
        } else {
            at.max(pinned)
        };
        let slots = self.slots(win);
        let index = match slots.get(at) {
            Some(&slot) => slot,
            None => slots.last().map_or(self.tabs.len(), |&last| last + 1),
        };
        self.tabs.insert(index, tab);
    }

    /// Закрепляет вкладку (в конец закреплённых) или открепляет (первой после них),
    /// как в Chrome и Firefox.
    pub fn set_pinned(&mut self, id: TabId, pinned: bool) {
        let Some(from) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if self.tabs[from].pinned == pinned {
            return;
        }
        let mut tab = self.tabs.remove(from);
        tab.pinned = pinned;
        let at = self.pinned_count(tab.win);
        self.place(tab, Some(at));
    }

    /// Наводит порядок в полосе окна `win` после того, как вкладкам поменяли флаги
    /// напрямую (восстановление сессии): закреплённые — первыми, в прежнем порядке.
    pub fn settle(&mut self, win: WinId) {
        let mut order: Vec<TabId> = self
            .in_window(win)
            .filter(|t| t.pinned)
            .map(|t| t.id)
            .collect();
        order.extend(self.in_window(win).filter(|t| !t.pinned).map(|t| t.id));
        self.reorder(win, &order);
    }

    /// Переставляет вкладки окна `win` в порядке `order` (места окна в общем списке
    /// те же). Вкладки, которых нет в `order`, — в конец, в прежнем порядке.
    fn reorder(&mut self, win: WinId, order: &[TabId]) {
        let rank: std::collections::HashMap<TabId, usize> =
            order.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let slots = self.slots(win);
        let mut strip: Vec<Tab> = slots.iter().rev().map(|&i| self.tabs.remove(i)).collect();
        strip.reverse();
        strip.sort_by_key(|t| rank.get(&t.id).copied().unwrap_or(usize::MAX));
        for (&slot, tab) in slots.iter().zip(strip) {
            self.tabs.insert(slot, tab);
        }
    }

    /// Удаляет вкладку (webview уничтожается вместе с ней). `remember` — запомнить
    /// для Ctrl+Shift+T (вкладку, открытую ради загрузки, возвращать незачем).
    pub fn remove(&mut self, id: TabId, remember: bool) -> Option<Tab> {
        let index = self.index_of(id)?;
        let at = self.tabs.iter().position(|t| t.id == id)?;
        let tab = self.tabs.remove(at);
        if remember && !tab.is_internal() {
            self.closed.push(ClosedTab {
                url: tab.url.clone(),
                title: tab.title.clone(),
                ai: tab.ai,
                no_sleep: tab.no_sleep,
                volume: tab.volume,
                pinned: tab.pinned,
                index,
                win: tab.win,
                private: tab.private,
            });
            if self.closed.len() > MAX_CLOSED {
                self.closed.remove(0);
            }
        }
        self.active.retain(|&(_, a)| a != id);
        Some(tab)
    }

    /// Последняя закрытая вкладка окна такого же вида: обычное окно возвращает
    /// только обычные вкладки, окно инкогнито — только вкладки инкогнито.
    pub fn pop_closed(&mut self, private: bool) -> Option<ClosedTab> {
        let at = self.closed.iter().rposition(|c| c.private == private)?;
        Some(self.closed.remove(at))
    }

    pub fn can_restore(&self, private: bool) -> bool {
        self.closed.iter().any(|c| c.private == private)
    }

    /// Закрылось последнее окно инкогнито: его закрытые вкладки больше не вернуть.
    pub fn forget_private_closed(&mut self) {
        self.closed.retain(|c| !c.private);
    }

    /// Переставляет вкладку на место `to` в полосе её окна (закреплённую — только
    /// среди закреплённых, обычную — только после них).
    pub fn move_to(&mut self, id: TabId, to: usize) {
        if let Some(from) = self.tabs.iter().position(|t| t.id == id) {
            let tab = self.tabs.remove(from);
            self.place(tab, Some(to));
        }
    }

    /// Переносит вкладку в окно `win` на место `at` его полосы (`None` — в конец).
    /// Закреплённая остаётся закреплённой и встаёт среди закреплённых того окна.
    /// В прежнем окне она перестаёт быть активной: какую открыть там вместо неё,
    /// решает вызывающий.
    pub fn move_to_window(&mut self, id: TabId, win: WinId, at: Option<usize>) {
        let Some(from) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let mut tab = self.tabs.remove(from);
        if tab.win != win {
            self.active.retain(|&(_, a)| a != id);
        }
        tab.win = win;
        self.place(tab, Some(at.unwrap_or(usize::MAX)));
    }

    /// Окно закрылось: его активная больше не нужна.
    pub fn forget_window(&mut self, win: WinId) {
        self.active.retain(|(w, _)| *w != win);
        self.private_wins.retain(|&w| w != win);
    }

    /// Соседняя вкладка в полосе её окна по кругу: `step = 1` — следующая, `-1` — предыдущая.
    pub fn neighbor(&self, id: TabId, step: isize) -> Option<TabId> {
        let win = self.win_of(id)?;
        let strip: Vec<TabId> = self.in_window(win).map(|t| t.id).collect();
        let len = strip.len() as isize;
        if len == 0 {
            return None;
        }
        let i = strip.iter().position(|&t| t == id)? as isize;
        let j = (i + step).rem_euclid(len) as usize;
        strip.get(j).copied()
    }

    /// Ctrl+1..8 — по номеру в полосе окна `win`, Ctrl+9 — последняя.
    pub fn nth(&self, win: WinId, n: u8) -> Option<TabId> {
        if n >= 9 {
            return self.in_window(win).last().map(|t| t.id);
        }
        self.in_window(win)
            .nth(usize::from(n.saturating_sub(1)))
            .map(|t| t.id)
    }

    /// Куда поставить вкладку, открытую со страницы `opener`: сразу за ней и за теми,
    /// что она уже открыла, — несколько ссылок в фоне встают по порядку, как в Chrome.
    /// Место — в полосе окна `opener`; от закреплённой — первой после закреплённых.
    pub fn child_index(&self, opener: TabId) -> Option<usize> {
        let win = self.win_of(opener)?;
        let start = (self.index_of(opener)? + 1).max(self.pinned_count(win));
        let children = self
            .in_window(win)
            .skip(start)
            .take_while(|t| t.opener == Some(opener))
            .count();
        Some(start + children)
    }

    /// Какую вкладку окна `win` активировать после закрытия вкладки с индексом `index`.
    pub fn successor_for(&self, win: WinId, index: usize) -> Option<TabId> {
        let strip: Vec<TabId> = self.in_window(win).map(|t| t.id).collect();
        strip
            .get(index)
            .or_else(|| strip.get(index.saturating_sub(1)))
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: WinId = 1;

    fn store(n: usize) -> TabStore {
        let mut s = TabStore::default();
        for i in 0..n {
            let id = s.add(
                W,
                format!("https://t{i}.example/"),
                format!("t{i}"),
                false,
                None,
            );
            s.set_active(id);
        }
        s
    }

    #[test]
    fn order_and_neighbors() {
        let mut s = store(3);
        let ids: Vec<TabId> = s.iter().map(|t| t.id).collect();
        assert_eq!(s.neighbor(ids[2], 1), Some(ids[0]));
        assert_eq!(s.neighbor(ids[0], -1), Some(ids[2]));
        assert_eq!(s.nth(W, 9), Some(ids[2]));
        s.move_to(ids[2], 0);
        assert_eq!(s.iter().next().map(|t| t.id), Some(ids[2]));
    }

    #[test]
    fn close_and_restore() {
        let mut s = store(2);
        let first = s.iter().next().map(|t| t.id).unwrap_or_default();
        assert!(s.remove(first, true).is_some());
        assert_eq!(s.count(W), 1);
        let closed = s.pop_closed(false);
        assert_eq!(closed.map(|c| c.index), Some(0));
        assert!(!s.can_restore(false));
    }

    #[test]
    fn settings_tab_is_internal() {
        let mut s = store(1);
        let id = s.add(W, SETTINGS.into(), SETTINGS_TITLE.into(), false, None);
        assert_eq!(s.settings(), Some(id));
        let tab = s.get(id);
        assert!(tab.is_some_and(|t| t.is_internal() && !t.is_sleeping()));
        // Закрытые настройки не возвращаются по Ctrl+Shift+T как обычная страница.
        assert!(s.remove(id, true).is_some());
        assert!(!s.can_restore(false));
        assert_eq!(s.settings(), None);
    }

    #[test]
    fn history_tab_is_internal() {
        let mut s = store(1);
        assert_eq!(s.history(), None);
        let id = s.add(W, HISTORY.into(), HISTORY_TITLE.into(), false, None);
        assert_eq!(s.history(), Some(id));
        assert_eq!(s.settings(), None);
        assert!(
            s.get(id)
                .is_some_and(|t| t.is_internal() && !t.is_sleeping())
        );
        // Открыли страницу из истории в той же вкладке — это уже обычная вкладка.
        if let Some(t) = s.get_mut(id) {
            t.url = "https://a.example/".into();
        }
        assert_eq!(s.history(), None);
        assert!(s.get(id).is_some_and(|t| !t.is_internal()));
    }

    #[test]
    fn tasks_tab_is_internal() {
        let mut s = store(1);
        assert_eq!(s.tasks(), None);
        let id = s.add(W, TASKS.into(), TASKS_TITLE.into(), false, None);
        assert_eq!(s.tasks(), Some(id));
        assert_eq!(s.history(), None);
        assert!(
            s.get(id)
                .is_some_and(|t| t.is_internal() && !t.is_sleeping())
        );
    }

    #[test]
    fn downloads_tab_is_internal() {
        let mut s = store(1);
        assert_eq!(s.downloads(), None);
        let id = s.add(W, DOWNLOADS.into(), DOWNLOADS_TITLE.into(), false, None);
        assert_eq!(s.downloads(), Some(id));
        assert_eq!(s.history(), None);
        assert!(
            s.get(id)
                .is_some_and(|t| t.is_internal() && !t.is_sleeping())
        );
        // Закрытая вкладка загрузок не возвращается по Ctrl+Shift+T.
        assert!(s.remove(id, true).is_some());
        assert!(!s.can_restore(false));
    }

    #[test]
    fn children_open_in_order() {
        let mut s = store(3);
        let ids: Vec<TabId> = s.iter().map(|t| t.id).collect();
        let opener = ids[0];
        assert_eq!(s.child_index(opener), Some(1));
        let a = s.add(
            W,
            "https://a/".into(),
            String::new(),
            false,
            s.child_index(opener),
        );
        if let Some(t) = s.get_mut(a) {
            t.opener = Some(opener);
        }
        let b = s.add(
            W,
            "https://b/".into(),
            String::new(),
            false,
            s.child_index(opener),
        );
        if let Some(t) = s.get_mut(b) {
            t.opener = Some(opener);
        }
        let order: Vec<TabId> = s.iter().map(|t| t.id).collect();
        assert_eq!(order, vec![opener, a, b, ids[1], ids[2]]);
        // У последней вкладки детей нет — новая встаёт в конец.
        assert_eq!(s.child_index(ids[2]), Some(5));
        assert_eq!(s.child_index(999), None);
    }

    #[test]
    fn closed_tab_remembers_no_sleep() {
        let mut s = store(2);
        let first = s.iter().next().map(|t| t.id).unwrap_or_default();
        if let Some(tab) = s.get_mut(first) {
            tab.no_sleep = true;
        }
        assert!(s.remove(first, true).is_some());
        assert_eq!(s.pop_closed(false).map(|c| c.no_sleep), Some(true));
    }

    #[test]
    fn closed_tab_remembers_volume() {
        let mut s = store(2);
        let ids: Vec<TabId> = s.iter().map(|t| t.id).collect();
        // Новая вкладка — на полной громкости.
        assert!(s.iter().all(|t| t.volume == volume::FULL));
        if let Some(tab) = s.get_mut(ids[1]) {
            tab.volume = 35;
        }
        assert!(s.remove(ids[1], true).is_some());
        assert_eq!(s.pop_closed(false).map(|c| c.volume), Some(35));
    }

    #[test]
    fn windows_keep_their_own_strip_and_active() {
        let mut s = store(3);
        let ids: Vec<TabId> = s.iter().map(|t| t.id).collect();
        // Второе окно со своей вкладкой: полоса и активная — свои.
        let other = s.add(2, "https://o.example/".into(), String::new(), false, None);
        s.set_active(other);
        assert_eq!(s.count(W), 3);
        assert_eq!(s.count(2), 1);
        assert_eq!(s.active(W), Some(ids[2]));
        assert_eq!(s.active(2), Some(other));
        assert!(s.is_active(ids[2]) && s.is_active(other) && !s.is_active(ids[0]));
        assert_eq!(s.index_of(other), Some(0));
        assert_eq!(s.nth(2, 1), Some(other));
        assert_eq!(s.nth(W, 9), Some(ids[2]));
        // Соседи по кругу — только в своём окне.
        assert_eq!(s.neighbor(ids[2], 1), Some(ids[0]));
        assert_eq!(s.neighbor(other, 1), Some(other));
        // Новая вкладка встаёт после активной своего окна.
        let next = s.add(W, "https://n.example/".into(), String::new(), false, None);
        assert_eq!(s.index_of(next), Some(3));
        let order: Vec<TabId> = s.in_window(W).map(|t| t.id).collect();
        assert_eq!(order, vec![ids[0], ids[1], ids[2], next]);
    }

    #[test]
    fn tab_moves_between_windows() {
        let mut s = store(3);
        let ids: Vec<TabId> = s.iter().map(|t| t.id).collect();
        let other = s.add(2, "https://o.example/".into(), String::new(), false, None);
        s.set_active(other);
        // Активную вкладку первого окна — в начало полосы второго.
        s.move_to_window(ids[2], 2, Some(0));
        assert_eq!(s.win_of(ids[2]), Some(2));
        assert_eq!(s.active(W), None);
        assert_eq!(s.active(2), Some(other));
        let strip: Vec<TabId> = s.in_window(2).map(|t| t.id).collect();
        assert_eq!(strip, vec![ids[2], other]);
        // Без места — в конец.
        s.move_to_window(ids[0], 2, None);
        let strip: Vec<TabId> = s.in_window(2).map(|t| t.id).collect();
        assert_eq!(strip, vec![ids[2], other, ids[0]]);
        assert_eq!(s.count(W), 1);
        // В новое окно, где вкладок ещё нет.
        s.move_to_window(ids[1], 3, None);
        assert_eq!(s.count(W), 0);
        assert_eq!(s.nth(3, 1), Some(ids[1]));
        // Переставить внутри окна.
        s.move_to(ids[0], 0);
        let strip: Vec<TabId> = s.in_window(2).map(|t| t.id).collect();
        assert_eq!(strip, vec![ids[0], ids[2], other]);
        assert_eq!(s.successor_for(2, 3), Some(other));
        assert_eq!(s.successor_for(W, 0), None);
    }

    fn strip(s: &TabStore, win: WinId) -> Vec<TabId> {
        s.in_window(win).map(|t| t.id).collect()
    }

    #[test]
    fn pinned_tabs_stay_first() {
        let mut s = store(4);
        let ids = strip(&s, W);
        // Закрепили третью — она первая; потом четвёртую — она за третьей.
        s.set_pinned(ids[2], true);
        assert_eq!(strip(&s, W), vec![ids[2], ids[0], ids[1], ids[3]]);
        s.set_pinned(ids[3], true);
        assert_eq!(strip(&s, W), vec![ids[2], ids[3], ids[0], ids[1]]);
        assert_eq!(s.pinned_count(W), 2);
        // Обычную нельзя поставить между закреплёнными, закреплённую — после обычных.
        s.move_to(ids[0], 0);
        assert_eq!(strip(&s, W), vec![ids[2], ids[3], ids[0], ids[1]]);
        s.move_to(ids[2], 3);
        assert_eq!(strip(&s, W), vec![ids[3], ids[2], ids[0], ids[1]]);
        // Новая вкладка после активной закреплённой встаёт после закреплённых.
        s.set_active(ids[3]);
        let new = s.add(W, "https://n.example/".into(), String::new(), false, None);
        assert_eq!(s.index_of(new), Some(2));
        // Открепили — первой после закреплённых.
        s.set_pinned(ids[3], false);
        assert_eq!(strip(&s, W), vec![ids[2], ids[3], new, ids[0], ids[1]]);
        assert_eq!(s.pinned_count(W), 1);
    }

    #[test]
    fn links_from_pinned_tab_open_after_pinned_in_order() {
        let mut s = store(3);
        let ids = strip(&s, W);
        s.set_pinned(ids[0], true);
        s.set_pinned(ids[1], true);
        let a = s.add(
            W,
            "https://a/".into(),
            String::new(),
            false,
            s.child_index(ids[0]),
        );
        if let Some(t) = s.get_mut(a) {
            t.opener = Some(ids[0]);
        }
        let b = s.add(
            W,
            "https://b/".into(),
            String::new(),
            false,
            s.child_index(ids[0]),
        );
        if let Some(t) = s.get_mut(b) {
            t.opener = Some(ids[0]);
        }
        assert_eq!(strip(&s, W), vec![ids[0], ids[1], a, b, ids[2]]);
        assert!(s.get(a).is_some_and(|t| !t.pinned));
    }

    #[test]
    fn pinned_survives_close_and_window_move() {
        let mut s = store(3);
        let ids = strip(&s, W);
        s.set_pinned(ids[1], true);
        assert!(s.remove(ids[1], true).is_some());
        let closed = s.pop_closed(false);
        assert!(closed.as_ref().is_some_and(|c| c.pinned && c.index == 0));
        // В другом окне закреплённая встаёт среди закреплённых, а не в конец.
        let other = s.add(2, "https://o.example/".into(), String::new(), false, None);
        s.set_pinned(ids[2], true);
        s.move_to_window(ids[2], 2, None);
        assert_eq!(strip(&s, 2), vec![ids[2], other]);
        assert!(s.get(ids[2]).is_some_and(|t| t.pinned));
        // Флаги поменяли напрямую (восстановление сессии) — `settle` наводит порядок.
        let last = s.add(2, "https://l.example/".into(), String::new(), false, None);
        if let Some(t) = s.get_mut(last) {
            t.pinned = true;
        }
        s.settle(2);
        assert_eq!(strip(&s, 2), vec![ids[2], last, other]);
        assert_eq!(strip(&s, W), vec![ids[0]]);
    }

    #[test]
    fn closed_tab_remembers_its_window() {
        let mut s = store(2);
        let other = s.add(2, "https://o.example/".into(), String::new(), false, None);
        s.add(2, "https://p.example/".into(), String::new(), false, None);
        assert!(s.remove(other, true).is_some());
        let closed = s.pop_closed(false);
        assert_eq!(closed.as_ref().map(|c| c.win), Some(2));
        assert_eq!(closed.map(|c| c.index), Some(0));
        // Закрыли окно: его активной больше нет.
        let last = s.nth(2, 1).unwrap_or_default();
        s.set_active(last);
        s.forget_window(2);
        assert_eq!(s.active(2), None);
        assert!(s.active(W).is_some());
    }

    #[test]
    fn private_window_keeps_its_own_closed_tabs() {
        let mut s = store(2);
        s.mark_private(2);
        let secret = s.add(2, "https://p.example/".into(), String::new(), false, None);
        s.add(2, "https://q.example/".into(), String::new(), false, None);
        assert!(s.is_private(secret) && s.is_private_window(2));
        assert!(!s.iter().filter(|t| t.win == W).any(|t| t.private));
        let first = s.nth(W, 1).unwrap_or_default();
        assert!(s.remove(first, true).is_some());
        assert!(s.remove(secret, true).is_some());
        // Обычное окно не вернёт вкладку инкогнито, и наоборот.
        assert_eq!(
            s.pop_closed(false).map(|c| c.url),
            Some("https://t0.example/".to_string())
        );
        assert!(!s.can_restore(false));
        assert!(s.can_restore(true));
        // Последнее окно инкогнито закрылось — его закрытых вкладок больше нет.
        s.forget_window(2);
        s.forget_private_closed();
        assert!(!s.can_restore(true));
        assert!(!s.is_private_window(2));
    }
}
