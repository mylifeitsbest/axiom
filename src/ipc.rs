//! Протокол между интерфейсом (JS) и Rust.
//!
//! Все входящие сообщения проходят через [`parse`]: ограничение размера,
//! строгая схема serde и проверка значений. Сайты в вкладках IPC не имеют.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::storage::passwords::Secret;

/// Максимальный размер одного сообщения от интерфейса.
const MAX_MESSAGE: usize = 256 * 1024;
/// Максимальная длина ввода адресной строки.
pub const MAX_INPUT: usize = 8 * 1024;
/// Максимальный размер настроек внешнего вида (включая свой CSS).
const MAX_APPEARANCE: usize = 96 * 1024;
/// Больше записей истории за один запрос интерфейс не получит.
pub const MAX_HISTORY_PAGE: usize = 1000;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("сообщение слишком большое: {0} байт")]
    TooLarge(usize),
    #[error("неверный формат: {0}")]
    Format(#[from] serde_json::Error),
    #[error("неверное значение: {0}")]
    Invalid(&'static str),
}

impl IpcError {
    /// Что сказать человеку, если отказ — следствие его ввода, а не ошибка интерфейса.
    /// Иначе, например, слишком большой свой CSS молча отменял бы сохранение всех настроек.
    pub fn user_text(&self) -> Option<&'static str> {
        match self {
            Self::TooLarge(_) | Self::Invalid("appearance") => {
                Some("Свой CSS слишком большой — настройки не сохранены")
            }
            Self::Invalid("input" | "query" | "report") => Some("Слишком длинный текст"),
            Self::Invalid("report_empty") => Some("Опишите, что не работает"),
            Self::Invalid("beta_contact") => Some("Напишите, как с вами связаться"),
            Self::Invalid("proxy") => Some("Слишком длинный адрес прокси"),
            _ => None,
        }
    }
}

/// Прямоугольник в логических пикселях (CSS px интерфейса).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn validate(&self) -> Result<(), IpcError> {
        let ok = [self.x, self.y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite() && (-1.0..=100_000.0).contains(v))
            && self.w >= 0.0
            && self.h >= 0.0;
        if ok {
            Ok(())
        } else {
            Err(IpcError::Invalid("rect"))
        }
    }
}

/// Окон поверх страницы одновременно — единицы; больше — не интерфейс.
const MAX_POPUP_HOLES: usize = 8;

/// Окно интерфейса поверх страницы: место (CSS px) и радиус углов.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PopupHole {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub radius: f64,
}

impl PopupHole {
    fn rect(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }
}

/// Чёлка островка в окне (логические px): середина, верх острова с видео и его ширина,
/// верх самой чёлки (у карточки в боковой панели — не край окна), ширина чёлки, пока
/// видео нет (`from`, 0 — как у острова: из неё остров раздаётся вширь), и скорость
/// анимаций интерфейса (`speed`, 0 — без анимаций): остров выезжает в такт чёлке.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct IslandDock {
    pub cx: f64,
    pub top: f64,
    pub width: f64,
    #[serde(default)]
    pub notch_top: f64,
    #[serde(default)]
    pub from: f64,
    #[serde(default = "one")]
    pub speed: f64,
}

fn one() -> f64 {
    1.0
}

