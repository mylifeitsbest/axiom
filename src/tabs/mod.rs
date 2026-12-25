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
pub mod passwords;
pub mod permissions;
pub mod popups;
pub mod script;
pub mod sleep;
pub mod snapshot;
pub mod sound;
pub mod split;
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
/// Группа вкладок (свой номер, не пересекается с вкладками).
pub type GroupId = u64;
/// Рабочее пространство окна (свой номер).
pub type SpaceId = u64;

/// Цвета групп, как в Chrome. Как каждый выглядит в светлой и тёмной теме, решает
/// интерфейс; в сессию и из интерфейса приходит только имя.
pub const GROUP_COLORS: [&str; 9] = [
    "grey", "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange",
];
/// Длиннее название группы не бывает (в символах): на метке всё равно не поместится.
pub const MAX_GROUP_NAME: usize = 64;

/// Цвет группы по имени; неизвестный — `None`.
pub fn group_color(name: &str) -> Option<&'static str> {
    GROUP_COLORS.iter().find(|&&c| c == name).copied()
}

/// Название группы: без переводов строк и пробелов по краям, не длиннее
/// [`MAX_GROUP_NAME`] символов.
pub fn group_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_GROUP_NAME)
        .collect();
    name.trim().to_string()
}

/// Название пространства, которое окно получает само, пока человек не создал своих.
pub const DEFAULT_SPACE_NAME: &str = "Основное";
/// Цвет пространства «Основное».
const DEFAULT_SPACE_COLOR: &str = GROUP_COLORS[1];

/// Значок пространства: эмодзи или пара знаков, без пробелов и переводов строк.
/// Пустой — значка нет (интерфейс рисует первую букву названия). Негодный — `None`.
pub fn space_icon(icon: &str) -> Option<String> {
    let icon = icon.trim();
    let ok = icon.chars().count() <= 8
        && icon.len() <= 32
        && !icon.chars().any(|c| c.is_control() || c.is_whitespace());
    ok.then(|| icon.to_string())
}

/// Рабочее пространство, как в Zen: свой набор вкладок окна со своим названием, значком
/// и цветом. Каждая вкладка — в одном пространстве своего окна, закреплённые тоже
/// (у каждого пространства свои закреплённые, как в Zen по умолчанию); в полосе видны
/// только вкладки открытого пространства. Группа целиком живёт в одном пространстве.
/// У окна всегда есть хотя бы одно пространство; пустое пространство не пропадает.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Space {
    pub id: SpaceId,
    pub win: WinId,
    pub name: String,
    /// Эмодзи (см. [`space_icon`]); пустой — первая буква названия.
    pub icon: String,
    pub color: &'static str,
    /// Вкладка, открытая в нём последней: переключение возвращает на неё.
    pub last: Option<TabId>,
}

impl Space {
    /// Пространство таким, каким окно получает его само: его незачем писать в сессию.
    pub fn is_default(&self) -> bool {
        self.name == DEFAULT_SPACE_NAME && self.icon.is_empty() && self.color == DEFAULT_SPACE_COLOR
    }
}

/// Группа вкладок, как в Chrome: цветная метка с названием перед своими вкладками,
/// сворачивается щелчком. Вкладки группы стоят в полосе подряд, закреплённых в
/// группах не бывает; группа живёт в одном окне и пропадает с последней вкладкой.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: GroupId,
    pub win: WinId,
    pub name: String,
    pub color: &'static str,
    /// Свёрнута: видна только метка, вкладки спрятаны. Активная вкладка в свёрнутой
    /// группе не бывает: перейти на вкладку значит развернуть её группу.
    pub collapsed: bool,
}