impl IslandDock {
    fn validate(&self) -> Result<(), IpcError> {
        let ok = [self.cx, self.top, self.width, self.notch_top, self.from]
            .iter()
            .all(|v| v.is_finite() && (0.0..=100_000.0).contains(v))
            && (120.0..=2000.0).contains(&self.width)
            && self.from <= 2000.0
            && self.speed.is_finite()
            && (0.0..=3.0).contains(&self.speed)
            && self.notch_top <= self.top;
        if ok {
            Ok(())
        } else {
            Err(IpcError::Invalid("dock"))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowAction {
    Minimize,
    Maximize,
    Close,
    Drag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    N,
    S,
    E,
    W,
    Ne,
    Nw,
    Se,
    Sw,
}

/// Настройки, которые интерфейс присылает на сохранение.
#[derive(Debug, Clone, Deserialize)]
pub struct SettingsIn {
    pub appearance: Map<String, Value>,
    /// Неизвестная система — DuckDuckGo; свой адрес проверяют настройки.
    #[serde(default, deserialize_with = "crate::tabs::omnibox::lenient_engine")]
    pub search_engine: crate::tabs::omnibox::Engine,
    #[serde(default)]
    pub search_custom: String,
    pub double_search: bool,
    pub sleep_minutes: u32,
    pub live_tabs: u32,
    /// Сайты «не усыплять»; чистят настройки. Нет поля или не список — не менять.
    #[serde(default, deserialize_with = "crate::tabs::identity::lenient")]
    pub no_sleep_sites: Option<Vec<String>>,
    #[serde(default)]
    pub onboarded: bool,
    #[serde(default)]
    pub force_dark: bool,
    #[serde(default = "yes")]
    pub check_updates: bool,
    /// Убирать метки слежки из адресов. Нет поля — не менять.
    #[serde(default)]
    pub strip_tracking: Option<bool>,
    /// Отправлять отчёты об ошибках. Нет поля — не менять.
    #[serde(default)]
    pub crash_reports: Option<bool>,
    /// Статистика использования. Нет поля — не менять.
    #[serde(default)]
    pub usage_stats: Option<bool>,
    /// Блокировка рекламы и обновление её списков. Нет поля — не менять.
    #[serde(default)]
    pub adblock: Option<bool>,
    #[serde(default)]
    pub adblock_updates: Option<bool>,
    /// Подсказки поисковой системы. Нет поля — не менять.
    #[serde(default)]
    pub search_suggest: Option<bool>,
    /// Помощник спрашивает ИИ. Нет поля — не менять.
    #[serde(default)]
    pub helper_ai: Option<bool>,
    /// Новый разговор в панели ИИ при каждом открытии. Нет поля или null — не менять.
    #[serde(default)]
    pub ai_new_chat: Option<bool>,
    /// Шапка Google в панели ИИ. Нет поля или null — не менять.
    #[serde(default)]
    pub ai_google_header: Option<bool>,
    /// Частые сайты на новой вкладке. Нет поля или null — не менять.
    #[serde(default)]
    pub newtab_frequent: Option<bool>,
    /// Одна пустая вкладка: новая закрывает прежние пустые. Нет поля или null — не менять.
    #[serde(default)]
    pub newtab_single: Option<bool>,
    /// Свой адрес главной страницы. Пустая строка возвращает встроенную.
    #[serde(default)]
    pub home_page: Option<String>,
    /// Открывать вкладки прошлого запуска. Нет поля или null — не менять.
    #[serde(default)]
    pub restore_tabs: Option<bool>,
    /// Окно при запуске развёрнуто. Нет поля или null — не менять.
    #[serde(default)]
    pub start_maximized: Option<bool>,
    /// Бета-версии. Нет поля или null — не менять.
    #[serde(default)]
    pub beta: Option<bool>,
    /// Отрисовка страниц на Linux. Нет поля — не менять.
    #[serde(default)]
    pub gpu: Option<crate::system::gpu::Gpu>,
    /// Linux: интерфейс рисует процессор. Нет поля — не менять.
    #[serde(default)]
    pub ui_cpu: Option<bool>,
    /// Прокси: через что, адрес своего (проверяет приложение) и IPv6 в WARP.
    /// Нет поля — не менять.
    #[serde(default, deserialize_with = "crate::tabs::identity::lenient")]
    pub proxy_mode: Option<crate::net::Mode>,
    #[serde(default)]
    pub proxy_custom: Option<String>,
    /// Домены напрямую; нет поля — не менять.
    #[serde(default)]
    pub proxy_bypass: Option<Vec<String>>,
    #[serde(default)]
    pub warp_ipv6: Option<bool>,
    /// Подмена User-Agent и Referer; нет поля — не менять, неизвестный выбор — тоже.
    #[serde(default, deserialize_with = "crate::tabs::identity::lenient")]
    pub user_agent: Option<crate::tabs::identity::Agent>,
    #[serde(default)]
    pub user_agent_custom: Option<String>,
    #[serde(default, deserialize_with = "crate::tabs::identity::lenient")]
    pub referer: Option<crate::tabs::identity::Referer>,
    #[serde(default)]
    pub referer_custom: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum UiCmd {
    Ready,
    Layout {
        content: Rect,
        ai: Option<Rect>,
    },
    Navigate {
        input: String,
    },
    NewTab {
        #[serde(default)]
        input: Option<String>,
    },
    CloseTab {
        id: u64,
    },
    ActivateTab {
        id: u64,
    },
    /// Вкладку перетащили на место `to` полосы; `group` — группа, между вкладками
    /// которой (или у края которой) её отпустили, нет — без группы.
    MoveTab {
        id: u64,
        to: usize,
        #[serde(default)]
        group: Option<u64>,
    },
    /// Вкладку вытянули из полосы и отпустили в точке `x`, `y` (логические px от угла
    /// окна; за его краем — отрицательные или больше размера): новое окно или полоса
    /// другого окна.
    TearTab {
        id: u64,
        x: f64,
        y: f64,
    },
    /// Ответ на `ToUi::TabDrop`: вкладку из другого окна — на место `to` этой полосы
    /// (и в группу `group` этого окна, если отпустили между её вкладками).
    AdoptTab {
        id: u64,
        to: usize,
        #[serde(default)]
        group: Option<u64>,
    },
    /// «Переместить в новое окно» в меню вкладки.
    TabToWindow {
        id: u64,
    },
    RestoreTab,
    Back,
    Forward,
    Reload,
    Hotkey {
        action: String,
    },
    Ai {
        open: bool,
        #[serde(default)]
        query: Option<String>,
    },
    /// Вопрос из строки панели ИИ: в идущий разговор, а нет его — новый.
    AiAsk {
        query: String,
    },
    /// Изображение из буфера обмена после подтверждения в панели.
    ImageSearch {
        query: String,
        jpeg: Secret,
    },
    /// «Новый разговор» в шапке панели ИИ.
    AiNew,
    AiPopOut,
    Overlay {
        open: bool,
    },
    /// Снимок страницы лёг на место: теперь её webview можно прятать.
    SnapshotShown {
        seq: u64,
    },
    /// Кнопка настроек, Ctrl+,: открыть вкладку настроек (или перейти на неё).
    OpenSettings,
    /// Локальный менеджер паролей. Все операции с хранилищем выполняет фоновый поток.
    PasswordList {
        request: u64,
        #[serde(default)]
        container: Option<String>,
        #[serde(default)]
        q: String,
    },
    /// Мастер-пароли — [`Secret`]: в `Debug` команды их не видно, после — затираются.
    PasswordUnlock {
        request: u64,
        master: Secret,
        #[serde(default)]
        confirmation: Secret,
    },
    PasswordLock {
        request: u64,
    },
    /// Импорт в контейнер: `source` — `csv` (файл, выбранный в системном окне),
    /// `axiom` (пароли прежних версий) или браузер (`chrome`, `edge`…).
    PasswordImport {
        request: u64,
        container: String,
        source: String,
    },
    /// Экспорт в CSV, куда человек выберет в системном окне: один контейнер или все
    /// (`None`).
    PasswordExport {
        request: u64,
        #[serde(default)]
        container: Option<String>,
        /// Мастер-пароль ещё раз: без него экспорт не выполняется.
        #[serde(default)]
        master: Secret,
    },
    /// Показать в папке файл последнего экспорта.
    PasswordExportShow,
    /// Удалить файл CSV, из которого только что перенесены пароли: в нём они открыты.
    PasswordImportDelete,
    /// Откуда можно перенести пароли: браузеры и прежние версии Axiom.
    PasswordSources {
        request: u64,
    },
    /// Убрать пароли, которые сохранял сам движок прежних версий Axiom (после переноса).
    PasswordEngineClear,
    PasswordContainerCreate {
        request: u64,
        name: String,
    },
    PasswordContainerRename {
        request: u64,
        id: String,
        name: String,
    },
    PasswordContainerDelete {
        request: u64,
        id: String,
    },
    PasswordSave {
        request: u64,
        draft: crate::storage::passwords::EntryDraft,
    },
    PasswordDelete {
        request: u64,
        container: String,
        id: String,
    },
    PasswordReveal {
        request: u64,
        container: String,
        id: String,
    },
    PasswordGenerate {
        request: u64,
        length: usize,
        uppercase: bool,
        numbers: bool,
        symbols: bool,
    },
    /// Ответ на предложение сохранить отправленную форму. Сам пароль формы остаётся в Rust.
    PasswordOfferSave {
        id: u64,
        #[serde(default)]
        container: Option<String>,
        #[serde(default)]
        master: Option<Secret>,
        #[serde(default)]
        confirmation: Option<Secret>,
    },
    PasswordOfferDismiss {
        id: u64,
    },
    /// Список для текущего сайта, разблокировка из панели и явная вставка выбранной записи.
    PasswordFill {
        id: u64,
    },
    PasswordFillUnlock {
        id: u64,
        master: Secret,
        #[serde(default)]
        confirmation: Secret,
    },
    PasswordFillApply {
        id: u64,
        container: String,
        entry: String,
    },
    /// «Копировать пароль»: в буфер обмена кладёт Rust — мимо журнала буфера и на 30 с.
    PasswordCopy {
        text: String,
    },
    #[cfg(windows)]
    ExtensionsList,
    #[cfg(windows)]
    ExtensionOpen {
        id: String,
        anchor: Option<Rect>,
    },
    #[cfg(windows)]
    ExtensionPopupClose,
    #[cfg(windows)]
    ExtensionLoad {
        folder: String,
    },
    #[cfg(windows)]
    ExtensionInstall {
        id: String,
    },
    /// «Установить в Axiom» на странице расширения в магазине Firefox.
    #[cfg(windows)]
    FirefoxAddonInstall {
        slug: String,
    },
    #[cfg(windows)]
    ExtensionInstallConfirm {
        install: bool,
    },
    #[cfg(windows)]
    ExtensionToggle {
        id: String,
        on: bool,
    },
    #[cfg(windows)]
    ExtensionRemove {
        id: String,
    },
    /// Кнопка прокси на панели.
    Proxy {
        on: bool,
    },
    /// Окошко кнопки: поставить WARP (условия Cloudflare приняты).
    ProxySetup,
    /// Окошко кнопки: «Отменить» установку WARP.
    ProxySetupCancel,
    /// Окошко кнопки: «Скопировать журнал WARP».
    WarpLog,
    /// Лист закрытых настроек плавно ушёл: можно показывать страницу под ним.
    SettingsLeft,
    /// Ctrl+H, ссылка «История»: открыть вкладку истории (или перейти на неё).
    /// `own` — историю Axiom, даже если её заменило расширение (кнопка в настройках).
    OpenHistory {
        #[serde(default)]
        own: bool,
    },
    /// Страница истории: `limit` записей с `offset`, свежие сверху; `q` — поиск по всей истории.
    History {
        #[serde(default)]
        q: String,
        #[serde(default)]
        offset: usize,
        limit: usize,
    },
    /// Клик по записи истории: открыть в этой же вкладке, `background` — в новой за ней.
    HistoryOpen {
        url: String,
        #[serde(default)]
        background: bool,
    },
    /// Крестик у записи истории.
    HistoryDelete {
        url: String,
    },
    /// «Очистить историю»: адреса, открытые с `since` (Unix-секунды; 0 — вся история).
    HistoryClear {
        since: u64,
    },
    /// Сколько адресов уйдёт при очистке с `since`.
    HistoryCount {
        since: u64,
    },
    /// Shift+Esc, пункт меню: открыть диспетчер задач (или перейти на него).
    OpenTasks,
    /// Свежий замер памяти и процессора: диспетчер задач на экране (раз в секунду)
    /// или карточка вкладки под курсором.
    Tasks,
    /// «Усыпить» у вкладки в диспетчере: выгрузить её страницу из памяти.
    TasksSleep {
        id: u64,
    },
    /// «Усыпить фоновые»: все вкладки, которые можно усыпить.
    TasksSleepAll,
    /// Вопрос помощника модели: тело запроса к посреднику (JSON, см. `agent`).
    /// Ответ — `ToUi::AgentReply` с тем же `id`.
    AgentAsk {
        id: u32,
        body: String,
    },
    Suggest {
        q: String,
    },
    SaveSettings {
        settings: SettingsIn,
    },
    ThemeColors {
        window: String,
        page: String,
        /// Тема для сайтов (`prefers-color-scheme`): dark, light или auto.
        #[serde(default)]
        scheme: String,
    },
    Window {
        action: WindowAction,
    },
    ResizeWindow {
        dir: Edge,
    },
    Find {
        q: String,
        backwards: bool,
    },
    /// Звёздочка в адресной строке: добавить или убрать закладку активной вкладки.
    ToggleBookmark,
    /// Клик по закладке на панели закладок. Открывается только то, что есть в закладках.
    BookmarkOpen {
        url: String,
        #[serde(default)]
        how: OpenHow,
    },
    /// «Удалить» в меню закладки на панели.
    BookmarkRemove {
        url: String,
    },
    /// Перетащили закладку или папку на панели закладок: в папку `to` перед `before`
    /// (нет — в конец папки). Rust переставляет только то, что уже есть в закладках.
    BookmarkMove {
        what: crate::storage::bookmarks::ItemRef,
        to: Vec<String>,
        #[serde(default)]
        before: Option<crate::storage::bookmarks::ItemRef>,
    },
    /// Кнопка «не усыплять» в адресной строке.
    ToggleNoSleep {
        id: u64,
    },
    /// Меню вкладки: «Не усыплять на этом сайте» и «Снова усыплять на этом сайте».
    ToggleSiteNoSleep {
        id: u64,
    },
    /// Крестик на плитке новой вкладки (`hidden: true`) и «Вернуть» (`false`).
    HideSite {
        url: String,
        hidden: bool,
    },
    /// Меню плитки «Закрепить», окошко «Добавить сайт» (плитка «+») и «Изменить…».
    /// `title` — своё название (пустое — имя сайта), `at` — место среди закреплённых
    /// («Вернуть» после «Открепить»), `replace` — адрес закреплённой плитки, которую правят.
    PinSite {
        url: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        at: Option<usize>,
        #[serde(default)]
        replace: Option<String>,
    },
    /// «Открепить» в меню плитки и крестик на закреплённой плитке.
    UnpinSite {
        url: String,
    },
    /// Меню вкладки и значок динамика: команды получают только номер вкладки.
    ReloadTab {
        id: u64,
    },
    DuplicateTab {
        id: u64,
    },
    /// «Закрепить вкладку» и «Открепить вкладку» в меню вкладки.
    PinTab {
        id: u64,
        pinned: bool,
    },
    /// «Добавить в группу»: в одну из групп окна (`group`) или в новую (нет `group`).
    GroupTab {
        id: u64,
        #[serde(default)]
        group: Option<u64>,
    },
    /// «Убрать из группы».
    UngroupTab {
        id: u64,
    },
    /// Меню группы: новое название и (или) цвет.
    EditGroup {
        id: u64,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },
    /// Щелчок по метке группы: свернуть или развернуть.
    CollapseGroup {
        id: u64,
        collapsed: bool,
    },
    /// «Разгруппировать»: группа пропадает, вкладки остаются.
    Ungroup {
        id: u64,
    },
    /// «Закрыть группу» вместе с её вкладками.
    CloseGroup {
        id: u64,
    },
    /// «Новая вкладка в группе».
    GroupNewTab {
        id: u64,
    },
    /// Кнопка «+» у переключателя пространств: новое пространство окна, сразу открытое.
    NewSpace,
    /// Щелчок по пространству в переключателе.
    SwitchSpace {
        id: u64,
    },
    /// Меню пространства: новое название, значок (эмодзи, пустой — без значка) и (или) цвет.
    EditSpace {
        id: u64,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        icon: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },
    /// «Удалить пространство»: его вкладки переходят в соседнее.
    DeleteSpace {
        id: u64,
    },
    /// «Переместить в пространство»: в одно из пространств окна (`space`) или в новое
    /// (нет `space`).
    SpaceTab {
        id: u64,
        #[serde(default)]
        space: Option<u64>,
    },
    ToggleMute {
        id: u64,
    },
    /// Островок: спросить, что играет во вкладке, и (если есть) нажать кнопку.
    Media {
        id: u64,
        #[serde(default)]
        action: Option<crate::tabs::media::Action>,
    },
    /// Где чёлка островка: под ней встаёт остров с видео. Без `dock` — чёлки нет.
    IslandDock {
        #[serde(default)]
        dock: Option<IslandDock>,
    },
    /// Ползунок в меню вкладки и колесо над значком динамика: громкость 0–100.
    SetVolume {
        id: u64,
        volume: u8,
    },
    /// Кнопки окошка масштаба: −, + и «Сбросить» для активной вкладки.
    Zoom {
        step: crate::tabs::zoom::Zoom,
    },
    /// Окошко масштаба показалось (где оно и радиус углов, CSS px) или спряталось (`null`):
    /// под ним в странице прорезается вырез.
    ZoomBubble {
        rect: Option<Rect>,
        #[serde(default)]
        radius: f64,
    },
    /// Подсказки адресной строки и меню поверх страницы: где они (CSS px) и радиус
    /// углов, пустой список — закрылись. Страница не прячется, под ними — вырезы.
    PopupHoles {
        holes: Vec<PopupHole>,
    },
    CloseOtherTabs {
        id: u64,
    },
    CloseTabsRight {
        id: u64,
    },
    /// «Открыть рядом с текущей вкладкой»: активная вкладка окна и эта — рядом.
    SplitTab {
        id: u64,
    },
    /// «Новая вкладка рядом»: эта вкладка и новая справа от неё.
    SplitNew {
        id: u64,
    },
    /// «Разъединить вкладки»: пара этой вкладки распадается.
    Unsplit {
        id: u64,
    },
    /// «Поменять местами» половины пары этой вкладки.
    SplitSwap {
        id: u64,
    },
    /// Разделитель между половинами потянули: доля левой половины пары на экране.
    /// `done` — кнопку отпустили (запомнить в сессии).
    SplitRatio {
        ratio: f64,
        #[serde(default)]
        done: bool,
    },
    /// Перенести закладки и историю из другого браузера.
    Import {
        browser: crate::storage::import::Browser,
    },
    /// Установить в систему и зарегистрировать как браузер.
    Install,
    /// Открыть «Приложения по умолчанию» в параметрах Windows.
    OpenDefaultApps,
    /// Загрузки: интерфейс знает только номер, путь к файлу хранит Rust.
    DownloadOpen {
        id: u64,
    },
    DownloadShow {
        id: u64,
    },
    DownloadCancel {
        id: u64,
    },
    DownloadPause {
        id: u64,
        paused: bool,
    },
    /// «Сохранить всё равно» для файла опасного типа («Удалить» — это DownloadCancel).
    DownloadKeep {
        id: u64,
    },
    DownloadRemove {
        id: u64,
    },
    /// Мышь с зажатой кнопкой ушла от строки скачанного файла: перетащить его
    /// на сайт или в папку (src/downloads/drag.rs).
    DownloadDrag {
        id: u64,
    },
    DownloadsClear,
    DownloadsFolder,
    /// «Изменить…» у папки загрузок (Настройки → Данные): системное окно выбора папки.
    DownloadsFolderPick,
    /// «Как в системе»: загрузки снова в системную папку «Загрузки».
    DownloadsFolderReset,
    /// «Все загрузки»: открыть вкладку загрузок (или перейти на неё).
    OpenDownloads,
    /// Страница загрузок на экране: прислать список заново — файлы могли удалить
    /// или перенести мимо Axiom.
    DownloadsList,
    /// Убрать из списка выбранные загрузки (файлы остаются).
    DownloadsRemove {
        ids: Vec<u64>,
    },
    /// «Очистить список» по условию (файлы остаются).
    DownloadsPrune {
        what: crate::downloads::Prune,
    },
    /// «Скачать заново»: адрес Rust берёт из своей записи об этой загрузке.
    DownloadRetry {
        id: u64,
    },
    /// «Удалить файлы»: файлы выбранных загрузок — в корзину, строки — из списка.
    DownloadsTrash {
        ids: Vec<u64>,
    },
    /// «Проверить» в настройках.
    UpdateCheck,
    /// «Обновить»: скачать новую версию и перезапуститься.
    UpdateInstall,
    /// «Отправить заявку» на бету: как связаться и пара слов о себе.
    BetaApply {
        contact: String,
        #[serde(default)]
        about: String,
    },
    /// Приглашение бывшему бета-тестеру: ник в Telegram или «Не надо» (`null`).
    BetaInvite {
        #[serde(default)]
        telegram: Option<String>,
    },
    /// «Что нового»: изменения в доступном обновлении или в этой версии.
    UpdateNotes {
        which: crate::update::NotesWhich,
    },
    /// Кнопка перевода в адресной строке: перевести активную вкладку.
    Translate,
    /// «Показать оригинал» в окошке перевода.
    TranslateOriginal,
    /// Язык перевода, «Всегда переводить» и «Предлагать перевод».
    TranslatePrefs {
        prefs: crate::translate::Prefs,
    },
    /// Ответ в окошке «Открыть приложение?». Что открывать, знает только Rust.
    AppLink {
        id: u64,
        open: bool,
        #[serde(default)]
        always: bool,
    },
    /// Ответ в окошке «Сайт хочет…».
    Permission {
        id: u64,
        answer: PermAnswer,
    },
    /// Настройки → Безопасность: решение сайта по одному разрешению; `null` — спрашивать.
    SitePermission {
        site: String,
        kind: crate::storage::permissions::Perm,
        decision: Option<crate::storage::permissions::Decision>,
    },
    /// «Забыть сайт»: все его разрешения снова под вопросом.
    ForgetSite {
        site: String,
    },
    /// Блокировать рекламу на сайте активной вкладки (`on`) или нет; страница
    /// перезагружается.
    AdblockSite {
        on: bool,
    },
    /// Сайт — в список «не блокировать» (вписали в настройках) или из него.
    AdblockAllow {
        site: String,
    },
    AdblockForget {
        site: String,
    },
    /// Проверить списки фильтров сейчас.
    AdblockUpdate,
    /// «Не спрашивать» для всех сайтов (`block`) или снова спрашивать.
    PermissionDefault {
        kind: crate::storage::permissions::Perm,
        block: bool,
    },
    /// Убрать «Всегда разрешать» у ссылки на приложение.
    ForgetAppLink {
        site: String,
        scheme: String,
    },
    /// Открыли «Сообщить о проблеме»: сколько журнала уйдёт вместе с отчётом.
    ReportInfo,
    /// «Отправить»: что не работает и приложить ли журнал (его читает Rust, не интерфейс),
    /// и выбранные файлы — их места и имена (сами файлы уже пришли `report_file`).
    Report {
        text: String,
        log: bool,
        #[serde(default)]
        files: Vec<ReportAttachment>,
    },
    /// «Понятно» под ответом разработчика: эти ответы прочитаны.
    AnswersSeen {
        ids: Vec<String>,
    },
    /// Кусок выбранного файла: `slot` — место файла в форме, `offset` — сколько его
    /// байт уже пришло, `data` — следующие байты в base64.
    ReportFile {
        slot: usize,
        offset: u64,
        data: String,
    },
    /// Файл убрали из формы.
    ReportFileDrop {
        slot: usize,
    },
    /// Кусок своей картинки фона окна (JPEG): `offset` — сколько байт уже пришло,
    /// `data` — следующие байты в base64.
    WallpaperChunk {
        offset: u64,
        data: String,
    },
    /// Все куски картинки фона пришли — она заменяет прежнюю.
    WallpaperCommit,
    /// Картинку фона убрали.
    WallpaperClear,
}

/// Где открыть закладку: в этой вкладке, в новой или в новой фоновой
/// (средняя кнопка, Ctrl+клик).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenHow {
    #[default]
    Here,
    Tab,
    Background,
}

/// Файл к «Сообщить о проблеме».
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReportAttachment {
    pub slot: usize,
    pub name: String,
}

/// Что нажали в окошке разрешения.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermAnswer {
    /// «Разрешить»: и запомнить.
    Allow,
    /// «Только сейчас»: до ухода со страницы.
    Once,
    /// «Запретить»: и запомнить.
    Block,
    /// Закрыли окошко: в этот раз нет, но спросить снова.
    Dismiss,
}

/// Разбирает и проверяет сообщение интерфейса.
pub fn parse(raw: &str) -> Result<UiCmd, IpcError> {
    if raw.len() > MAX_MESSAGE {
        return Err(IpcError::TooLarge(raw.len()));
    }
    let cmd: UiCmd = serde_json::from_str(raw)?;
    validate(&cmd)?;
    Ok(cmd)
}

/// Путь папки закладок: части не длиннее имени папки, глубина — с запасом.
fn bookmark_path(path: &[String]) -> Result<(), IpcError> {
    if path.len() > 256 || path.iter().any(|p| p.len() > 4096) {
        return Err(IpcError::Invalid("bookmark_path"));
    }
    Ok(())
}

fn validate(cmd: &UiCmd) -> Result<(), IpcError> {
    let short = |s: &str, max: usize, what: &'static str| {
        if s.len() <= max {
            Ok(())
        } else {
            Err(IpcError::Invalid(what))
        }
    };
    match cmd {
        UiCmd::Layout { content, ai } => {
            content.validate()?;
            if let Some(ai) = ai {
                ai.validate()?;
            }
        }
        UiCmd::IslandDock { dock: Some(dock) } => dock.validate()?,
        UiCmd::TearTab { x, y, .. } => {
            if !(x.is_finite() && y.is_finite() && x.abs() < 1e6 && y.abs() < 1e6) {
                return Err(IpcError::Invalid("tear_tab"));
            }
        }
        UiCmd::Navigate { input } => short(input, MAX_INPUT, "input")?,
        UiCmd::NewTab { input: Some(input) } => short(input, MAX_INPUT, "input")?,
        UiCmd::Ai { query: Some(q), .. } | UiCmd::AiAsk { query: q } => {
            short(q, MAX_INPUT, "query")?
        }
        UiCmd::Suggest { q } | UiCmd::Find { q, .. } => short(q, 2048, "query")?,
        UiCmd::ImageSearch { query, jpeg } => {
            short(query, 1200, "query")?;
            let jpeg = jpeg.expose();
            short(jpeg, 240 * 1024, "image")?;
            if !jpeg.starts_with("/9j/")
                || !jpeg.len().is_multiple_of(4)
                || !jpeg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
            {
                return Err(IpcError::Invalid("image"));
            }
        }
        UiCmd::AgentAsk { body, .. } => short(body, crate::agent::MAX_BODY, "agent")?,
        UiCmd::HideSite { url, .. } | UiCmd::UnpinSite { url } => short(url, 2048, "site")?,
        UiCmd::PinSite {
            url,
            title,
            replace,
            ..
        } => {
            short(url, 2048, "site")?;
            short(title, 1024, "site_title")?;
            if let Some(old) = replace {
                short(old, 2048, "site")?;
            }
        }
        UiCmd::History { q, offset, limit } => {
            short(q, 2048, "query")?;
            if !(1..=MAX_HISTORY_PAGE).contains(limit) || *offset > 1_000_000 {
                return Err(IpcError::Invalid("history"));
            }
        }
        UiCmd::HistoryOpen { url, .. } | UiCmd::HistoryDelete { url } => {
            short(url, MAX_INPUT, "history_url")?;
        }
        UiCmd::BookmarkOpen { url, .. } | UiCmd::BookmarkRemove { url } => {
            short(url, MAX_INPUT, "bookmark")?;
        }
        UiCmd::BookmarkMove { what, to, before } => {
            use crate::storage::bookmarks::ItemRef;
            bookmark_path(to)?;
            for r in std::iter::once(what).chain(before) {
                match r {
                    ItemRef::Bookmark { url, .. } => short(url, MAX_INPUT, "bookmark")?,
                    ItemRef::Folder { path } => bookmark_path(path)?,
                }
            }
        }
        UiCmd::Hotkey { action } => short(action, 32, "hotkey")?,
        UiCmd::SplitRatio { ratio, .. } => {
            if !(ratio.is_finite() && (0.0..=1.0).contains(ratio)) {
                return Err(IpcError::Invalid("split_ratio"));
            }
        }
        UiCmd::EditGroup { name, color, .. } => {
            if let Some(name) = name {
                short(name, 4 * crate::tabs::MAX_GROUP_NAME, "group_name")?;
            }
            if color
                .as_deref()
                .is_some_and(|c| crate::tabs::group_color(c).is_none())
            {
                return Err(IpcError::Invalid("group_color"));
            }
        }
        UiCmd::EditSpace {
            name, icon, color, ..
        } => {
            if let Some(name) = name {
                short(name, 4 * crate::tabs::MAX_GROUP_NAME, "space_name")?;
            }
            if icon
                .as_deref()
                .is_some_and(|i| crate::tabs::space_icon(i).is_none())
            {
                return Err(IpcError::Invalid("space_icon"));
            }
            if color
                .as_deref()
                .is_some_and(|c| crate::tabs::group_color(c).is_none())
            {
                return Err(IpcError::Invalid("space_color"));
            }
        }
        UiCmd::DownloadsRemove { ids } | UiCmd::DownloadsTrash { ids } => {
            if ids.is_empty() || ids.len() > crate::downloads::MAX_ITEMS {
                return Err(IpcError::Invalid("download_ids"));
            }
        }
        UiCmd::BetaInvite {
            telegram: Some(nick),
        } => short(nick, 128, "beta")?,
        UiCmd::BetaApply { contact, about } => {
            // Байты, а обрезка до символов — при отправке: кириллица — по 2 байта.
            short(contact, 4 * crate::update::beta::MAX_CONTACT, "beta")?;
            short(about, 4 * crate::update::beta::MAX_ABOUT, "beta")?;
            if contact.trim().is_empty() {
                return Err(IpcError::Invalid("beta_contact"));
            }
        }
        UiCmd::ThemeColors {
            window,
            page,
            scheme,
        } => {
            if parse_hex(window).is_none() || parse_hex(page).is_none() {
                return Err(IpcError::Invalid("color"));
            }
            if !matches!(scheme.as_str(), "" | "dark" | "light" | "auto") {
                return Err(IpcError::Invalid("scheme"));
            }
        }
        #[cfg(windows)]
        UiCmd::ExtensionOpen { id, anchor } => {
            short(id, 64, "extension id")?;
            if let Some(rect) = anchor {
                rect.validate()?;
            }
        }
        #[cfg(windows)]
        UiCmd::ExtensionLoad { folder } => short(folder, 4096, "extension folder")?,
        #[cfg(windows)]
        UiCmd::ExtensionToggle { id, .. }
        | UiCmd::ExtensionRemove { id }
        | UiCmd::ExtensionInstall { id } => short(id, 64, "extension id")?,
        #[cfg(windows)]
        UiCmd::FirefoxAddonInstall { slug } => short(slug, 256, "addon slug")?,
        UiCmd::SaveSettings { settings } => {
            let size = serde_json::to_string(&settings.appearance)?.len();
            if size > MAX_APPEARANCE {
                return Err(IpcError::Invalid("appearance"));
            }
            short(
                &settings.search_custom,
                crate::tabs::omnibox::MAX_TEMPLATE,
                "search",
            )?;
            if let Some(custom) = &settings.proxy_custom {
                short(custom, 512, "proxy")?;
            }
            // С запасом на пробелы по краям: точную проверку делают настройки.
            if let Some(ua) = &settings.user_agent_custom {
                short(ua, 2 * crate::tabs::identity::MAX_AGENT, "user_agent")?;
            }
            if let Some(referer) = &settings.referer_custom {
                short(referer, 2 * crate::tabs::identity::MAX_REFERER, "referer")?;
            }
        }
        UiCmd::PasswordList {
            request,
            container,
            q,
        } => {
            if *request == 0 {
                return Err(IpcError::Invalid("password_request"));
            }
            if let Some(container) = container {
                short(container, 32, "password_id")?;
            }
            short(q, 256, "query")?;
        }
        UiCmd::PasswordUnlock {
            request,
            master,
            confirmation,
        }
        | UiCmd::PasswordFillUnlock {
            id: request,
            master,
            confirmation,
        } => {
            if *request == 0 {
                return Err(IpcError::Invalid("password_request"));
            }
            short(master.expose(), 1024, "master")?;
            short(confirmation.expose(), 1024, "master")?;
        }
        UiCmd::PasswordLock { request }
        | UiCmd::PasswordImport { request, .. }
        | UiCmd::PasswordExport { request, .. }
        | UiCmd::PasswordSources { request }
        | UiCmd::PasswordContainerDelete { request, .. }
        | UiCmd::PasswordContainerCreate { request, .. }
        | UiCmd::PasswordContainerRename { request, .. }
        | UiCmd::PasswordSave { request, .. }
        | UiCmd::PasswordDelete { request, .. }
        | UiCmd::PasswordReveal { request, .. }
        | UiCmd::PasswordGenerate { request, .. }
            if *request == 0 =>
        {
            return Err(IpcError::Invalid("password_request"));
        }
        UiCmd::PasswordContainerCreate { name, .. } => short(name, 80, "container_name")?,
        UiCmd::PasswordContainerRename { id, name, .. } => {
            short(id, 32, "password_id")?;
            short(name, 80, "container_name")?;
        }
        UiCmd::PasswordContainerDelete { id, .. } => short(id, 32, "password_id")?,
        UiCmd::PasswordImport {
            container, source, ..
        } => {
            short(container, 32, "password_id")?;
            short(source, 16, "password_source")?;
        }
        UiCmd::PasswordExport {
            container, master, ..
        } => {
            if let Some(container) = container {
                short(container, 32, "password_id")?;
            }
            short(master.expose(), 1024, "master")?;
        }
        UiCmd::PasswordSave { draft, .. } => {
            short(&draft.container, 32, "password_id")?;
            short(&draft.origin, 2048, "site")?;
            short(&draft.username, 1024, "username")?;
            short(&draft.password, 4096, "password")?;
            short(&draft.note, 8192, "note")?;
            if let Some(id) = &draft.id {
                short(id, 32, "password_id")?;
            }
        }
        UiCmd::PasswordDelete { container, id, .. }
        | UiCmd::PasswordReveal { container, id, .. } => {
            short(container, 32, "password_id")?;
            short(id, 32, "password_id")?;
        }
        UiCmd::PasswordGenerate { length, .. } if !(8..=128).contains(length) => {
            return Err(IpcError::Invalid("password_length"));
        }
        UiCmd::PasswordOfferSave {
            container,
            master,
            confirmation,
            ..
        } => {
            if let Some(container) = container {
                short(container, 32, "password_id")?;
            }
            if let Some(master) = master {
                short(master.expose(), 1024, "master")?;
            }
            if let Some(confirmation) = confirmation {
                short(confirmation.expose(), 1024, "master")?;
            }
        }
        UiCmd::PasswordFillApply {
            container, entry, ..
        } => {
            short(container, 32, "password_id")?;
            short(entry, 32, "password_id")?;
        }
        UiCmd::PasswordCopy { text } => short(text, 4096, "password")?,
        UiCmd::TranslatePrefs { prefs } if !prefs.is_valid() => {
            return Err(IpcError::Invalid("translate"));
        }
        UiCmd::SetVolume { volume, .. } if *volume > crate::tabs::volume::FULL => {
            return Err(IpcError::Invalid("volume"));
        }
        UiCmd::ZoomBubble { rect, radius } => {
            if let Some(rect) = rect {
                rect.validate()?;
            }
            if !(0.0..=64.0).contains(radius) {
                return Err(IpcError::Invalid("radius"));
            }
        }
        UiCmd::PopupHoles { holes } => {
            if holes.len() > MAX_POPUP_HOLES {
                return Err(IpcError::Invalid("holes"));
            }
            for hole in holes {
                hole.rect().validate()?;
                if !(0.0..=64.0).contains(&hole.radius) {
                    return Err(IpcError::Invalid("radius"));
                }
            }
        }
        UiCmd::SitePermission {
            site,
            kind,
            decision,
        } => {
            use crate::storage::permissions::{Decision, Perm, valid_site};
            if !valid_site(site) || !kind.remembered() || *kind == Perm::Unknown {
                return Err(IpcError::Invalid("permission"));
            }
            if *decision == Some(Decision::Unknown) {
                return Err(IpcError::Invalid("decision"));
            }
        }
        UiCmd::AdblockAllow { site } | UiCmd::AdblockForget { site } => {
            short(site, 2048, "site")?;
        }
        UiCmd::ForgetSite { site } | UiCmd::ForgetAppLink { site, .. } => {
            short(site, 300, "site")?;
            if let UiCmd::ForgetAppLink { scheme, .. } = cmd {
                short(scheme, 64, "scheme")?;
            }
        }
        UiCmd::PermissionDefault { kind, .. } if !kind.remembered() => {
            return Err(IpcError::Invalid("permission"));
        }
        UiCmd::Report { text, files, .. } => {
            short(text, crate::reports::MAX_USER_TEXT, "report")?;
            if text.trim().is_empty() {
                return Err(IpcError::Invalid("report_empty"));
            }
            if files.len() > crate::reports::MAX_FILES {
                return Err(IpcError::Invalid("report_files"));
            }
            let mut slots = std::collections::HashSet::new();
            for file in files {
                short(&file.name, 1024, "report_file")?;
                if file.slot >= crate::reports::SLOTS || !slots.insert(file.slot) {
                    return Err(IpcError::Invalid("report_file"));
                }
            }
        }
        UiCmd::ReportFile { slot, offset, data } => {
            // base64 от куска в MAX_CHUNK байт.
            short(
                data,
                crate::reports::MAX_CHUNK.div_ceil(3) * 4,
                "report_file",
            )?;
            if *slot >= crate::reports::SLOTS || *offset > 1 << 32 {
                return Err(IpcError::Invalid("report_file"));
            }
        }
        UiCmd::ReportFileDrop { slot } if *slot >= crate::reports::SLOTS => {
            return Err(IpcError::Invalid("report_file"));
        }
        UiCmd::WallpaperChunk { offset, data } => {
            short(
                data,
                crate::ui::wallpaper::MAX_CHUNK.div_ceil(3) * 4,
                "wallpaper",
            )?;
            if *offset > crate::ui::wallpaper::MAX_BYTES {
                return Err(IpcError::Invalid("wallpaper"));
            }
        }
        UiCmd::AnswersSeen { ids } => {
            if ids.len() > 32 {
                return Err(IpcError::Invalid("ids"));
            }
            for id in ids {
                short(id, 64, "ids")?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// `#rrggbb` → RGBA.
pub fn parse_hex(s: &str) -> Option<(u8, u8, u8, u8)> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8, 255))
}

// ---------- Rust → интерфейс ----------

#[derive(Debug, Serialize)]
pub struct TabView<'a> {
    pub id: u64,
    pub title: &'a str,
    pub url: &'a str,
    pub loading: bool,
    pub sleeping: bool,
    /// Страница просыпается: вместо неё видна заглушка.
    pub waking: bool,
    pub ai: bool,
    pub bookmarked: bool,
    /// «Не усыплять» у самой вкладки (кнопка в адресной строке).
    pub no_sleep: bool,
    /// Сайт вкладки в списке «не усыплять»: она не засыпает, даже без своего флага.
    pub site_no_sleep: bool,
    /// Страница играет звук (значок динамика на вкладке).
    pub audible: bool,
    /// Звук вкладки выключен (перечёркнутый динамик).
    pub muted: bool,
    /// Громкость вкладки, 0–100.
    pub volume: u8,
    /// Масштаб страницы в процентах (100 — без масштаба).
    pub zoom: u16,
    /// Заблокировано рекламы на странице.
    pub blocked: u32,
    /// Реклама на сайте вкладки блокируется (не выключена вовсе и не для этого сайта).
    pub ads_blocked: bool,
    /// Закреплена: узкая, только значок, в начале полосы.
    pub pinned: bool,
    /// Группа вкладки (из `ToUi::State::groups`).
    pub group: Option<u64>,
    /// Вторая вкладка разделённого вида, если вкладка в паре.
    pub split: Option<u64>,
    /// Рабочее пространство вкладки (из `ToUi::State::spaces`).
    pub space: u64,
}

/// Пара разделённого вида на экране окна (в ней активная вкладка).
#[derive(Debug, Serialize)]
pub struct SplitView {
    pub left: u64,
    pub right: u64,
    /// Доля левой половины: интерфейс рисует рамки и разделитель по той же формуле,
    /// что и Rust ставит страницы (`tabs::split::panes`).
    pub ratio: f64,
}

/// Рабочее пространство окна: кнопка в переключателе.
#[derive(Debug, Serialize)]
pub struct SpaceView<'a> {
    pub id: u64,
    pub name: &'a str,
    /// Эмодзи; пустой — интерфейс рисует первую букву названия.
    pub icon: &'a str,
    /// Имя цвета (`tabs::GROUP_COLORS`), как у групп.
    pub color: &'a str,
}