/// Чем была группа закрытой вкладки: Ctrl+Shift+T возвращает вкладку в неё, а если
/// группы уже нет — собирает её заново.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedGroup {
    pub id: GroupId,
    pub name: String,
    pub color: &'static str,
}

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
    pub sleep_requested: Option<sleep::Request>,
    /// WebView2 сообщает о начале захвата, но не о его завершении.
    /// До смены документа бережём звонок даже во время тишины.
    pub capture: bool,
    /// В странице недописанный текст: не усыпляем, пока вкладку снова не откроют.
    pub keep_alive: bool,
    /// Человек попросил эту вкладку не усыплять (кнопка в адресной строке).
    pub no_sleep: bool,
    /// Куда вернуться, когда эту вкладку закроют: вкладка, с которой сайт открыл
    /// эту (`target=_blank`, `window.open`), или вкладка, которая была на экране,
    /// когда эту открыли настройки, история или ссылка из другой программы.
    pub opener: Option<TabId>,
    /// `opener` — страница, ссылкой с которой открыта эта вкладка. Только тогда
    /// файл, скачанный в этой вкладке, подписан сайтом `opener` (см. `source_page`):
    /// ссылка из другой программы к открытому сайту отношения не имеет (#149).
    pub from_page: bool,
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
    /// Группа вкладки (см. [`Group`]). Меняют через `TabStore`; поменяли напрямую —
    /// потом [`TabStore::settle`]: вкладки группы должны стоять подряд.
    pub group: Option<GroupId>,
    /// Рабочее пространство вкладки (см. [`Space`]). Меняют через `TabStore`.
    pub space: SpaceId,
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

    /// Вкладку можно поставить в разделённый вид: страница сайта или новая вкладка,
    /// не закреплённая. Настройки, история, загрузки и диспетчер задач — нет: их рисует
    /// интерфейс во всю область страницы.
    pub fn splittable(&self) -> bool {
        !self.pinned && (!self.is_internal() || self.is_newtab())
    }

    /// Флаги самой вкладки и список сайтов «не усыплять» не мешают её усыпить.
    /// Активность, звук и загрузки проверяет `App::sleep_candidates`: им нужен webview.
    pub fn may_sleep(&self, sites: &[String]) -> bool {
        !self.capture
            && !self.kept_awake(sites)
            && !self.keep_alive
            && self.sleep_requested.is_none()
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
    /// Вкладка была в группе: возвращается в неё.
    pub group: Option<ClosedGroup>,
    /// Пространство, где вкладка была: возвращается в него, если оно ещё есть.
    pub space: SpaceId,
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
    /// Группы всех окон.
    groups: Vec<Group>,
    next_group: GroupId,
    /// Пары вкладок разделённого вида (см. `split`): левая в полосе сразу перед правой.
    splits: Vec<split::Split>,
    /// Пространства всех окон, в порядке переключателя.
    spaces: Vec<Space>,
    next_space: SpaceId,
    /// Открытое пространство каждого окна.
    shown: Vec<(WinId, SpaceId)>,
    /// Пространства выключены в настройках: вкладки всех пространств окна видны вместе
    /// (каждая помнит своё пространство и вернётся в него, когда их включат).
    spaces_off: bool,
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
    /// Вкладка в свёрнутой группе разворачивает её, как в Chrome, а вкладка другого
    /// пространства открывает своё пространство (диспетчер задач, Ctrl+Shift+T).
    pub fn set_active(&mut self, id: TabId) {
        let Some(tab) = self.get(id) else {
            return;
        };
        let (win, group, space) = (tab.win, tab.group, tab.space);
        if let Some(g) = group.and_then(|g| self.group_mut(g)) {
            g.collapsed = false;
        }
        self.active.retain(|(w, _)| *w != win);
        self.active.push((win, id));
        if let Some(s) = self.space_mut(space).filter(|s| s.win == win) {
            s.last = Some(id);
            self.show_space(win, space);
        }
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
        self.add_in_group(win, url, title, ai, at, None)
    }

    /// Как [`add`](Self::add), но сразу в группу `group` (если она есть в этом окне):
    /// вкладка со страницы, открытой из вкладки группы, копия вкладки группы,
    /// «Новая вкладка в группе». Встаёт среди вкладок группы — с края, если `at` за ними.
    pub fn add_in_group(
        &mut self,
        win: WinId,
        url: String,
        title: String,
        ai: bool,
        at: Option<usize>,
        group: Option<GroupId>,
    ) -> TabId {
        self.next_id += 1;
        let id = self.next_id;
        self.insert(win, id, url, title, ai, at, group);
        id
    }

    /// Как [`add`](Self::add), но с готовым id: вкладка под окно сайта, webview
    /// которой уже создан (`popups::open_linked`, id не пересекаются с обычными).
    #[cfg_attr(not(windows), allow(dead_code))]
    #[allow(clippy::too_many_arguments)]
    pub fn adopt(
        &mut self,
        win: WinId,
        id: TabId,
        url: String,
        title: String,
        ai: bool,
        at: Option<usize>,
        group: Option<GroupId>,
    ) {
        if self.get(id).is_none() {
            self.insert(win, id, url, title, ai, at, group);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &mut self,
        win: WinId,
        id: TabId,
        url: String,
        title: String,
        ai: bool,
        at: Option<usize>,
        group: Option<GroupId>,
    ) {
        let group = group.filter(|&g| self.group(g).is_some_and(|g| g.win == win));
        // Вкладка группы — в пространстве группы, остальные — в открытом пространстве.
        let space = match group.and_then(|g| self.group_space(g)) {
            Some(space) => space,
            None => self.ensure_space(win),
        };
        // В группу с вкладками — только среди них: у края, если место за ними.
        let at = match group.and_then(|g| self.group_span(g)) {
            Some((first, last)) => {
                let at = at
                    .or_else(|| {
                        self.active(win)
                            .and_then(|a| self.index_of(a))
                            .map(|i| i + 1)
                    })
                    .unwrap_or(usize::MAX);
                Some(at.clamp(first, last + 1))
            }
            None => at,
        };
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
            capture: false,
            keep_alive: false,
            no_sleep: false,
            opener: None,
            from_page: false,
            ai_query: None,
            loaded: false,
            waking: None,
            muted: false,
            sound: sound::Sound::default(),
            volume: volume::FULL,
            zoom: 1.0,
            private: self.is_private_window(win),
            pinned: false,
            group,
            space,
        };
        self.place(tab, at);
        self.settle(win);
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
        let at = self.past_split(win, at);
        let slots = self.slots(win);
        let index = match slots.get(at) {
            Some(&slot) => slot,
            None => slots.last().map_or(self.tabs.len(), |&last| last + 1),
        };
        self.tabs.insert(index, tab);
    }

    /// Место `at` в полосе окна `win`, которое не разрывает пару разделённого вида:
    /// между её вкладками — сразу за правой.
    fn past_split(&self, win: WinId, at: usize) -> usize {
        let strip: Vec<TabId> = self.in_window(win).map(|t| t.id).collect();
        let before = at.checked_sub(1).and_then(|i| strip.get(i));
        match (before, strip.get(at)) {
            (Some(&l), Some(&r)) if self.splits.iter().any(|s| s.left == l && s.right == r) => {
                at + 1
            }
            _ => at,
        }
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
        // Закреплённых в группах не бывает: закрепили — вкладка уходит из группы.
        if pinned {
            tab.group = None;
        }
        let win = tab.win;
        let at = self.pinned_count(win);
        self.place(tab, Some(at));
        self.settle(win);
    }

    /// Наводит порядок в полосе окна `win` (после любой перестановки и после того,
    /// как вкладкам поменяли флаги напрямую, — при восстановлении сессии):
    /// закреплённые — первыми, вкладки каждой группы — подряд, там, где стоит первая
    /// из них; группы без вкладок пропадают, активная не прячется в свёрнутой группе.
    /// Пространство вкладки — одно из пространств её окна, а группа — целиком в одном
    /// пространстве (в пространстве первой своей вкладки).
    pub fn settle(&mut self, win: WinId) {
        let homeless = |s: &Self, t: &Tab| !s.space(t.space).is_some_and(|x| x.win == win);
        if self.in_window(win).any(|t| homeless(self, t)) {
            let space = self.ensure_space(win);
            let lost: Vec<TabId> = self
                .in_window(win)
                .filter(|t| homeless(self, t))
                .map(|t| t.id)
                .collect();
            for t in self.tabs.iter_mut().filter(|t| lost.contains(&t.id)) {
                t.space = space;
            }
        }
        // Группа вкладки — только своего окна и своего пространства, и не у закреплённой.
        let groups: Vec<GroupId> = self
            .groups
            .iter()
            .filter(|g| g.win == win)
            .map(|g| g.id)
            .collect();
        let mut homes: Vec<(GroupId, SpaceId)> = Vec::new();
        for t in self.tabs.iter_mut().filter(|t| t.win == win) {
            if t.pinned || t.group.is_some_and(|g| !groups.contains(&g)) {
                t.group = None;
            }
            if let Some(g) = t.group {
                match homes.iter().find(|(x, _)| *x == g) {
                    Some(&(_, space)) if space != t.space => t.group = None,
                    Some(_) => {}
                    None => homes.push((g, t.space)),
                }
            }
        }
        // Пары разделённого вида: правая — в группе левой и сразу за ней.
        self.prune_splits();
        let pairs: Vec<(TabId, TabId)> = self
            .splits
            .iter()
            .filter(|s| self.win_of(s.left) == Some(win))
            .map(|s| (s.left, s.right))
            .collect();
        for &(left, right) in &pairs {
            let group = self.group_of(left);
            if let Some(t) = self.get_mut(right) {
                t.group = group;
            }
        }
        let push = |order: &mut Vec<TabId>, id: TabId| {
            if pairs.iter().any(|&(_, r)| r == id) {
                return;
            }
            order.push(id);
            if let Some(&(_, right)) = pairs.iter().find(|&&(l, _)| l == id) {
                order.push(right);
            }
        };
        let mut order: Vec<TabId> = Vec::new();
        for t in self.in_window(win).filter(|t| t.pinned) {
            push(&mut order, t.id);
        }
        let mut used: Vec<GroupId> = Vec::new();
        for t in self.in_window(win).filter(|t| !t.pinned) {
            match t.group {
                None => push(&mut order, t.id),
                Some(g) if !used.contains(&g) => {
                    used.push(g);
                    for x in self
                        .in_window(win)
                        .filter(|x| !x.pinned && x.group == Some(g))
                    {
                        push(&mut order, x.id);
                    }
                }
                Some(_) => {}
            }
        }
        if !order.iter().copied().eq(self.in_window(win).map(|t| t.id)) {
            self.reorder(win, &order);
        }
        self.groups.retain(|g| g.win != win || used.contains(&g.id));
        let shown = self.active(win).and_then(|a| self.group_of(a));
        if let Some(g) = shown.and_then(|g| self.group_mut(g)) {
            g.collapsed = false;
        }
    }

    /// Переставляет вкладки окна `win` в порядке `order` (места окна в общем списке
    /// те же). Вкладки, которых нет в `order`, — в конец, в прежнем порядке.
    fn reorder(&mut self, win: WinId, order: &[TabId]) {
        let rank: std::collections::HashMap<TabId, usize> =
            order.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let all = std::mem::take(&mut self.tabs);
        let mine_at: Vec<bool> = all.iter().map(|t| t.win == win).collect();
        let (mut mine, others): (Vec<Tab>, Vec<Tab>) = all.into_iter().partition(|t| t.win == win);
        mine.sort_by_key(|t| rank.get(&t.id).copied().unwrap_or(usize::MAX));
        let (mut mine, mut others) = (mine.into_iter(), others.into_iter());
        self.tabs = mine_at
            .into_iter()
            .filter_map(|m| if m { mine.next() } else { others.next() })
            .collect();
    }

    // ---------- группы ----------

    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn group_mut(&mut self, id: GroupId) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    /// Группа вкладки.
    pub fn group_of(&self, id: TabId) -> Option<GroupId> {
        self.get(id).and_then(|t| t.group)
    }

    /// Группы окна `win` в порядке полосы.
    pub fn groups_in(&self, win: WinId) -> Vec<&Group> {
        let mut seen: Vec<GroupId> = Vec::new();
        for g in self.in_window(win).filter_map(|t| t.group) {
            if !seen.contains(&g) {
                seen.push(g);
            }
        }
        seen.into_iter().filter_map(|g| self.group(g)).collect()
    }

    /// Вкладки группы в порядке полосы.
    pub fn group_tabs(&self, id: GroupId) -> Vec<TabId> {
        let Some(win) = self.group(id).map(|g| g.win) else {
            return Vec::new();
        };
        self.in_window(win)
            .filter(|t| t.group == Some(id))
            .map(|t| t.id)
            .collect()
    }

    /// Первое и последнее место вкладок группы в полосе её окна.
    fn group_span(&self, id: GroupId) -> Option<(usize, usize)> {
        let win = self.group(id)?.win;
        let mut at = self
            .in_window(win)
            .enumerate()
            .filter(|(_, t)| t.group == Some(id))
            .map(|(i, _)| i);
        let first = at.next()?;
        Some((first, at.last().unwrap_or(first)))
    }

    /// Пространство группы — пространство её первой вкладки; пустая группа — `None`.
    pub fn group_space(&self, id: GroupId) -> Option<SpaceId> {
        let win = self.group(id)?.win;
        self.in_window(win)
            .find(|t| t.group == Some(id))
            .map(|t| t.space)
    }

    /// Вкладка не видна в полосе: спрятана в свёрнутой группе или живёт в другом
    /// пространстве, а не в открытом.
    pub fn is_hidden(&self, tab: &Tab) -> bool {
        tab.group
            .and_then(|g| self.group(g))
            .is_some_and(|g| g.collapsed)
            || self.off_space(tab)
    }

    /// Вкладка в пространстве, которое сейчас не открыто (а пространства включены).
    pub fn off_space(&self, tab: &Tab) -> bool {
        !self.spaces_off && self.current_space(tab.win).is_some_and(|s| s != tab.space)
    }

    /// Новая пустая группа в окне `win`: без названия, цвета, которого в окне ещё нет.
    /// Пустой она остаётся до первой вкладки — `settle` выбросит её, если та не придёт.
    pub fn new_group(&mut self, win: WinId) -> GroupId {
        let used: Vec<&str> = self.groups_in(win).iter().map(|g| g.color).collect();
        let color = GROUP_COLORS
            .iter()
            .find(|c| !used.contains(c))
            .copied()
            .unwrap_or(GROUP_COLORS[used.len() % GROUP_COLORS.len()]);
        self.make_group(win, None, String::new(), color)
    }

    /// Группа с заданными названием и цветом (сессия, Ctrl+Shift+T). `id` — прежний
    /// номер, если он свободен: следующие вкладки закрытой группы найдут её по нему.
    pub fn make_group(
        &mut self,
        win: WinId,
        id: Option<GroupId>,
        name: String,
        color: &'static str,
    ) -> GroupId {
        let id = match id {
            Some(id) if self.group(id).is_none() && id != 0 => id,
            _ => {
                self.next_group += 1;
                self.next_group
            }
        };
        self.next_group = self.next_group.max(id);
        self.groups.push(Group {
            id,
            win,
            name: group_name(&name),
            color,
            collapsed: false,
        });
        id
    }

    /// Группа закрытой вкладки в окне `win`: та же, если она ещё там, иначе собранная
    /// заново с тем же названием и цветом.
    pub fn restore_group(&mut self, win: WinId, closed: &ClosedGroup) -> GroupId {
        match self.group(closed.id) {
            Some(g) if g.win == win => g.id,
            Some(_) => self.make_group(win, None, closed.name.clone(), closed.color),
            None => self.make_group(win, Some(closed.id), closed.name.clone(), closed.color),
        }
    }

    /// Ставит вкладку в группу `group` (в конец её вкладок, как в Chrome) или убирает
    /// из группы (`None`: вкладка встаёт сразу за группой). Закреплённая открепляется.
    pub fn set_group(&mut self, id: TabId, group: Option<GroupId>) {
        let Some(win) = self.win_of(id) else {
            return;
        };
        if group.is_some_and(|g| self.group(g).is_none_or(|g| g.win != win)) {
            return;
        }
        // Группа другого пространства вкладку не принимает: группа целиком в одном.
        let space = self.space_of(id);
        if group.is_some_and(|g| self.group_space(g).is_some_and(|s| Some(s) != space)) {
            return;
        }
        if group.is_some() && self.get(id).is_some_and(|t| t.pinned) {
            self.set_pinned(id, false);
        }
        let old = self.group_of(id);
        if old == group {
            return;
        }
        // Куда встать: в конец новой группы, а из прежней — сразу за ней.
        let edge = |s: &Self, g: GroupId| {
            s.in_window(win)
                .enumerate()
                .filter(|(_, t)| t.group == Some(g) && t.id != id)
                .map(|(i, _)| i)
                .last()
        };
        let after = match group {
            Some(g) => edge(self, g),
            None => old.and_then(|g| edge(self, g)),
        };
        if let Some(tab) = self.get_mut(id) {
            tab.group = group;
        }
        if let Some(last) = after {
            let from = self.index_of(id).unwrap_or(0);
            // Сама вкладка левее — без неё место сдвигается на одно.
            let to = if from <= last { last } else { last + 1 };
            self.move_tab_in_strip(id, to);
        }
        self.carry_partner(id);
        self.settle(win);
    }

    /// Перетаскивание: вкладка встаёт на место `to` в полосе своего окна и в группу
    /// `group` (её решает интерфейс по соседям; `None` — без группы).
    pub fn move_to_group(&mut self, id: TabId, to: usize, group: Option<GroupId>) {
        let Some(tab) = self.get(id) else {
            return;
        };
        let (win, space) = (tab.win, tab.space);
        let group = group.filter(|&g| {
            !tab.pinned
                && self.group(g).is_some_and(|g| g.win == win)
                && self.group_space(g).is_none_or(|s| s == space)
        });
        if let Some(tab) = self.get_mut(id) {
            tab.group = group;
        }
        self.move_tab_in_strip(id, to);
        // Вкладку пары тащат вместе со второй.
        self.carry_partner(id);
        self.settle(win);
    }

    /// Свернуть или развернуть группу. Активную вкладку из группы, которую сворачивают,
    /// уводит вызывающий (см. `App::collapse_group`): иначе группа не свернётся.
    pub fn set_collapsed(&mut self, id: GroupId, collapsed: bool) {
        let Some(win) = self.group(id).map(|g| g.win) else {
            return;
        };
        let active_inside = self.active(win).and_then(|a| self.group_of(a)) == Some(id);
        if let Some(g) = self.group_mut(id) {
            g.collapsed = collapsed && !active_inside;
        }
    }

    /// «Разгруппировать»: вкладки остаются на местах, группа пропадает.
    pub fn ungroup(&mut self, id: GroupId) {
        for t in self.tabs.iter_mut().filter(|t| t.group == Some(id)) {
            t.group = None;
        }
        self.groups.retain(|g| g.id != id);
    }

    /// Убирает вкладку и ставит на место `to` в полосе её окна — без проверок порядка:
    /// закреплённых первыми и групп подряд (их наводит `settle` после).
    fn move_tab_in_strip(&mut self, id: TabId, to: usize) {
        let Some(from) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let tab = self.tabs.remove(from);
        let slots = self.slots(tab.win);
        let index = match slots.get(to) {
            Some(&slot) => slot,
            None => slots.last().map_or(self.tabs.len(), |&last| last + 1),
        };
        self.tabs.insert(index, tab);
    }

    /// Удаляет вкладку (webview уничтожается вместе с ней). `remember` — запомнить
    /// для Ctrl+Shift+T (вкладку, открытую ради загрузки, возвращать незачем).
    pub fn remove(&mut self, id: TabId, remember: bool) -> Option<Tab> {
        let index = self.index_of(id)?;
        let at = self.tabs.iter().position(|t| t.id == id)?;
        let tab = self.tabs.remove(at);
        let group = tab.group.and_then(|g| self.group(g)).map(|g| ClosedGroup {
            id: g.id,
            name: g.name.clone(),
            color: g.color,
        });
        if remember && !tab.is_internal() {
            self.closed.push(ClosedTab {
                url: tab.url.clone(),
                title: tab.title.clone(),
                ai: tab.ai,
                no_sleep: tab.no_sleep,
                volume: tab.volume,
                pinned: tab.pinned,
                group,
                space: tab.space,
                index,
                win: tab.win,
                private: tab.private,
            });
            if self.closed.len() > MAX_CLOSED {
                self.closed.remove(0);
            }
        }
        self.active.retain(|&(_, a)| a != id);
        // Последняя вкладка группы уносит группу с собой.
        self.settle(tab.win);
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
            let win = tab.win;
            self.place(tab, Some(to));
            self.carry_partner(id);
            self.settle(win);
        }
    }

    /// Переносит вкладку в окно `win` на место `at` его полосы (`None` — в конец).
    /// Закреплённая остаётся закреплённой и встаёт среди закреплённых того окна;
    /// из своей группы вкладка уходит: группа живёт в одном окне. В новом окне
    /// вкладка — в его открытом пространстве.
    /// В прежнем окне она перестаёт быть активной: какую открыть там вместо неё,
    /// решает вызывающий.
    pub fn move_to_window(&mut self, id: TabId, win: WinId, at: Option<usize>) {
        let Some(from) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let mut tab = self.tabs.remove(from);
        let old = tab.win;
        if old != win {
            self.active.retain(|&(_, a)| a != id);
            tab.group = None;
            tab.space = self.ensure_space(win);
        }
        tab.win = win;
        self.place(tab, Some(at.unwrap_or(usize::MAX)));
        self.settle(old);
        self.settle(win);
    }

    /// Окно закрылось: его активная и его пространства больше не нужны.
    pub fn forget_window(&mut self, win: WinId) {
        self.active.retain(|(w, _)| *w != win);
        self.private_wins.retain(|&w| w != win);
        self.spaces.retain(|s| s.win != win);
        self.shown.retain(|(w, _)| *w != win);
    }

    /// Вкладки окна `win`, которые видно в полосе: без спрятанных в свёрнутых группах
    /// и без вкладок других пространств.
    pub fn visible(&self, win: WinId) -> impl Iterator<Item = &Tab> {
        self.in_window(win).filter(|t| !self.is_hidden(t))
    }

    /// Соседняя вкладка в полосе её окна по кругу: `step = 1` — следующая, `-1` — предыдущая.
    /// Вкладки свёрнутых групп Ctrl+Tab пропускает, как Chrome, вкладки других
    /// пространств — тоже.
    pub fn neighbor(&self, id: TabId, step: isize) -> Option<TabId> {
        let win = self.win_of(id)?;
        let strip: Vec<TabId> = self
            .in_window(win)
            .filter(|t| t.id == id || !self.is_hidden(t))
            .map(|t| t.id)
            .collect();
        let len = strip.len() as isize;
        if len == 0 {
            return None;
        }
        let i = strip.iter().position(|&t| t == id)? as isize;
        let j = (i + step).rem_euclid(len) as usize;
        strip.get(j).copied()
    }

    /// Ctrl+1..8 — по номеру в полосе окна `win`, Ctrl+9 — последняя. Считаются только
    /// видимые вкладки: спрятанные в свёрнутых группах номеров не занимают.
    pub fn nth(&self, win: WinId, n: u8) -> Option<TabId> {
        if n >= 9 {
            return self.visible(win).last().map(|t| t.id);
        }
        self.visible(win)
            .nth(usize::from(n.saturating_sub(1)))
            .map(|t| t.id)
    }

    /// Куда поставить вкладку, открытую со страницы `opener`: сразу за ней и за теми,
    /// что она уже открыла, — несколько ссылок в фоне встают по порядку, как в Chrome.
    /// Место — в полосе окна `opener`; от закреплённой — первой после закреплённых.
    pub fn child_index(&self, opener: TabId) -> Option<usize> {
        let win = self.win_of(opener)?;
        // Из половины разделённого вида — за всей парой.
        let mut last = self.index_of(opener)?;
        if let Some(at) = self.partner(opener).and_then(|p| self.index_of(p)) {
            last = last.max(at);
        }
        let start = (last + 1).max(self.pinned_count(win));
        let children = self
            .in_window(win)
            .skip(start)
            .take_while(|t| t.opener == Some(opener))
            .count();
        Some(start + children)
    }

    // ---------- разделённый вид ----------

    /// Пара разделённого вида, в которой вкладка.
    pub fn split_of(&self, id: TabId) -> Option<&split::Split> {
        self.splits.iter().find(|s| s.has(id))
    }

    /// Вторая вкладка пары.
    pub fn partner(&self, id: TabId) -> Option<TabId> {
        self.split_of(id).and_then(|s| s.other(id))
    }

    /// Пара на экране окна `win`: в ней его активная вкладка.
    pub fn shown_split(&self, win: WinId) -> Option<split::Split> {
        self.active(win).and_then(|a| self.split_of(a)).copied()
    }

    /// Вкладка на экране своего окна: активная или вторая половина её пары.
    pub fn is_shown(&self, id: TabId) -> bool {
        self.is_active(id) || self.partner(id).is_some_and(|p| self.is_active(p))
    }

    /// Ставит `right` рядом с `left`, справа от неё и в её группу: окно делится между
    /// ними. Прежние пары обеих вкладок распадаются. `false` — такой пары не бывает:
    /// вкладки разных окон, закреплённые, служебные или обе — новые вкладки (интерфейс
    /// рисует только одну).
    pub fn split(&mut self, left: TabId, right: TabId, ratio: f64) -> bool {
        let (Some(l), Some(r)) = (self.get(left), self.get(right)) else {
            return false;
        };
        if left == right
            || l.win != r.win
            || l.space != r.space
            || !l.splittable()
            || !r.splittable()
            || (l.is_newtab() && r.is_newtab())
        {
            return false;
        }
        let win = l.win;
        self.splits.retain(|s| !s.has(left) && !s.has(right));
        self.splits.push(split::Split {
            left,
            right,
            ratio: split::clamp_ratio(ratio),
        });
        self.carry_partner(left);
        self.settle(win);
        true
    }

    /// Разъединяет пару вкладки: обе остаются на своих местах. `false` — она не в паре.
    pub fn unsplit(&mut self, id: TabId) -> bool {
        let before = self.splits.len();
        self.splits.retain(|s| !s.has(id));
        self.splits.len() != before
    }

    /// Новая доля левой половины пары вкладки (разделитель потянули).
    pub fn set_split_ratio(&mut self, id: TabId, ratio: f64) -> bool {
        match self.splits.iter_mut().find(|s| s.has(id)) {
            Some(s) => {
                s.ratio = split::clamp_ratio(ratio);
                true
            }
            None => false,
        }
    }

    /// «Поменять местами»: левая становится правой (и в полосе тоже), ширины — зеркально.
    pub fn swap_split(&mut self, id: TabId) -> bool {
        let Some(s) = self.splits.iter_mut().find(|s| s.has(id)) else {
            return false;
        };
        std::mem::swap(&mut s.left, &mut s.right);
        s.ratio = split::clamp_ratio(1.0 - s.ratio);
        let left = s.left;
        self.carry_partner(left);
        if let Some(win) = self.win_of(left) {
            self.settle(win);
        }
        true
    }

    /// Вторая вкладка пары встаёт рядом с `id` — со своей стороны — и в её группу:
    /// пару переставляют и переносят в группу целиком.
    fn carry_partner(&mut self, id: TabId) {
        let Some(s) = self.split_of(id).copied() else {
            return;
        };
        let Some(partner) = s.other(id) else {
            return;
        };
        let (win, group) = match self.get(id) {
            Some(t) => (t.win, t.group),
            None => return,
        };
        if self.win_of(partner) != Some(win) {
            return;
        }
        let Some(from) = self.tabs.iter().position(|t| t.id == partner) else {
            return;
        };
        let mut tab = self.tabs.remove(from);
        tab.group = group;
        let Some(at) = self.index_of(id) else {
            self.tabs.insert(from, tab);
            return;
        };
        let at = if s.left == id { at + 1 } else { at };
        let slots = self.slots(win);
        let index = match slots.get(at) {
            Some(&slot) => slot,
            None => slots.last().map_or(self.tabs.len(), |&last| last + 1),
        };
        self.tabs.insert(index, tab);
    }

    /// Пары, которых больше не может быть: вкладку закрыли, увели в другое окно или
    /// пространство, закрепили.
    fn prune_splits(&mut self) {
        let keep: Vec<bool> = self
            .splits
            .iter()
            .map(|s| match (self.get(s.left), self.get(s.right)) {
                (Some(l), Some(r)) => {
                    s.left != s.right
                        && l.win == r.win
                        && l.space == r.space
                        && l.splittable()
                        && r.splittable()
                }
                _ => false,
            })
            .collect();
        let mut keep = keep.into_iter();
        self.splits.retain(|_| keep.next().unwrap_or(false));
    }

    /// Какую вкладку окна `win` активировать после закрытия вкладки с индексом `index`:
    /// ту, что встала на её место, или левее. Спрятанные в свёрнутых группах — только
    /// если других нет (тогда группа развернётся). Только из открытого пространства:
    /// в нём больше нет вкладок — `None`, и вызывающий открывает в нём новую.
    pub fn successor_for(&self, win: WinId, index: usize) -> Option<TabId> {
        let strip: Vec<(TabId, bool, bool)> = self
            .in_window(win)
            .map(|t| (t.id, !self.is_hidden(t), !self.off_space(t)))
            .collect();
        let near = |ok: fn(&(TabId, bool, bool)) -> bool| {
            strip
                .iter()
                .skip(index)
                .find(|x| ok(x))
                .or_else(|| strip.iter().take(index).rev().find(|x| ok(x)))
                .map(|&(id, ..)| id)
        };
        near(|x| x.1).or_else(|| near(|x| x.2))
    }

    // ---------- пространства ----------

    /// Пространства выключены в настройках: все вкладки окна видны вместе.
    pub fn set_spaces_enabled(&mut self, on: bool) {
        self.spaces_off = !on;
    }

    pub fn spaces_enabled(&self) -> bool {
        !self.spaces_off
    }

    pub fn space(&self, id: SpaceId) -> Option<&Space> {
        self.spaces.iter().find(|s| s.id == id)
    }

    pub fn space_mut(&mut self, id: SpaceId) -> Option<&mut Space> {
        self.spaces.iter_mut().find(|s| s.id == id)
    }

    /// Пространства окна `win` в порядке переключателя.
    pub fn spaces_in(&self, win: WinId) -> impl Iterator<Item = &Space> {
        self.spaces.iter().filter(move |s| s.win == win)
    }

    /// Открытое пространство окна.
    pub fn current_space(&self, win: WinId) -> Option<SpaceId> {
        self.shown.iter().find(|(w, _)| *w == win).map(|&(_, s)| s)
    }

    /// Пространство вкладки.
    pub fn space_of(&self, id: TabId) -> Option<SpaceId> {
        self.get(id).map(|t| t.space)
    }

    fn show_space(&mut self, win: WinId, space: SpaceId) {
        self.shown.retain(|(w, _)| *w != win);
        self.shown.push((win, space));
    }

    /// Открытое пространство окна; у окна без пространств появляется «Основное».
    fn ensure_space(&mut self, win: WinId) -> SpaceId {
        let current = self
            .current_space(win)
            .filter(|&s| self.space(s).is_some_and(|x| x.win == win));
        if let Some(space) = current {
            return space;
        }
        let first = self.spaces_in(win).next().map(|s| s.id);
        let space = match first {
            Some(s) => s,
            None => self.make_space(
                win,
                DEFAULT_SPACE_NAME.into(),
                String::new(),
                DEFAULT_SPACE_COLOR,
            ),
        };
        self.show_space(win, space);
        space
    }

    /// Новое пространство окна `win` (кнопка «+»): «Пространство N» цвета, которого
    /// у пространств окна ещё нет. Открывает его вызывающий.
    pub fn new_space(&mut self, win: WinId) -> SpaceId {
        self.ensure_space(win);
        let names: Vec<String> = self.spaces_in(win).map(|s| s.name.clone()).collect();
        let name = (2..)
            .map(|n| format!("Пространство {n}"))
            .find(|n| !names.contains(n))
            .unwrap_or_default();
        // Серый — последним: у пространства цвет должен быть заметен.
        let used: Vec<&str> = self.spaces_in(win).map(|s| s.color).collect();
        let color = GROUP_COLORS[1..]
            .iter()
            .chain(&GROUP_COLORS[..1])
            .find(|c| !used.contains(c))
            .copied()
            .unwrap_or(GROUP_COLORS[1 + used.len() % (GROUP_COLORS.len() - 1)]);
        self.make_space(win, name, String::new(), color)
    }

    /// Пространство с заданными названием, значком и цветом — в конец переключателя окна.
    pub fn make_space(
        &mut self,
        win: WinId,
        name: String,
        icon: String,
        color: &'static str,
    ) -> SpaceId {
        self.next_space += 1;
        let id = self.next_space;
        self.spaces.push(Space {
            id,
            win,
            name: group_name(&name),
            icon: space_icon(&icon).unwrap_or_default(),
            color,
            last: None,
        });
        id
    }

    /// Открыть пространство `space` окна `win`. Возвращает вкладку, которую в нём
    /// открыть: ту, что была открыта в нём последней, иначе первую видимую. Пустое
    /// пространство — `None`: новую вкладку в нём открывает вызывающий.
    pub fn switch_space(&mut self, win: WinId, space: SpaceId) -> Option<TabId> {
        if !self.space(space).is_some_and(|s| s.win == win) {
            return None;
        }
        self.show_space(win, space);
        let last = self.space(space).and_then(|s| s.last).filter(|&t| {
            self.get(t)
                .is_some_and(|t| t.win == win && t.space == space)
        });
        last.or_else(|| self.visible(win).find(|t| t.space == space).map(|t| t.id))
            .or_else(|| self.in_window(win).find(|t| t.space == space).map(|t| t.id))
    }

    /// Соседнее пространство окна по кругу (Ctrl+Alt+→ и ←). Одно — `None`.
    pub fn space_beside(&self, win: WinId, step: isize) -> Option<SpaceId> {
        let list: Vec<SpaceId> = self.spaces_in(win).map(|s| s.id).collect();
        let len = list.len() as isize;
        if len < 2 {
            return None;
        }
        let at = self
            .current_space(win)
            .and_then(|c| list.iter().position(|&s| s == c))
            .unwrap_or(0) as isize;
        list.get((at + step).rem_euclid(len) as usize).copied()
    }

    /// Вкладка — в пространство `space` своего окна, на своём месте в полосе: открыта
    /// со страницы вкладки того пространства, возвращена по Ctrl+Shift+T, из сессии.
    /// Вкладку группы, в которой есть вкладки другого пространства, не трогает.
    pub fn join_space(&mut self, id: TabId, space: SpaceId) {
        let Some(tab) = self.get(id) else {
            return;
        };
        let (win, group) = (tab.win, tab.group);
        let split = group.is_some_and(|g| {
            self.in_window(win)
                .any(|t| t.group == Some(g) && t.id != id && t.space != space)
        });
        if split || !self.space(space).is_some_and(|s| s.win == win) {
            return;
        }
        if let Some(tab) = self.get_mut(id) {
            tab.space = space;
        }
        self.settle(win);
    }

    /// «Переместить в пространство»: вкладка уходит из своей группы и встаёт в конец
    /// полосы (закреплённая — в конец закреплённых), то есть последней в том
    /// пространстве. Пара разделённого вида переезжает целиком: она — одна плашка.
    /// Была на экране — какую открыть вместо неё, решает вызывающий.
    pub fn move_to_space(&mut self, id: TabId, space: SpaceId) {
        let Some(at) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let win = self.tabs[at].win;
        if self.tabs[at].space == space || !self.space(space).is_some_and(|s| s.win == win) {
            return;
        }
        let partner = self.partner(id);
        let mut tab = self.tabs.remove(at);
        tab.space = space;
        tab.group = None;
        self.place(tab, Some(usize::MAX));
        if let Some(t) = partner.and_then(|p| self.get_mut(p)) {
            t.space = space;
            t.group = None;
        }
        self.carry_partner(id);
        self.settle(win);
    }

    /// Удалить пространство: его вкладки вместе с группами переходят в соседнее (левее,
    /// а у первого — правее), ничего не закрывается. Было открыто — открывается
    /// соседнее, открытая вкладка остаётся. Последнее пространство окна не удаляется
    /// (`None`), иначе — пространство, куда ушли вкладки.
    pub fn remove_space(&mut self, space: SpaceId) -> Option<SpaceId> {
        let win = self.space(space)?.win;
        let list: Vec<SpaceId> = self.spaces_in(win).map(|s| s.id).collect();
        let at = list.iter().position(|&s| s == space)?;
        let target = if at > 0 { list[at - 1] } else { *list.get(1)? };
        for t in self.tabs.iter_mut().filter(|t| t.space == space) {
            t.space = target;
        }
        self.spaces.retain(|s| s.id != space);
        if self.current_space(win) == Some(space) {
            self.show_space(win, target);
        }
        self.settle(win);
        Some(target)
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

    fn new_tab(s: &mut TabStore, win: WinId, at: Option<usize>) -> TabId {
        s.add(win, "https://n.example/".into(), String::new(), false, at)
    }

    #[test]
    fn group_tabs_stay_together() {
        let mut s = store(5);
        let ids = strip(&s, W);
        let g = s.new_group(W);
        s.set_group(ids[1], Some(g));
        // Вторая вкладка группы встаёт в её конец.
        s.set_group(ids[3], Some(g));
        assert_eq!(strip(&s, W), vec![ids[0], ids[1], ids[3], ids[2], ids[4]]);
        assert_eq!(s.group_tabs(g), vec![ids[1], ids[3]]);
        assert_eq!(s.groups_in(W).iter().map(|g| g.id).collect::<Vec<_>>(), [g]);
        // Обычная новая вкладка после активной из середины группы — за группой.
        s.set_active(ids[1]);
        let plain = new_tab(&mut s, W, None);
        assert_eq!(s.index_of(plain), Some(3));
        assert_eq!(s.group_of(plain), None);
        // Вкладка, открытая в группу, встаёт прямо на своё место в ней.
        let inside = s.add_in_group(
            W,
            "https://i/".into(),
            String::new(),
            false,
            Some(2),
            Some(g),
        );
        assert_eq!(s.group_tabs(g), vec![ids[1], inside, ids[3]]);
        // В группу, но место далеко за ней — у её края.
        let far = s.add_in_group(
            W,
            "https://f/".into(),
            String::new(),
            false,
            Some(usize::MAX),
            Some(g),
        );
        assert_eq!(s.group_tabs(g), vec![ids[1], inside, ids[3], far]);
        // Убрали из середины группы — встаёт сразу за ней.
        s.set_group(inside, None);
        assert_eq!(s.group_tabs(g), vec![ids[1], ids[3], far]);
        assert_eq!(s.index_of(inside), Some(4));
        // Закрепили вкладку группы — она уходит из группы.
        s.set_pinned(ids[3], true);
        assert_eq!(s.group_of(ids[3]), None);
        assert_eq!(s.index_of(ids[3]), Some(0));
        // Последняя вкладка уходит — группа пропадает.
        s.set_group(ids[1], None);
        assert!(s.remove(far, false).is_some());
        assert!(s.group(g).is_none());
        assert!(s.groups_in(W).is_empty());
    }

    #[test]
    fn drag_in_and_out_of_group() {
        let mut s = store(4);
        let ids = strip(&s, W);
        let g = s.new_group(W);
        s.set_group(ids[1], Some(g));
        s.set_group(ids[2], Some(g));
        // Последнюю вкладку — в начало группы.
        s.move_to_group(ids[3], 1, Some(g));
        assert_eq!(s.group_tabs(g), vec![ids[3], ids[1], ids[2]]);
        // Вкладку группы — в конец полосы без группы.
        s.move_to_group(ids[1], 3, None);
        assert_eq!(strip(&s, W), vec![ids[0], ids[3], ids[2], ids[1]]);
        assert_eq!(s.group_tabs(g), vec![ids[3], ids[2]]);
        // Без группы в середину группы — интерфейс так не делает, но порядок держится.
        s.move_to_group(ids[0], 1, None);
        assert_eq!(strip(&s, W), vec![ids[3], ids[2], ids[0], ids[1]]);
        // Закреплённую в группу не поставить.
        s.set_pinned(ids[1], true);
        s.move_to_group(ids[1], 0, Some(g));
        assert_eq!(s.group_of(ids[1]), None);
        assert!(s.get(ids[1]).is_some_and(|t| t.pinned));
    }

    #[test]
    fn collapsed_group_hides_its_tabs_from_keys() {
        let mut s = store(5);
        let ids = strip(&s, W);
        let g = s.new_group(W);
        s.set_group(ids[1], Some(g));
        s.set_group(ids[2], Some(g));
        // Активная в группе — группа не сворачивается.
        s.set_active(ids[1]);
        s.set_collapsed(g, true);
        assert!(s.group(g).is_some_and(|g| !g.collapsed));
        s.set_active(ids[0]);
        s.set_collapsed(g, true);
        assert!(s.group(g).is_some_and(|g| g.collapsed));
        // Ctrl+Tab и Ctrl+1…9 — только по видимым вкладкам.
        assert_eq!(s.neighbor(ids[0], 1), Some(ids[3]));
        assert_eq!(s.neighbor(ids[3], -1), Some(ids[0]));
        assert_eq!(s.nth(W, 2), Some(ids[3]));
        assert_eq!(s.nth(W, 9), Some(ids[4]));
        assert_eq!(s.visible(W).count(), 3);
        // После закрытия активной — видимая соседка, а не спрятанная.
        assert!(s.remove(ids[0], false).is_some());
        assert_eq!(s.successor_for(W, 0), Some(ids[3]));
        // Перешли на спрятанную (диспетчер задач) — группа разворачивается.
        s.set_active(ids[2]);
        assert!(s.group(g).is_some_and(|g| !g.collapsed));
    }

    #[test]
    fn group_stays_in_its_window() {
        let mut s = store(3);
        let ids = strip(&s, W);
        let g = s.new_group(W);
        s.set_group(ids[0], Some(g));
        s.set_group(ids[1], Some(g));
        let other = s.add(2, "https://o.example/".into(), String::new(), false, None);
        let h = s.new_group(2);
        // Чужая группа другого окна не принимается.
        s.set_group(ids[2], Some(h));
        assert_eq!(s.group_of(ids[2]), None);
        s.set_group(other, Some(h));
        // Новая группа окна — другого цвета, чем те, что в нём уже есть.
        let g2 = s.new_group(W);
        assert_ne!(s.group(g).map(|g| g.color), s.group(g2).map(|g| g.color));
        // В другое окно вкладка уезжает без группы.
        s.move_to_window(ids[1], 2, None);
        assert_eq!(s.group_of(ids[1]), None);
        assert_eq!(s.group_tabs(g), vec![ids[0]]);
        s.move_to_window(ids[0], 2, None);
        assert!(s.group(g).is_none());
        assert_eq!(s.group_tabs(h), vec![other]);
    }

    #[test]
    fn closed_tab_returns_to_its_group() {
        let mut s = store(3);
        let ids = strip(&s, W);
        let g = s.new_group(W);
        s.set_group(ids[1], Some(g));
        if let Some(group) = s.group_mut(g) {
            group.name = "Смотрелки".into();
            group.color = "pink";
        }
        assert!(s.remove(ids[1], true).is_some());
        assert!(s.group(g).is_none());
        let closed = s.pop_closed(false).and_then(|c| c.group);
        let Some(closed) = closed else {
            panic!("закрытая вкладка не запомнила группу");
        };
        assert_eq!(closed.name, "Смотрелки");
        // Группы уже нет — собирается заново с тем же номером, названием и цветом,
        // и следующая вкладка той же группы найдёт её.
        let back = s.restore_group(W, &closed);
        assert_eq!(back, g);
        assert!(
            s.group(g)
                .is_some_and(|x| x.name == "Смотрелки" && x.color == "pink")
        );
        assert_eq!(s.restore_group(W, &closed), g);
        // Новая группа не займёт её номер.
        assert_ne!(s.new_group(W), g);
    }

    #[test]
    fn group_names_are_tidy() {
        assert_eq!(group_name("  Смотрелки\n"), "Смотрелки");
        assert_eq!(group_name(&"я".repeat(100)).chars().count(), MAX_GROUP_NAME);
        assert_eq!(group_color("pink"), Some("pink"));
        assert_eq!(group_color("#ff0000"), None);
    }

    #[test]
    fn private_window_has_its_own_pins_and_groups() {
        let mut s = store(2);
        s.mark_private(2);
        let a = new_tab(&mut s, 2, None);
        let b = new_tab(&mut s, 2, None);
        let c = new_tab(&mut s, 2, None);
        s.set_pinned(c, true);
        let g = s.new_group(2);
        s.set_group(a, Some(g));
        s.set_group(b, Some(g));
        assert_eq!(strip(&s, 2), vec![c, a, b]);
        assert!(s.groups_in(W).is_empty());
        assert_eq!(s.groups_in(2).len(), 1);
        // Закрытые в инкогнито — со своей группой и закреплением, но только для
        // окна инкогнито.
        assert!(s.remove(c, true).is_some());
        assert!(s.remove(b, true).is_some());
        assert!(s.pop_closed(false).is_none());
        let back = s.pop_closed(true);
        assert!(
            back.as_ref()
                .is_some_and(|t| t.group.as_ref().is_some_and(|x| x.id == g))
        );
        let pinned = s.pop_closed(true);
        assert!(pinned.is_some_and(|t| t.pinned && t.private && t.group.is_none()));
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
    fn spaces_show_only_their_tabs() {
        let mut s = store(3);
        let ids = strip(&s, W);
        // Окно получило «Основное» само, все вкладки в нём.
        let main = s.current_space(W).unwrap_or_default();
        assert!(s.space(main).is_some_and(|x| x.is_default()));
        assert_eq!(s.spaces_in(W).count(), 1);
        assert!(ids.iter().all(|&t| s.space_of(t) == Some(main)));
        // Новое пространство пусто: переключение не находит вкладки.
        let work = s.new_space(W);
        assert!(s.space(work).is_some_and(|x| x.name == "Пространство 2"));
        assert_ne!(
            s.space(work).map(|x| x.color),
            s.space(main).map(|x| x.color)
        );
        assert_eq!(s.space(work).map(|x| x.color), Some("red"));
        assert_eq!(s.switch_space(W, work), None);
        assert_eq!(s.current_space(W), Some(work));
        // Новые вкладки — в открытом пространстве; видны только они.
        let a = new_tab(&mut s, W, Some(usize::MAX));
        s.set_active(a);
        let b = new_tab(&mut s, W, None);
        assert_eq!(s.space_of(b), Some(work));
        assert_eq!(s.visible(W).map(|t| t.id).collect::<Vec<_>>(), vec![a, b]);
        // Ctrl+Tab и Ctrl+1…9 — только по вкладкам открытого пространства.
        assert_eq!(s.neighbor(b, 1), Some(a));
        assert_eq!(s.nth(W, 1), Some(a));
        assert_eq!(s.nth(W, 9), Some(b));
        // Назад в «Основное» — на вкладку, что была там открыта последней.
        assert_eq!(s.switch_space(W, main), Some(ids[2]));
        s.set_active(ids[2]);
        assert_eq!(s.nth(W, 9), Some(ids[2]));
        assert!(s.get(a).is_some_and(|t| s.is_hidden(t)));
        // Перешли на вкладку другого пространства (диспетчер задач) — оно открылось.
        s.set_active(b);
        assert_eq!(s.current_space(W), Some(work));
        assert_eq!(s.switch_space(W, main), Some(ids[2]));
        assert_eq!(s.switch_space(W, work), Some(b));
        // По кругу.
        assert_eq!(s.space_beside(W, 1), Some(main));
        assert_eq!(s.space_beside(W, -1), Some(main));
        // Выключили пространства — видно всё.
        s.set_spaces_enabled(false);
        assert_eq!(s.visible(W).count(), 5);
        s.set_spaces_enabled(true);
        assert_eq!(s.visible(W).count(), 2);
    }

    #[test]
    fn closing_last_tab_of_space_stays_in_it() {
        let mut s = store(2);
        let ids = strip(&s, W);
        let work = s.new_space(W);
        s.switch_space(W, work);
        let a = new_tab(&mut s, W, Some(usize::MAX));
        s.set_active(a);
        let index = s.index_of(a).unwrap_or_default();
        assert!(s.remove(a, true).is_some());
        // Вкладок «Основного» вместо закрытой не открываем: пространство пусто.
        assert_eq!(s.successor_for(W, index), None);
        assert_eq!(s.current_space(W), Some(work));
        // Ctrl+Shift+T помнит пространство.
        assert_eq!(s.pop_closed(false).map(|c| c.space), Some(work));
        assert_eq!(s.count(W), 2);
        assert!(
            ids.iter()
                .all(|&t| s.get(t).is_some_and(|t| s.is_hidden(t)))
        );
    }

    #[test]
    fn tab_moves_between_spaces() {
        let mut s = store(4);
        let ids = strip(&s, W);
        let main = s.current_space(W).unwrap_or_default();
        let g = s.new_group(W);
        s.set_group(ids[1], Some(g));
        s.set_group(ids[2], Some(g));
        s.set_pinned(ids[3], true);
        let work = s.new_space(W);
        // Вкладка группы уходит из группы, закреплённая остаётся закреплённой.
        s.move_to_space(ids[1], work);
        assert_eq!(s.space_of(ids[1]), Some(work));
        assert_eq!(s.group_of(ids[1]), None);
        assert_eq!(s.group_tabs(g), vec![ids[2]]);
        s.move_to_space(ids[3], work);
        assert!(s.get(ids[3]).is_some_and(|t| t.pinned));
        assert_eq!(strip(&s, W)[..1], [ids[3]]);
        // В группу другого пространства вкладку не поставить — ни меню, ни перетаскиванием.
        s.set_group(ids[1], Some(g));
        assert_eq!(s.group_of(ids[1]), None);
        s.move_to_group(ids[1], 1, Some(g));
        assert_eq!(s.group_of(ids[1]), None);
        // Новая вкладка в группе — в пространстве группы, даже если открыто другое.
        s.switch_space(W, work);
        let inside = s.add_in_group(W, "https://i/".into(), String::new(), false, None, Some(g));
        assert_eq!(s.space_of(inside), Some(main));
        // Открыта со страницы вкладки другого пространства — там же.
        let child = new_tab(&mut s, W, None);
        s.join_space(child, main);
        assert_eq!(s.space_of(child), Some(main));
        // Другое окно: вкладка — в его открытом пространстве.
        let other = new_tab(&mut s, 2, None);
        let there = s.current_space(2).unwrap_or_default();
        assert_ne!(there, work);
        s.move_to_window(ids[1], 2, None);
        assert_eq!(s.space_of(ids[1]), Some(there));
        assert_eq!(s.space_of(other), Some(there));
        // Чужое пространство вкладку не принимает.
        s.move_to_space(ids[0], there);
        s.join_space(ids[0], there);
        assert_eq!(s.space_of(ids[0]), Some(main));
    }

    #[test]
    fn split_pair_lives_in_one_space() {
        let mut s = store(4);
        let ids = strip(&s, W);
        assert!(s.split(ids[1], ids[2], 0.5));
        let work = s.new_space(W);
        // В пару — только вкладки одного пространства.
        let there = s.add(W, "https://w.example/".into(), String::new(), false, None);
        s.join_space(there, work);
        assert!(!s.split(ids[0], there, 0.5));
        // Пару переносят целиком: обе — в новом пространстве, рядом и по-прежнему в паре.
        s.move_to_space(ids[2], work);
        assert_eq!(s.space_of(ids[1]), Some(work));
        assert_eq!(s.space_of(ids[2]), Some(work));
        assert_eq!(s.partner(ids[1]), Some(ids[2]));
        let at = s.index_of(ids[1]).unwrap_or_default();
        assert_eq!(s.index_of(ids[2]), Some(at + 1));
        // Вкладку пары увели в другое пространство в обход — пары больше нет.
        let main = s.current_space(W).unwrap_or_default();
        if let Some(t) = s.get_mut(ids[1]) {
            t.space = main;
        }
        s.settle(W);
        assert!(s.split_of(ids[2]).is_none());
    }

    #[test]
    fn removed_space_hands_tabs_to_neighbour() {
        let mut s = store(2);
        let ids = strip(&s, W);
        let main = s.current_space(W).unwrap_or_default();
        // Последнее пространство не удалить.
        assert_eq!(s.remove_space(main), None);
        let work = s.new_space(W);
        s.switch_space(W, work);
        let a = new_tab(&mut s, W, None);
        let g = s.new_group(W);
        s.set_group(a, Some(g));
        let b = new_tab(&mut s, W, None);
        s.set_group(b, Some(g));
        s.set_active(b);
        // Удалили открытое: вкладки с группой — в «Основное», открытая остаётся.
        assert_eq!(s.remove_space(work), Some(main));
        assert!(s.space(work).is_none());
        assert_eq!(s.current_space(W), Some(main));
        assert_eq!(s.active(W), Some(b));
        assert_eq!(s.group_tabs(g), vec![a, b]);
        assert_eq!(s.visible(W).count(), 4);
        // Удалили первое — вкладки уходят вправо.
        let third = s.new_space(W);
        assert_eq!(s.remove_space(main), Some(third));
        assert!(ids.iter().all(|&t| s.space_of(t) == Some(third)));
        // Окно закрылось — его пространств больше нет.
        s.forget_window(W);
        assert_eq!(s.spaces_in(W).count(), 0);
    }

    #[test]
    fn space_icons_are_short() {
        assert_eq!(space_icon(" 💼 "), Some("💼".into()));
        assert_eq!(space_icon("👨‍💻"), Some("👨‍💻".into()));
        assert_eq!(space_icon(""), Some(String::new()));
        assert_eq!(space_icon("a b"), None);
        assert_eq!(space_icon("\n"), Some(String::new()));
        assert_eq!(space_icon(&"я".repeat(9)), None);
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

    #[test]
    fn split_pair_stays_side_by_side() {
        let mut s = store(5);
        let ids = strip(&s, W);
        s.set_active(ids[0]);
        // Пара из первой и четвёртой: четвёртая встаёт сразу за первой.
        assert!(s.split(ids[0], ids[3], 0.5));
        assert_eq!(strip(&s, W), vec![ids[0], ids[3], ids[1], ids[2], ids[4]]);
        assert_eq!(s.partner(ids[0]), Some(ids[3]));
        assert_eq!(s.partner(ids[3]), Some(ids[0]));
        assert_eq!(
            s.shown_split(W).map(|p| (p.left, p.right)),
            Some((ids[0], ids[3]))
        );
        assert!(s.is_shown(ids[0]) && s.is_shown(ids[3]) && !s.is_shown(ids[1]));
        // Новая вкладка после активной левой — за парой, а не между ними.
        let n = new_tab(&mut s, W, None);
        assert_eq!(s.index_of(n), Some(2));
        // Ссылки из левой половины — тоже за парой и по порядку.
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
        assert_eq!(&strip(&s, W)[..5], &[ids[0], ids[3], a, b, n]);
        // Место прямо между ними (Ctrl+Shift+T, перестановка) — за правой.
        s.move_to(ids[4], 1);
        assert_eq!(&strip(&s, W)[..3], &[ids[0], ids[3], ids[4]]);
        assert!(s.split_of(ids[0]).is_some());
        // Активной стала другая вкладка — пары на экране нет, но она есть.
        s.set_active(ids[1]);
        assert!(s.shown_split(W).is_none());
        assert!(!s.is_shown(ids[3]));
        assert!(s.split_of(ids[3]).is_some());
    }

    #[test]
    fn split_pair_moves_and_groups_as_one() {
        let mut s = store(5);
        let ids = strip(&s, W);
        assert!(s.split(ids[1], ids[2], 0.5));
        // Правую утащили в конец — левая едет вместе с ней.
        s.move_to_group(ids[2], 4, None);
        assert_eq!(strip(&s, W), vec![ids[0], ids[3], ids[4], ids[1], ids[2]]);
        // В группу и из группы — обе.
        let g = s.new_group(W);
        s.set_group(ids[1], Some(g));
        assert_eq!(s.group_tabs(g), vec![ids[1], ids[2]]);
        s.set_group(ids[2], None);
        assert!(s.group(g).is_none());
        assert_eq!(s.group_of(ids[1]), None);
        assert!(s.split_of(ids[1]).is_some());
        // Закрепили, увели в другое окно или закрыли — пары больше нет.
        s.set_pinned(ids[1], true);
        assert!(s.split_of(ids[2]).is_none());
        assert!(s.split(ids[3], ids[4], 0.5));
        s.move_to_window(ids[4], 2, None);
        assert!(s.split_of(ids[3]).is_none());
        assert!(s.split(ids[0], ids[3], 0.5));
        assert!(s.remove(ids[3], false).is_some());
        assert!(s.split_of(ids[0]).is_none());
    }

    #[test]
    fn split_takes_only_pages_and_one_new_tab() {
        let mut s = store(2);
        let ids = strip(&s, W);
        let settings = s.add(W, SETTINGS.into(), SETTINGS_TITLE.into(), false, None);
        assert!(!s.split(ids[0], settings, 0.5));
        let blank = s.add(W, omnibox::NEWTAB.into(), String::new(), false, None);
        let blank2 = s.add(W, omnibox::NEWTAB.into(), String::new(), false, None);
        // Две новые вкладки рядом интерфейс не нарисует.
        assert!(!s.split(blank, blank2, 0.5));
        assert!(!s.split(ids[0], ids[0], 0.5));
        let other = s.add(2, "https://o.example/".into(), String::new(), false, None);
        assert!(!s.split(ids[1], other, 0.5));
        assert!(s.split(ids[0], blank, 0.5));
        // Новая пара вкладки разрывает её прежнюю.
        assert!(s.split(blank2, ids[0], 0.3));
        assert!(s.split_of(blank).is_none());
        // Поменять местами: и в полосе, и ширины.
        assert!(s.swap_split(blank2));
        let pair = s.split_of(ids[0]).copied();
        assert_eq!(pair.map(|p| (p.left, p.right)), Some((ids[0], blank2)));
        assert!(pair.is_some_and(|p| (p.ratio - 0.7).abs() < 1e-9));
        let at = |id| s.index_of(id).unwrap_or_default();
        assert_eq!(at(ids[0]) + 1, at(blank2));
        assert!(s.set_split_ratio(blank2, 2.0));
        assert!(s.split_of(ids[0]).is_some_and(|p| p.ratio < 1.0));
        assert!(s.unsplit(blank2));
        assert!(!s.unsplit(blank2));
        assert!(!s.set_split_ratio(blank2, 0.5));
        // Закреплённую в пару не поставить.
        s.set_pinned(ids[1], true);
        assert!(!s.split(ids[1], blank, 0.5));
    }
}