/// Группа вкладок окна: метка с названием и цветом перед своими вкладками.
#[derive(Debug, Serialize)]
pub struct GroupView<'a> {
    pub id: u64,
    pub name: &'a str,
    /// Имя цвета (`tabs::GROUP_COLORS`): как он выглядит, решает интерфейс.
    pub color: &'a str,
    pub collapsed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Site {
    pub title: String,
    pub url: String,
    /// Закреплена человеком (см. [`crate::storage::pinned`]), а не из истории.
    pub pinned: bool,
}

#[derive(Debug, Serialize)]
pub struct Suggestion {
    pub title: String,
    pub url: String,
    pub kind: &'static str,
}

#[derive(Debug, Serialize)]
pub struct DownloadView {
    pub id: u64,
    pub name: String,
    pub url: String,
    pub received: u64,
    pub total: Option<u64>,
    pub status: crate::downloads::Status,
    pub paused: bool,
    pub error: String,
    pub at: u64,
    /// Когда загрузка закончилась; 0 — ещё идёт или неизвестно.
    pub ended: u64,
    /// Страница, с которой скачали файл; пустая — неизвестна.
    pub page: String,
    /// Файл ещё на месте (его могли удалить или перенести).
    pub exists: bool,
    /// Файл опасного типа ждёт решения: сохранить или удалить.
    pub ask: bool,
    /// Ждёт решения программа под видом обычного файла (она уже скачана).
    pub disguised: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToUi<'a> {
    State {
        tabs: Vec<TabView<'a>>,
        active: Option<u64>,
        ai_open: bool,
        /// В панели ИИ идёт разговор (а не стартовая страница AI Mode).
        ai_chat: bool,
        can_restore: bool,
        /// Плитки новой вкладки; `None`, пока активна обычная страница.
        top_sites: Option<Vec<Site>>,
        /// Группы вкладок этого окна в порядке полосы.
        groups: Vec<GroupView<'a>>,
        /// Разделённый вид на экране; `None` — страница одна.
        split: Option<SplitView>,
        /// Рабочие пространства окна в порядке переключателя.
        spaces: Vec<SpaceView<'a>>,
        /// Открытое пространство: в полосе — только его вкладки.
        space: Option<u64>,
    },
    /// Цвета страницы Google в панели ИИ: панель красится в них.
    AiLook(&'a crate::ai_panel::composer::Look),
    /// Из меню вкладки создана группа: интерфейс открывает её меню, чтобы назвать её.
    GroupCreated {
        id: u64,
    },
    /// Создано пространство: интерфейс открывает его меню — название и значок.
    SpaceCreated {
        id: u64,
    },
    Settings {
        settings: &'a crate::settings::Settings,
    },
    /// Все закладки: из них интерфейс строит панель закладок.
    Bookmarks {
        items: &'a [crate::storage::bookmarks::Bookmark],
    },
    /// Список сайтов «не усыплять» поменял Rust (меню вкладки или чистка вписанного).
    NoSleepSites {
        sites: &'a [String],
    },
    Suggestions {
        q: &'a str,
        items: Vec<Suggestion>,
        /// Прошлые запросы из истории, начинающиеся с набранного.
        searches: Vec<String>,
    },
    /// Подсказки поисковой системы на набранный `q` (могут прийти позже `Suggestions`).
    Completions {
        q: &'a str,
        items: &'a [String],
    },
    /// Ответ модели на вопрос помощника `id` или почему его нет (`off`, `net`,
    /// `limit`, `slow`, `upstream`, `bad`).
    AgentReply {
        id: u32,
        reply: Option<&'a serde_json::Value>,
        error: Option<&'a str>,
    },
    Hotkey {
        action: String,
    },
    Find {
        found: bool,
    },
    Toast {
        text: &'a str,
    },
    Window {
        maximized: bool,
    },
    System {
        status: crate::system::Status,
    },
    Imported {
        ok: bool,
        browser: crate::storage::import::Browser,
        name: &'static str,
        profile: &'a str,
        bookmarks: usize,
        history: usize,
        error: &'a str,
    },
    Installed {
        ok: bool,
        error: &'a str,
    },
    Downloads {
        items: Vec<DownloadView>,
        can_cancel: bool,
        can_pause: bool,
        /// Скачанный файл можно перетащить из списка на сайт или в папку.
        can_drag: bool,
    },
    DownloadProgress {
        id: u64,
        received: u64,
        total: Option<u64>,
    },
    /// Итог «Удалить файлы»: сколько файлов ушло в корзину и сколько осталось на месте.
    DownloadsTrashed {
        moved: usize,
        failed: usize,
    },
    /// Что играет во вкладке (для островка); `None` — страница не ответила.
    Media {
        id: u64,
        info: Option<crate::tabs::media::Info>,
    },
    /// Видео вкладки показано из чёлки (`on`) или уже убрано; `height` — высота острова
    /// с видео (логические px), под неё интерфейс освобождает место.
    Peek {
        id: u64,
        on: bool,
        height: f64,
    },
    Update(crate::update::View),
    /// Блокировка рекламы: настройки, списки, счётчик за всё время.
    Adblock(crate::adblock::View<'a>),
    /// Заблокировано на странице вкладки (и всего).
    Blocked {
        id: u64,
        count: u32,
        total: u64,
    },
    /// Прокси вкладок: кнопка на панели и её окошко.
    Proxy(crate::net::View<'a>),
    /// Список изменений для «Что нового»; `error` — не удалось скачать.
    UpdateNotes {
        which: crate::update::NotesWhich,
        from: Option<String>,
        to: String,
        /// Страница релиза `to` — «На GitHub».
        page: String,
        sections: Vec<crate::update::NotesSection>,
        error: String,
    },
    Translate(crate::translate::View<'a>),
    /// Снимок страницы под окном (или «убрать снимок»).
    Snapshot(crate::tabs::snapshot::View),
    /// Активную вкладку настроек закрыли: убрать лист с анимацией и ответить `settings_left`.
    SettingsLeave,
    /// Масштаб активной вкладки поменяли: показать окошко масштаба.
    Zoom {
        id: u64,
        /// В процентах.
        zoom: u16,
    },
    /// Сайт просит открыть приложение; `id = 0` — закрыть окошко.
    AppLink {
        id: u64,
        /// Сайт для показа (`example.com`), пустой — неизвестен.
        site: &'a str,
        /// Название программы, пустое — не нашли.
        app: &'a str,
        scheme: &'a str,
        link: &'a str,
        /// Показать «Всегда разрешать для этого сайта».
        remember: bool,
    },
    /// Сайт просит разрешения; `id = 0` — закрыть окошко.
    PermissionAsk {
        id: u64,
        /// Кто просит, для показа (`meet.google.com`); пустой — страница без адреса.
        site: &'a str,
        /// Сайт вкладки, если просит встроенный в неё чужой фрейм.
        page: &'a str,
        kinds: Vec<crate::storage::permissions::Perm>,
        /// Решение запомнится (у страницы есть свой адрес).
        remember: bool,
    },
    /// Разрешения сайтов и «Всегда разрешать» ссылок — для Настроек → Безопасность
    /// и кнопки сайта в адресной строке.
    Permissions {
        sites: &'a [crate::storage::permissions::Site],
        defaults: &'a std::collections::BTreeMap<
            crate::storage::permissions::Perm,
            crate::storage::permissions::Decision,
        >,
        app_links: &'a [crate::storage::app_links::Entry],
    },
    /// Вкладку из другого окна отпустили над этим окном в точке `x`, `y` (логические px):
    /// интерфейс отвечает `adopt_tab` с её местом в полосе.
    TabDrop {
        id: u64,
        x: f64,
        y: f64,
    },
    /// Сколько байт журнала уйдёт с «Сообщить о проблеме» и есть ли в нём журнал WARP.
    ReportInfo {
        log: usize,
        warp: bool,
    },
    /// Строки WARP из журнала — в буфер обмена.
    WarpLog {
        text: String,
    },
    /// «Сообщить о проблеме» отправлен (`done`: форму можно очистить) или нет.
    Reported {
        done: bool,
    },
    /// Свои сообщения разработчику и ответы на них, новые сверху.
    Answers {
        items: Vec<crate::reports::answers::View>,
        /// Пришёл ответ, которого ещё не видели (не при запуске): сказать об этом.
        fresh: bool,
    },
    /// Ответ на кусок файла: сколько байт файла уже на диске или почему он не принят.
    ReportFile {
        slot: usize,
        size: u64,
        error: Option<&'a str>,
    },
    /// Ответ на кусок картинки фона (`size` — сколько байт на диске) или на
    /// `wallpaper_commit` (`done`); `error` — почему картинка не принята.
    Wallpaper {
        size: u64,
        done: bool,
        error: Option<&'a str>,
    },
    /// Состояние общего локального хранилища паролей. Пароли в нём отсутствуют.
    PasswordState {
        request: u64,
        global: bool,
        state: Option<crate::app::passwords::Snapshot>,
        error: Option<String>,
    },
    /// Отдельная запись — только по явному запросу «показать/изменить».
    PasswordRecord {
        request: u64,
        entry: Option<crate::storage::passwords::Entry>,
        error: Option<String>,
    },
    PasswordGenerated {
        request: u64,
        password: Option<String>,
        error: Option<String>,
    },
    /// Предложение сохранить форму; её пароль в интерфейс не передаётся. Логин —
    /// без управляющих символов и укороченный для показа.
    PasswordOffer {
        id: u64,
        tab: u64,
        origin: String,
        username: String,
        configured: bool,
        unlocked: bool,
        /// `true` — такой логин уже сохранён с другим паролем («Обновить»), `false` —
        /// его нет, `None` — хранилище заблокировано, и это неизвестно.
        update: Option<bool>,
    },
    PasswordOfferDone {
        id: u64,
        error: Option<String>,
    },
    PasswordOffersClear {
        ids: Vec<u64>,
    },
    /// Безопасные метаданные для панели автозаполнения текущей вкладки.
    PasswordField {
        id: u64,
        origin: String,
        x: f64,
        y: f64,
    },
    PasswordFillPanel {
        id: u64,
        origin: String,
        status: crate::storage::passwords::Status,
        entries: Vec<crate::storage::passwords::EntrySummary>,
        error: Option<String>,
    },
    /// Откуда можно перенести пароли (ответ на `password_sources`).
    PasswordSources {
        request: u64,
        sources: Vec<crate::storage::passwords::browsers::SourceInfo>,
    },
    /// Записи для страницы истории: ответ на `history` с теми же `q` и `offset`.
    History {
        q: &'a str,
        offset: usize,
        items: Vec<&'a crate::storage::history::Entry>,
        /// Сколько записей подходит под запрос и есть ли они дальше.
        found: usize,
        more: bool,
        /// Сколько адресов во всей истории.
        total: usize,
    },
    /// Ответ на `history_count`.
    HistoryCount {
        since: u64,
        count: usize,
    },
    /// Замер для диспетчера задач: ответ на `tasks`.
    Tasks(crate::taskman::View),
    #[cfg(windows)]
    ExtensionPopup {
        id: Option<&'a str>,
    },
    #[cfg(windows)]
    ExtensionInstallState {
        busy: bool,
    },
    #[cfg(windows)]
    ExtensionInstallPrompt {
        info: &'a crate::app::extensions::store::Info,
    },
    #[cfg(windows)]
    Extensions {
        items: &'a [crate::app::extensions::Entry],
        error: Option<&'a str>,
    },
}

impl ToUi<'_> {
    /// Общее для всех окон — настройки, закладки, загрузки, WARP, блокировка рекламы,
    /// расширения: уходит в интерфейс каждого окна. Остальное — окну, откуда пришла
    /// команда или чья это вкладка.
    pub fn is_global(&self) -> bool {
        match self {
            Self::Settings { .. }
            | Self::Bookmarks { .. }
            | Self::NoSleepSites { .. }
            | Self::System { .. }
            | Self::Imported { .. }
            | Self::Installed { .. }
            | Self::Downloads { .. }
            | Self::DownloadProgress { .. }
            | Self::Update(_)
            | Self::Adblock(_)
            | Self::Blocked { .. }
            | Self::Proxy(_)
            | Self::Translate(_)
            | Self::Permissions { .. }
            | Self::AiLook(_)
            | Self::Answers { .. } => true,
            Self::PasswordState { global, .. } => *global,
            #[cfg(windows)]
            Self::Extensions { .. } | Self::ExtensionInstallState { .. } => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_passwords_never_reach_debug_output() {
        for raw in [
            r#"{"cmd":"password_unlock","request":1,"master":"hunter2 master","confirmation":"hunter2 master"}"#,
            r#"{"cmd":"password_fill_unlock","id":1,"master":"hunter2 master"}"#,
            r#"{"cmd":"password_offer_save","id":1,"master":"hunter2 master","confirmation":"hunter2 master"}"#,
            r#"{"cmd":"password_export","request":1,"container":"c","master":"hunter2 master"}"#,
            r#"{"cmd":"password_save","request":1,"draft":{"id":null,"container":"c","origin":"https://a.example","username":"u","password":"hunter2 master","note":"hunter2 master"}}"#,
        ] {
            let Ok(cmd) = parse(raw) else {
                panic!("не разобрано: {raw}");
            };
            let shown = format!("{cmd:?}");
            assert!(!shown.contains("hunter2"), "{shown}");
        }
        // Источник импорта — короткое слово.
        assert!(
            parse(r#"{"cmd":"password_import","request":1,"container":"c","source":"chrome"}"#)
                .is_ok()
        );
        let long = format!(
            r#"{{"cmd":"password_import","request":1,"container":"c","source":"{}"}}"#,
            "x".repeat(17)
        );
        assert!(parse(&long).is_err());
    }

    #[test]
    fn image_search_only_accepts_bounded_jpeg_data() {
        let request = |jpeg: &str| {
            serde_json::json!({"cmd":"image_search","query":"кот","jpeg":jpeg}).to_string()
        };
        assert!(parse(&request("/9j/2Q==")).is_ok());
        for bad in [
            "",
            "http://example.org",
            "/9j/<script>",
            "/9j/!",
            "data:image/jpeg;base64,/9j/",
        ] {
            assert!(parse(&request(bad)).is_err());
        }
        assert!(parse(&request(&format!("/9j/{}", "A".repeat(240 * 1024)))).is_err());
    }

    #[test]
    fn parses_bookmark_commands() {
        assert!(matches!(
            parse(r#"{"cmd":"bookmark_open","url":"https://a.example/"}"#),
            Ok(UiCmd::BookmarkOpen {
                how: OpenHow::Here,
                ..
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"bookmark_open","url":"https://a.example/","how":"background"}"#),
            Ok(UiCmd::BookmarkOpen {
                how: OpenHow::Background,
                ..
            })
        ));
        assert!(parse(r#"{"cmd":"bookmark_open","url":"x","how":"window"}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"bookmark_remove","url":"https://a.example/"}"#),
            Ok(UiCmd::BookmarkRemove { .. })
        ));
        let long = format!(
            r#"{{"cmd":"bookmark_remove","url":"{}"}}"#,
            "a".repeat(MAX_INPUT + 1)
        );
        assert!(parse(&long).is_err());
        use crate::storage::bookmarks::ItemRef;
        let moved = parse(
            r#"{"cmd":"bookmark_move","what":{"kind":"bookmark","i":2,"url":"https://a.example/"},"to":["Панель закладок","Rust"],"before":{"kind":"folder","path":["Панель закладок","Rust","Web"]}}"#,
        );
        assert!(matches!(
            moved,
            Ok(UiCmd::BookmarkMove {
                what: ItemRef::Bookmark { i: 2, .. },
                before: Some(ItemRef::Folder { .. }),
                ..
            })
        ));
        assert!(matches!(
            parse(
                r#"{"cmd":"bookmark_move","what":{"kind":"folder","path":["Панель закладок","A"]},"to":[]}"#
            ),
            Ok(UiCmd::BookmarkMove { before: None, .. })
        ));
        assert!(parse(r#"{"cmd":"bookmark_move","what":{"kind":"tab","id":1},"to":[]}"#).is_err());
        let deep = format!(
            r#"{{"cmd":"bookmark_move","what":{{"kind":"folder","path":["A"]}},"to":[{}]}}"#,
            [r#""a""#; 300].join(",")
        );
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn parses_import() {
        let cmd = parse(r#"{"cmd":"import","browser":"opera_gx"}"#);
        assert!(matches!(
            cmd,
            Ok(UiCmd::Import {
                browser: crate::storage::import::Browser::OperaGx
            })
        ));
        assert!(parse(r#"{"cmd":"import","browser":"netscape"}"#).is_err());
        assert!(parse(r#"{"cmd":"import_chrome"}"#).is_err());
    }

    #[test]
    fn parses_navigate() {
        let cmd = parse(r#"{"cmd":"navigate","input":"rust"}"#);
        assert!(matches!(cmd, Ok(UiCmd::Navigate { input }) if input == "rust"));
    }

    #[test]
    fn rejects_unknown_and_bad_values() {
        assert!(parse(r#"{"cmd":"rm_rf"}"#).is_err());
        // Путь к файлу интерфейс передать не может — только номер загрузки.
        assert!(parse(r#"{"cmd":"download_open","path":"C:\Windows"}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"download_open","id":3}"#),
            Ok(UiCmd::DownloadOpen { id: 3 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"download_drag","id":4}"#),
            Ok(UiCmd::DownloadDrag { id: 4 })
        ));
        assert!(parse(r#"{"cmd":"download_drag","path":"C:\\Windows\\win.ini"}"#).is_err());
        // Откуда качать обновление, решает Rust: у команды нет полей.
        assert!(matches!(
            parse(r#"{"cmd":"update_install"}"#),
            Ok(UiCmd::UpdateInstall)
        ));
        assert!(matches!(
            parse(r#"{"cmd":"update_notes","which":"next"}"#),
            Ok(UiCmd::UpdateNotes {
                which: crate::update::NotesWhich::Next
            })
        ));
        assert!(parse(r#"{"cmd":"update_notes","which":"https://example.com"}"#).is_err());
        assert!(
            parse(r#"{"cmd":"layout","content":{"x":0,"y":0,"w":-5,"h":10},"ai":null}"#).is_err()
        );
        assert!(parse(r##"{"cmd":"theme_colors","window":"red","page":"#000000"}"##).is_err());
        let huge = format!(
            r#"{{"cmd":"navigate","input":"{}"}}"#,
            "a".repeat(MAX_INPUT + 1)
        );
        assert!(parse(&huge).is_err());
    }

    #[test]
    fn settings_tab_messages() {
        assert!(matches!(
            parse(r#"{"cmd":"open_settings"}"#),
            Ok(UiCmd::OpenSettings)
        ));
        assert!(matches!(
            parse(r#"{"cmd":"settings_left"}"#),
            Ok(UiCmd::SettingsLeft)
        ));
        let out = serde_json::to_string(&ToUi::SettingsLeave).unwrap_or_default();
        assert_eq!(out, r#"{"type":"settings_leave"}"#);
    }

    #[test]
    fn parses_task_manager_commands() {
        assert!(matches!(
            parse(r#"{"cmd":"open_tasks"}"#),
            Ok(UiCmd::OpenTasks)
        ));
        assert!(matches!(parse(r#"{"cmd":"tasks"}"#), Ok(UiCmd::Tasks)));
        assert!(matches!(
            parse(r#"{"cmd":"tasks_sleep","id":4}"#),
            Ok(UiCmd::TasksSleep { id: 4 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"tasks_sleep_all"}"#),
            Ok(UiCmd::TasksSleepAll)
        ));
        assert!(parse(r#"{"cmd":"tasks_sleep"}"#).is_err());
        assert!(parse(r#"{"cmd":"tasks_sleep","id":-1}"#).is_err());
    }

    #[test]
    fn task_manager_view_serializes() {
        use crate::taskman::{Part, PartUse, TabUse, Usage, View};
        let usage = Usage {
            memory: 5 << 20,
            cpu: 1.5,
            procs: 2,
        };
        let view = View {
            per_tab: true,
            tabs: vec![TabUse {
                id: 3,
                usage,
                shared: false,
            }],
            parts: vec![PartUse {
                part: Part::Gpu,
                usage,
            }],
            total: usage,
            cpu_ready: true,
            ram_total: 16 << 30,
            ram_free: 8 << 30,
            cpus: 8,
        };
        let json = serde_json::to_string(&ToUi::Tasks(view)).unwrap_or_default();
        assert!(json.starts_with(r#"{"type":"tasks","per_tab":true,"tabs":[{"id":3,"memory":5242880,"cpu":1.5,"procs":2,"shared":false}],"parts":[{"part":"gpu","memory""#), "{json}");
        assert!(json.contains(r#""cpus":8"#));
    }

    #[test]
    fn parses_downloads_page_commands() {
        use crate::downloads::Prune;
        assert!(matches!(
            parse(r#"{"cmd":"download_pause","id":9,"paused":true}"#),
            Ok(UiCmd::DownloadPause {
                id: 9,
                paused: true
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"download_pause","id":9,"paused":false}"#),
            Ok(UiCmd::DownloadPause {
                id: 9,
                paused: false
            })
        ));
        assert!(parse(r#"{"cmd":"download_pause","id":9}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"open_downloads"}"#),
            Ok(UiCmd::OpenDownloads)
        ));
        assert!(matches!(
            parse(r#"{"cmd":"downloads_list"}"#),
            Ok(UiCmd::DownloadsList)
        ));
        assert!(matches!(
            parse(r#"{"cmd":"downloads_remove","ids":[3,4]}"#),
            Ok(UiCmd::DownloadsRemove { ids }) if ids == [3, 4]
        ));
        assert!(matches!(
            parse(r#"{"cmd":"downloads_trash","ids":[7]}"#),
            Ok(UiCmd::DownloadsTrash { ids }) if ids == [7]
        ));
        assert!(matches!(
            parse(r#"{"cmd":"download_retry","id":9}"#),
            Ok(UiCmd::DownloadRetry { id: 9 })
        ));
        for (what, want) in [
            ("done", Prune::Done),
            ("failed", Prune::Failed),
            ("missing", Prune::Missing),
            ("all", Prune::All),
        ] {
            let raw = format!(r#"{{"cmd":"downloads_prune","what":"{what}"}}"#);
            assert!(matches!(parse(&raw), Ok(UiCmd::DownloadsPrune { what }) if what == want));
        }
        // Пути страница не присылает: только номера, и не пустой и не бесконечный список.
        assert!(parse(r#"{"cmd":"downloads_trash","path":"C:\\Windows"}"#).is_err());
        assert!(parse(r#"{"cmd":"downloads_trash","ids":["C:\\Windows"]}"#).is_err());
        assert!(parse(r#"{"cmd":"downloads_trash","ids":[]}"#).is_err());
        assert!(parse(r#"{"cmd":"downloads_remove","ids":[]}"#).is_err());
        let many = format!(
            r#"{{"cmd":"downloads_remove","ids":[{}]}}"#,
            vec!["1"; crate::downloads::MAX_ITEMS + 1].join(",")
        );
        assert!(parse(&many).is_err());
        assert!(parse(r#"{"cmd":"download_retry","url":"https://a.example/"}"#).is_err());
        assert!(parse(r#"{"cmd":"downloads_prune","what":"everything"}"#).is_err());
        assert!(parse(r#"{"cmd":"downloads_prune"}"#).is_err());
        let out = serde_json::to_string(&ToUi::DownloadsTrashed {
            moved: 2,
            failed: 1,
        })
        .unwrap_or_default();
        assert_eq!(out, r#"{"type":"downloads_trashed","moved":2,"failed":1}"#);
    }

    #[test]
    fn parses_history_page_commands() {
        assert!(matches!(
            parse(r#"{"cmd":"open_history"}"#),
            Ok(UiCmd::OpenHistory { own: false })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"open_history","own":true}"#),
            Ok(UiCmd::OpenHistory { own: true })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"history","q":"wry","offset":200,"limit":200}"#),
            Ok(UiCmd::History { q, offset: 200, limit: 200 }) if q == "wry"
        ));
        // Без запроса и сдвига — первая страница всей истории.
        assert!(matches!(
            parse(r#"{"cmd":"history","limit":50}"#),
            Ok(UiCmd::History {
                offset: 0,
                limit: 50,
                ..
            })
        ));
        // Всю историю разом не отдаём: страница — от 1 до MAX_HISTORY_PAGE записей.
        assert!(parse(r#"{"cmd":"history","limit":0}"#).is_err());
        assert!(parse(r#"{"cmd":"history","limit":5000}"#).is_err());
        assert!(parse(r#"{"cmd":"history","offset":-1,"limit":10}"#).is_err());
        assert!(parse(r#"{"cmd":"history"}"#).is_err());
        let long = format!(
            r#"{{"cmd":"history","q":"{}","limit":10}}"#,
            "a".repeat(3000)
        );
        assert!(parse(&long).is_err());

        assert!(matches!(
            parse(r#"{"cmd":"history_open","url":"https://a.example/","background":true}"#),
            Ok(UiCmd::HistoryOpen { url, background: true }) if url == "https://a.example/"
        ));
        assert!(matches!(
            parse(r#"{"cmd":"history_open","url":"https://a.example/"}"#),
            Ok(UiCmd::HistoryOpen {
                background: false,
                ..
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"history_delete","url":"https://a.example/"}"#),
            Ok(UiCmd::HistoryDelete { url }) if url == "https://a.example/"
        ));
        assert!(parse(r#"{"cmd":"history_delete"}"#).is_err());
        let huge = format!(
            r#"{{"cmd":"history_delete","url":"https://a.example/{}"}}"#,
            "a".repeat(MAX_INPUT)
        );
        assert!(parse(&huge).is_err());

        assert!(matches!(
            parse(r#"{"cmd":"history_clear","since":0}"#),
            Ok(UiCmd::HistoryClear { since: 0 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"history_count","since":1764100000}"#),
            Ok(UiCmd::HistoryCount {
                since: 1_764_100_000
            })
        ));
        // Срок — только число секунд: ни строки, ни дроби, ни «всё» без поля.
        assert!(parse(r#"{"cmd":"history_clear","since":"all"}"#).is_err());
        assert!(parse(r#"{"cmd":"history_clear","since":1.5}"#).is_err());
        assert!(parse(r#"{"cmd":"history_clear"}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"hotkey","action":"history"}"#),
            Ok(UiCmd::Hotkey { action }) if crate::ui::hotkeys::Hotkey::parse(&action).is_some()
        ));

        let entry = crate::storage::history::Entry {
            url: "https://a.example/".into(),
            title: "A".into(),
            visits: 2,
            last: 100,
        };
        let out = serde_json::to_string(&ToUi::History {
            q: "a",
            offset: 0,
            items: vec![&entry],
            found: 1,
            more: false,
            total: 3,
        })
        .unwrap_or_default();
        assert_eq!(
            out,
            r#"{"type":"history","q":"a","offset":0,"items":[{"url":"https://a.example/","title":"A","visits":2,"last":100}],"found":1,"more":false,"total":3}"#
        );
        let out =
            serde_json::to_string(&ToUi::HistoryCount { since: 5, count: 2 }).unwrap_or_default();
        assert_eq!(out, r#"{"type":"history_count","since":5,"count":2}"#);
    }

    #[test]
    fn parses_pin_site() {
        assert!(matches!(
            parse(r#"{"cmd":"pin_site","url":"vk.com"}"#),
            Ok(UiCmd::PinSite { url, title, at: None, replace: None })
                if url == "vk.com" && title.is_empty()
        ));
        assert!(matches!(
            parse(r#"{"cmd":"pin_site","url":"https://vk.com","title":"ВК","at":2,"replace":"https://vk.ru"}"#),
            Ok(UiCmd::PinSite { title, at: Some(2), replace: Some(old), .. })
                if title == "ВК" && old == "https://vk.ru"
        ));
        assert!(matches!(
            parse(r#"{"cmd":"unpin_site","url":"https://vk.com"}"#),
            Ok(UiCmd::UnpinSite { url }) if url == "https://vk.com"
        ));
        assert!(parse(r#"{"cmd":"pin_site"}"#).is_err());
        assert!(parse(r#"{"cmd":"pin_site","url":"vk.com","at":-1}"#).is_err());
        let long = format!(
            r#"{{"cmd":"pin_site","url":"vk.com","title":"{}"}}"#,
            "a".repeat(2000)
        );
        assert!(parse(&long).is_err());
        let long = format!(r#"{{"cmd":"unpin_site","url":"{}"}}"#, "a".repeat(3000));
        assert!(parse(&long).is_err());
    }

    #[test]
    fn parses_hide_site() {
        assert!(matches!(
            parse(r#"{"cmd":"hide_site","url":"https://github.com","hidden":true}"#),
            Ok(UiCmd::HideSite { url, hidden: true }) if url == "https://github.com"
        ));
        assert!(parse(r#"{"cmd":"hide_site","url":"https://github.com"}"#).is_err());
        let long = format!(
            r#"{{"cmd":"hide_site","url":"{}","hidden":true}}"#,
            "a".repeat(3000)
        );
        assert!(parse(&long).is_err());
    }

    #[test]
    fn parses_toggle_no_sleep() {
        assert!(matches!(
            parse(r#"{"cmd":"toggle_no_sleep","id":7}"#),
            Ok(UiCmd::ToggleNoSleep { id: 7 })
        ));
        assert!(parse(r#"{"cmd":"toggle_no_sleep"}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"toggle_site_no_sleep","id":7}"#),
            Ok(UiCmd::ToggleSiteNoSleep { id: 7 })
        ));
        assert!(parse(r#"{"cmd":"toggle_site_no_sleep"}"#).is_err());
    }

    #[test]
    fn no_sleep_sites_setting_is_optional() {
        let sites = |extra: &str| match parse(&format!(
            r#"{{"cmd":"save_settings","settings":{{"appearance":{{}},"double_search":true,"proxy":"","sleep_minutes":5,"live_tabs":3{extra}}}}}"#
        )) {
            Ok(UiCmd::SaveSettings { settings }) => Some(settings.no_sleep_sites),
            _ => None,
        };
        assert_eq!(sites(""), Some(None));
        assert_eq!(
            sites(r#","no_sleep_sites":["youtube.com"]"#),
            Some(Some(vec!["youtube.com".to_string()]))
        );
        // Не список — сохраняется всё остальное, а сайты не трогаются.
        assert_eq!(sites(r#","no_sleep_sites":"youtube.com""#), Some(None));
    }

    #[test]
    fn parses_media() {
        use crate::tabs::media::Action;
        assert!(matches!(
            parse(r#"{"cmd":"media","id":3}"#),
            Ok(UiCmd::Media {
                id: 3,
                action: None
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"media","id":3,"action":"next"}"#),
            Ok(UiCmd::Media {
                action: Some(Action::Next),
                ..
            })
        ));
        // Только известные кнопки.
        assert!(parse(r#"{"cmd":"media","id":3,"action":"eval"}"#).is_err());
        assert!(parse(r#"{"cmd":"media"}"#).is_err());
    }

    #[test]
    fn parses_island_dock() {
        assert!(matches!(
            parse(r#"{"cmd":"island_dock","dock":{"cx":960,"top":30,"width":400}}"#),
            Ok(UiCmd::IslandDock { dock: Some(_) })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"island_dock"}"#),
            Ok(UiCmd::IslandDock { dock: None })
        ));
        // Ширина видео в разумных пределах, координаты — числа.
        assert!(parse(r#"{"cmd":"island_dock","dock":{"cx":960,"top":30,"width":5}}"#).is_err());
        assert!(parse(r#"{"cmd":"island_dock","dock":{"cx":-5,"top":30,"width":400}}"#).is_err());
        // Карточка в боковой панели: верх чёлки не у края окна, но не ниже острова.
        assert!(matches!(
            parse(
                r#"{"cmd":"island_dock","dock":{"cx":120,"top":120,"width":228,"notch_top":86}}"#
            ),
            Ok(UiCmd::IslandDock { dock: Some(_) })
        ));
        assert!(
            parse(r#"{"cmd":"island_dock","dock":{"cx":120,"top":80,"width":228,"notch_top":86}}"#)
                .is_err()
        );
        // Ширина чёлки без видео и скорость анимаций; без них — как раньше (скорость 1).
        match parse(
            r#"{"cmd":"island_dock","dock":{"cx":960,"top":22,"width":400,"from":240,"speed":0}}"#,
        ) {
            Ok(UiCmd::IslandDock { dock: Some(d) }) => assert_eq!((d.from, d.speed), (240.0, 0.0)),
            other => panic!("{other:?}"),
        }
        match parse(r#"{"cmd":"island_dock","dock":{"cx":960,"top":22,"width":400}}"#) {
            Ok(UiCmd::IslandDock { dock: Some(d) }) => assert_eq!((d.from, d.speed), (0.0, 1.0)),
            other => panic!("{other:?}"),
        }
        assert!(
            parse(r#"{"cmd":"island_dock","dock":{"cx":960,"top":22,"width":400,"speed":9}}"#)
                .is_err()
        );
        assert!(
            parse(r#"{"cmd":"island_dock","dock":{"cx":960,"top":22,"width":400,"from":-1}}"#)
                .is_err()
        );
    }

    #[test]
    fn parses_set_volume() {
        assert!(matches!(
            parse(r#"{"cmd":"set_volume","id":4,"volume":35}"#),
            Ok(UiCmd::SetVolume { id: 4, volume: 35 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"set_volume","id":4,"volume":0}"#),
            Ok(UiCmd::SetVolume { volume: 0, .. })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"set_volume","id":4,"volume":100}"#),
            Ok(UiCmd::SetVolume { volume: 100, .. })
        ));
        // Громче 100 % не бывает; дробь, минус, строка и пропуск — ошибка.
        assert!(parse(r#"{"cmd":"set_volume","id":4,"volume":101}"#).is_err());
        assert!(parse(r#"{"cmd":"set_volume","id":4,"volume":300}"#).is_err());
        assert!(parse(r#"{"cmd":"set_volume","id":4,"volume":50.5}"#).is_err());
        assert!(parse(r#"{"cmd":"set_volume","id":4,"volume":-5}"#).is_err());
        assert!(parse(r#"{"cmd":"set_volume","id":4,"volume":"50"}"#).is_err());
        assert!(parse(r#"{"cmd":"set_volume","id":4}"#).is_err());
        assert!(parse(r#"{"cmd":"set_volume","volume":50}"#).is_err());
    }

    #[test]
    fn tab_menu_commands_take_only_an_id() {
        assert!(matches!(
            parse(r#"{"cmd":"reload_tab","id":1}"#),
            Ok(UiCmd::ReloadTab { id: 1 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"duplicate_tab","id":2}"#),
            Ok(UiCmd::DuplicateTab { id: 2 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"toggle_mute","id":3}"#),
            Ok(UiCmd::ToggleMute { id: 3 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"close_other_tabs","id":4}"#),
            Ok(UiCmd::CloseOtherTabs { id: 4 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"close_tabs_right","id":5}"#),
            Ok(UiCmd::CloseTabsRight { id: 5 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"pin_tab","id":6,"pinned":true}"#),
            Ok(UiCmd::PinTab {
                id: 6,
                pinned: true
            })
        ));
        assert!(parse(r#"{"cmd":"pin_tab","id":6}"#).is_err());
        // Без номера, с чужим номером вместо числа или с адресом — отказ.
        assert!(parse(r#"{"cmd":"toggle_mute"}"#).is_err());
        assert!(parse(r#"{"cmd":"close_tabs_right","id":-1}"#).is_err());
        assert!(parse(r#"{"cmd":"duplicate_tab","id":"7"}"#).is_err());
        assert!(parse(r#"{"cmd":"reload_tab","url":"view-source:https://a/"}"#).is_err());
        // Действия страницы из интерфейса — только известные имена сочетаний.
        assert!(matches!(
            parse(r#"{"cmd":"hotkey","action":"view_source"}"#),
            Ok(UiCmd::Hotkey { action }) if crate::ui::hotkeys::Hotkey::parse(&action).is_some()
        ));
    }

    #[test]
    fn parses_split_commands() {
        assert!(matches!(
            parse(r#"{"cmd":"split_tab","id":3}"#),
            Ok(UiCmd::SplitTab { id: 3 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"split_new","id":3}"#),
            Ok(UiCmd::SplitNew { id: 3 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"unsplit","id":4}"#),
            Ok(UiCmd::Unsplit { id: 4 })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"split_swap","id":4}"#),
            Ok(UiCmd::SplitSwap { id: 4 })
        ));
        // Доля без `done` — разделитель ещё тянут.
        assert!(matches!(
            parse(r#"{"cmd":"split_ratio","ratio":0.25}"#),
            Ok(UiCmd::SplitRatio { done: false, .. })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"split_ratio","ratio":0.5,"done":true}"#),
            Ok(UiCmd::SplitRatio { done: true, .. })
        ));
        // Доля — только от 0 до 1; без номера вкладки пункты меню не работают.
        assert!(parse(r#"{"cmd":"split_ratio","ratio":1.5}"#).is_err());
        assert!(parse(r#"{"cmd":"split_ratio","ratio":-0.1}"#).is_err());
        assert!(parse(r#"{"cmd":"split_ratio"}"#).is_err());
        assert!(parse(r#"{"cmd":"split_tab"}"#).is_err());
        assert!(parse(r#"{"cmd":"unsplit","id":"4"}"#).is_err());
    }

    #[test]
    fn parses_tab_group_commands() {
        // Без группы — в новую, с группой — в неё.
        assert!(matches!(
            parse(r#"{"cmd":"group_tab","id":3}"#),
            Ok(UiCmd::GroupTab { id: 3, group: None })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"group_tab","id":3,"group":2}"#),
            Ok(UiCmd::GroupTab {
                id: 3,
                group: Some(2)
            })
        ));
        // Перетаскивание старого интерфейса — без группы, как раньше.
        assert!(matches!(
            parse(r#"{"cmd":"move_tab","id":3,"to":1}"#),
            Ok(UiCmd::MoveTab {
                id: 3,
                to: 1,
                group: None
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"edit_group","id":2,"name":"Чтение","color":"pink"}"#),
            Ok(UiCmd::EditGroup { id: 2, name: Some(n), color: Some(c) }) if n == "Чтение" && c == "pink"
        ));
        assert!(matches!(
            parse(r#"{"cmd":"collapse_group","id":2,"collapsed":true}"#),
            Ok(UiCmd::CollapseGroup {
                id: 2,
                collapsed: true
            })
        ));
        // Цвет — только из своих, название — не длиннее разумного.
        assert!(parse(r##"{"cmd":"edit_group","id":2,"color":"#ff0000"}"##).is_err());
        let long = format!(
            r#"{{"cmd":"edit_group","id":2,"name":"{}"}}"#,
            "я".repeat(200)
        );
        assert!(parse(&long).is_err());
        assert!(parse(r#"{"cmd":"collapse_group","id":2}"#).is_err());
        assert!(parse(r#"{"cmd":"close_group","id":"2"}"#).is_err());
    }

    #[test]
    fn parses_space_commands() {
        assert!(matches!(
            parse(r#"{"cmd":"new_space"}"#),
            Ok(UiCmd::NewSpace)
        ));
        assert!(matches!(
            parse(r#"{"cmd":"switch_space","id":4}"#),
            Ok(UiCmd::SwitchSpace { id: 4 })
        ));
        // Без пространства — в новое, с пространством — в него.
        assert!(matches!(
            parse(r#"{"cmd":"space_tab","id":3}"#),
            Ok(UiCmd::SpaceTab { id: 3, space: None })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"space_tab","id":3,"space":2}"#),
            Ok(UiCmd::SpaceTab {
                id: 3,
                space: Some(2)
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"edit_space","id":2,"name":"Работа","icon":"💼","color":"green"}"#),
            Ok(UiCmd::EditSpace { id: 2, name: Some(n), icon: Some(i), color: Some(c) })
                if n == "Работа" && i == "💼" && c == "green"
        ));
        // Значок можно убрать пустой строкой.
        assert!(matches!(
            parse(r#"{"cmd":"edit_space","id":2,"icon":""}"#),
            Ok(UiCmd::EditSpace { icon: Some(i), name: None, color: None, .. }) if i.is_empty()
        ));
        // Значок — короткий и без пробелов, цвет — только из своих.
        assert!(parse(r#"{"cmd":"edit_space","id":2,"icon":"<img src=x>"}"#).is_err());
        assert!(parse(r##"{"cmd":"edit_space","id":2,"color":"#ff0000"}"##).is_err());
        let long = format!(
            r#"{{"cmd":"edit_space","id":2,"name":"{}"}}"#,
            "я".repeat(200)
        );
        assert!(parse(&long).is_err());
        assert!(parse(r#"{"cmd":"delete_space","id":"2"}"#).is_err());
    }

    #[test]
    fn translate_prefs_are_checked() {
        let ok =
            r#"{"cmd":"translate_prefs","prefs":{"to":"de","always":["en","fr"],"offer":false}}"#;
        assert!(matches!(parse(ok), Ok(UiCmd::TranslatePrefs { prefs }) if prefs.to == "de"));
        // Язык перевода — только из списка, коды — без мусора.
        let bad_to = r#"{"cmd":"translate_prefs","prefs":{"to":"xx","always":[],"offer":true}}"#;
        assert!(parse(bad_to).is_err());
        let bad_code =
            r#"{"cmd":"translate_prefs","prefs":{"to":"ru","always":["en\"><img>"],"offer":true}}"#;
        assert!(parse(bad_code).is_err());
        // Что и куда переводить, интерфейс не передаёт: только «переведи активную».
        assert!(matches!(
            parse(r#"{"cmd":"translate"}"#),
            Ok(UiCmd::Translate)
        ));
    }

    #[test]
    fn parses_search_settings() {
        use crate::tabs::omnibox::Engine;
        let save = |extra: &str| {
            parse(&format!(
                r#"{{"cmd":"save_settings","settings":{{"appearance":{{}},"double_search":true,"proxy":"","sleep_minutes":5,"live_tabs":3{extra}}}}}"#
            ))
        };
        let engine = |extra: &str| match save(extra) {
            Ok(UiCmd::SaveSettings { settings }) => Some(settings.search_engine),
            _ => None,
        };
        assert_eq!(engine(r#","search_engine":"bing""#), Some(Engine::Bing));
        // Старый интерфейс без поля и незнакомая система — DuckDuckGo.
        assert_eq!(engine(""), Some(Engine::DuckDuckGo));
        assert_eq!(
            engine(r#","search_engine":"altavista""#),
            Some(Engine::DuckDuckGo)
        );
        let long = format!(
            r#","search_engine":"custom","search_custom":"https://a.b/?q=%s{}""#,
            "x".repeat(crate::tabs::omnibox::MAX_TEMPLATE)
        );
        assert!(save(&long).is_err());
    }

    #[test]
    fn parses_zoom_commands() {
        use crate::tabs::zoom::Zoom;
        assert!(matches!(
            parse(r#"{"cmd":"zoom","step":"in"}"#),
            Ok(UiCmd::Zoom { step: Zoom::In })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"zoom","step":"reset"}"#),
            Ok(UiCmd::Zoom { step: Zoom::Reset })
        ));
        // Масштаб задаёт только Rust: число вместо ступени — отказ.
        assert!(parse(r#"{"cmd":"zoom","step":"5"}"#).is_err());
        assert!(parse(r#"{"cmd":"zoom","level":5}"#).is_err());
        let bubble =
            parse(r#"{"cmd":"zoom_bubble","rect":{"x":600,"y":44,"w":220,"h":46},"radius":12}"#);
        assert!(
            matches!(bubble, Ok(UiCmd::ZoomBubble { rect: Some(r), radius }) if r.w == 220.0 && radius == 12.0)
        );
        assert!(matches!(
            parse(r#"{"cmd":"zoom_bubble","rect":null}"#),
            Ok(UiCmd::ZoomBubble { rect: None, .. })
        ));
        assert!(
            parse(r#"{"cmd":"zoom_bubble","rect":{"x":0,"y":0,"w":-1,"h":4},"radius":12}"#)
                .is_err()
        );
        assert!(parse(r#"{"cmd":"zoom_bubble","rect":null,"radius":1000}"#).is_err());
        let holes = parse(
            r#"{"cmd":"popup_holes","holes":[{"x":120,"y":40,"w":460,"h":300,"radius":10}]}"#,
        );
        assert!(
            matches!(holes, Ok(UiCmd::PopupHoles { holes }) if holes.len() == 1 && holes[0].w == 460.0)
        );
        assert!(matches!(
            parse(r#"{"cmd":"popup_holes","holes":[]}"#),
            Ok(UiCmd::PopupHoles { holes }) if holes.is_empty()
        ));
        assert!(
            parse(r#"{"cmd":"popup_holes","holes":[{"x":0,"y":0,"w":-5,"h":4,"radius":0}]}"#)
                .is_err()
        );
        assert!(
            parse(r#"{"cmd":"popup_holes","holes":[{"x":0,"y":0,"w":5,"h":4,"radius":99}]}"#)
                .is_err()
        );
        let many = [r#"{"x":0,"y":0,"w":1,"h":1}"#; 9].join(",");
        assert!(parse(&format!(r#"{{"cmd":"popup_holes","holes":[{many}]}}"#)).is_err());
        let out = serde_json::to_string(&ToUi::Zoom { id: 3, zoom: 125 }).unwrap_or_default();
        assert_eq!(out, r#"{"type":"zoom","id":3,"zoom":125}"#);
    }

    #[test]
    fn parses_permission_commands() {
        use crate::storage::permissions::{Decision, Perm};
        assert!(matches!(
            parse(r#"{"cmd":"permission","id":7,"answer":"once"}"#),
            Ok(UiCmd::Permission {
                id: 7,
                answer: PermAnswer::Once
            })
        ));
        assert!(parse(r#"{"cmd":"permission","id":7,"answer":"maybe"}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"site_permission","site":"https://meet.example.com","kind":"camera","decision":"block"}"#),
            Ok(UiCmd::SitePermission {
                site,
                kind: Perm::Camera,
                decision: Some(Decision::Block)
            }) if site == "https://meet.example.com"
        ));
        assert!(matches!(
            parse(
                r#"{"cmd":"site_permission","site":"https://a.example","kind":"camera","decision":null}"#
            ),
            Ok(UiCmd::SitePermission { decision: None, .. })
        ));
        // Не origin, показ экрана, неизвестный вид или решение — отказ.
        for bad in [
            r#"{"cmd":"site_permission","site":"javascript:1","kind":"camera","decision":"allow"}"#,
            r#"{"cmd":"site_permission","site":"https://a.example/x","kind":"camera","decision":"allow"}"#,
            r#"{"cmd":"site_permission","site":"https://a.example","kind":"screen","decision":"allow"}"#,
            r#"{"cmd":"site_permission","site":"https://a.example","kind":"teleport","decision":"allow"}"#,
            r#"{"cmd":"site_permission","site":"https://a.example","kind":"camera","decision":"maybe"}"#,
            r#"{"cmd":"permission_default","kind":"screen","block":true}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(matches!(
            parse(r#"{"cmd":"permission_default","kind":"notifications","block":true}"#),
            Ok(UiCmd::PermissionDefault {
                kind: Perm::Notifications,
                block: true
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"forget_app_link","site":"https://a.example","scheme":"tg"}"#),
            Ok(UiCmd::ForgetAppLink { .. })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"forget_site","site":"https://a.example"}"#),
            Ok(UiCmd::ForgetSite { .. })
        ));
    }

    #[test]
    fn parses_app_link_answer() {
        assert!(matches!(
            parse(r#"{"cmd":"app_link","id":4,"open":true,"always":true}"#),
            Ok(UiCmd::AppLink {
                id: 4,
                open: true,
                always: true
            })
        ));
        assert!(matches!(
            parse(r#"{"cmd":"app_link","id":4,"open":false}"#),
            Ok(UiCmd::AppLink { always: false, .. })
        ));
        assert!(parse(r#"{"cmd":"app_link","open":true}"#).is_err());
    }

    #[test]
    fn parses_bug_report() {
        assert!(matches!(
            parse(r#"{"cmd":"report","text":"вкладка не грузится","log":true}"#),
            Ok(UiCmd::Report { text, log: true, files }) if text == "вкладка не грузится" && files.is_empty()
        ));
        assert!(matches!(
            parse(r#"{"cmd":"report_info"}"#),
            Ok(UiCmd::ReportInfo)
        ));
        // Журнал читает Rust: интерфейс передаёт только «приложить или нет».
        assert!(parse(r#"{"cmd":"report","text":"x"}"#).is_err());
        assert!(parse(r#"{"cmd":"report","text":"x","log":"C:\\axiom.log"}"#).is_err());
        let empty = parse(r#"{"cmd":"report","text":"  \n ","log":false}"#);
        assert!(matches!(&empty, Err(e) if e.user_text() == Some("Опишите, что не работает")));
        let long = format!(
            r#"{{"cmd":"report","text":"{}","log":false}}"#,
            "a".repeat(crate::reports::MAX_USER_TEXT + 1)
        );
        assert!(matches!(parse(&long), Err(e) if e.user_text() == Some("Слишком длинный текст")));
        let out = serde_json::to_string(&ToUi::Reported { done: true }).unwrap_or_default();
        assert_eq!(out, r#"{"type":"reported","done":true}"#);
    }

    #[test]
    fn parses_report_files() {
        assert!(matches!(
            parse(r#"{"cmd":"report","text":"x","log":false,"files":[{"slot":3,"name":"снимок.png"},{"slot":0,"name":"a.mp4"}]}"#),
            Ok(UiCmd::Report { files, .. }) if files == [
                ReportAttachment { slot: 3, name: "снимок.png".into() },
                ReportAttachment { slot: 0, name: "a.mp4".into() },
            ]
        ));
        // Одно место дважды, место за пределами и путь вместо имени не проходят.
        assert!(parse(r#"{"cmd":"report","text":"x","log":false,"files":[{"slot":1,"name":"a"},{"slot":1,"name":"b"}]}"#).is_err());
        assert!(
            parse(r#"{"cmd":"report","text":"x","log":false,"files":[{"slot":64,"name":"a"}]}"#)
                .is_err()
        );
        assert!(
            parse(r#"{"cmd":"report","text":"x","log":false,"files":[{"slot":1,"path":"C:\\a"}]}"#)
                .is_err()
        );
        let many: Vec<String> = (0..=crate::reports::MAX_FILES)
            .map(|i| format!(r#"{{"slot":{i},"name":"f"}}"#))
            .collect();
        let many = format!(
            r#"{{"cmd":"report","text":"x","log":false,"files":[{}]}}"#,
            many.join(",")
        );
        assert!(parse(&many).is_err());

        assert!(matches!(
            parse(r#"{"cmd":"report_file","slot":2,"offset":0,"data":"iVBORw0KGgo="}"#),
            Ok(UiCmd::ReportFile { slot: 2, offset: 0, data }) if data == "iVBORw0KGgo="
        ));
        // Полный кусок в base64 влезает и в проверку, и в предел сообщения.
        let full = format!(
            r#"{{"cmd":"report_file","slot":63,"offset":1048576,"data":"{}"}}"#,
            "A".repeat(crate::reports::MAX_CHUNK.div_ceil(3) * 4)
        );
        assert!(parse(&full).is_ok());
        let over = format!(
            r#"{{"cmd":"report_file","slot":1,"offset":0,"data":"{}"}}"#,
            "A".repeat(crate::reports::MAX_CHUNK.div_ceil(3) * 4 + 4)
        );
        assert!(parse(&over).is_err());
        assert!(parse(r#"{"cmd":"report_file","slot":64,"offset":0,"data":""}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"report_file_drop","slot":5}"#),
            Ok(UiCmd::ReportFileDrop { slot: 5 })
        ));
        assert!(parse(r#"{"cmd":"report_file_drop","slot":99}"#).is_err());
        let out = serde_json::to_string(&ToUi::ReportFile {
            slot: 2,
            size: 10,
            error: None,
        })
        .unwrap_or_default();
        assert_eq!(
            out,
            r#"{"type":"report_file","slot":2,"size":10,"error":null}"#
        );
    }

    #[test]
    fn parses_wallpaper() {
        assert!(matches!(
            parse(r#"{"cmd":"wallpaper_chunk","offset":0,"data":"/9j/"}"#),
            Ok(UiCmd::WallpaperChunk { offset: 0, data }) if data == "/9j/"
        ));
        // Полный кусок влезает в предел сообщения, кусок больше — нет.
        let chunk = |len: usize| {
            format!(
                r#"{{"cmd":"wallpaper_chunk","offset":98304,"data":"{}"}}"#,
                "A".repeat(len)
            )
        };
        let full = crate::ui::wallpaper::MAX_CHUNK.div_ceil(3) * 4;
        assert!(parse(&chunk(full)).is_ok());
        assert!(parse(&chunk(full + 4)).is_err());
        let far = format!(
            r#"{{"cmd":"wallpaper_chunk","offset":{},"data":"AAAA"}}"#,
            crate::ui::wallpaper::MAX_BYTES + 1
        );
        assert!(parse(&far).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"wallpaper_commit"}"#),
            Ok(UiCmd::WallpaperCommit)
        ));
        assert!(matches!(
            parse(r#"{"cmd":"wallpaper_clear"}"#),
            Ok(UiCmd::WallpaperClear)
        ));
    }

    #[test]
    fn crash_reports_setting_is_optional() {
        let save = |extra: &str| match parse(&format!(
            r#"{{"cmd":"save_settings","settings":{{"appearance":{{}},"double_search":true,"proxy":"","sleep_minutes":5,"live_tabs":3{extra}}}}}"#
        )) {
            Ok(UiCmd::SaveSettings { settings }) => Some(settings.crash_reports),
            _ => None,
        };
        assert_eq!(save(""), Some(None));
        assert_eq!(save(r#","crash_reports":false"#), Some(Some(false)));
        let mut s = crate::settings::Settings::default();
        assert!(s.crash_reports, "по умолчанию включено");
        if let Ok(UiCmd::SaveSettings { settings }) = parse(
            r#"{"cmd":"save_settings","settings":{"appearance":{},"double_search":true,"proxy":"","sleep_minutes":5,"live_tabs":3,"crash_reports":false}}"#,
        ) {
            s.apply(settings);
        }
        assert!(!s.crash_reports);
    }

    #[test]
    fn usage_stats_setting_is_optional() {
        let parse_in = |extra: &str| match parse(&format!(
            r#"{{"cmd":"save_settings","settings":{{"appearance":{{}},"double_search":true,"proxy":"","sleep_minutes":5,"live_tabs":3{extra}}}}}"#
        )) {
            Ok(UiCmd::SaveSettings { settings }) => Some(settings),
            _ => None,
        };
        let mut s = crate::settings::Settings::default();
        assert!(s.usage_stats, "по умолчанию включено");
        if let Some(settings) = parse_in(r#","usage_stats":false"#) {
            s.apply(settings);
        }
        assert!(!s.usage_stats);
        // Интерфейс без переключателя поле не шлёт — выключенное так и остаётся.
        if let Some(settings) = parse_in("") {
            s.apply(settings);
        }
        assert!(!s.usage_stats);
        if let Some(settings) = parse_in(r#","usage_stats":true"#) {
            s.apply(settings);
        }
        assert!(s.usage_stats);
    }

    #[test]
    fn new_ai_chat_setting_is_optional() {
        let save = |extra: &str| match parse(&format!(
            r#"{{"cmd":"save_settings","settings":{{"appearance":{{}},"double_search":true,"proxy":"","sleep_minutes":5,"live_tabs":3{extra}}}}}"#
        )) {
            Ok(UiCmd::SaveSettings { settings }) => Some(settings.ai_new_chat),
            _ => None,
        };
        assert_eq!(save(""), Some(None));
        assert_eq!(save(r#","ai_new_chat":false"#), Some(Some(false)));
        assert_eq!(save(r#","ai_new_chat":null"#), Some(None));
        assert_eq!(save(r#","ai_new_chat":"нет""#), None);
    }

    #[test]
    fn proxy_button_and_setup() {
        assert!(matches!(
            parse(r#"{"cmd":"proxy","on":true}"#),
            Ok(UiCmd::Proxy { on: true })
        ));
        assert!(parse(r#"{"cmd":"proxy"}"#).is_err());
        assert!(matches!(
            parse(r#"{"cmd":"proxy_setup"}"#),
            Ok(UiCmd::ProxySetup)
        ));
        assert!(matches!(
            parse(r#"{"cmd":"proxy_setup_cancel"}"#),
            Ok(UiCmd::ProxySetupCancel)
        ));
        // Адреса прокси больше нет: старый интерфейс с ним всё равно сохраняет настройки.
        let save = |extra: &str| {
            parse(&format!(
                r#"{{"cmd":"save_settings","settings":{{"appearance":{{}},"double_search":true,"sleep_minutes":5,"live_tabs":3{extra}}}}}"#
            ))
        };
        assert!(matches!(
            save(r#","proxy":"socks5://a:1","ai_proxy":"""#),
            Ok(UiCmd::SaveSettings { .. })
        ));
    }

    #[test]
    fn parses_hex() {
        assert_eq!(parse_hex("#1a2B3c"), Some((0x1a, 0x2b, 0x3c, 255)));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("123456"), None);
    }
}
