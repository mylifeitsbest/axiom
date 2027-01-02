//! Состояние браузера и обработка событий главного цикла.

mod adblock;
mod agent;
mod ai_tabs;
mod app_links;
mod bookmarks_bar;
mod downloads_page;
#[cfg(windows)]
pub(crate) mod extensions;
mod history_page;
mod newtab_tiles;
pub(crate) mod passwords;
mod permissions;
mod pickers;
mod split_view;
mod tab_actions;
mod tab_groups;
mod tab_options;
mod task_manager;
mod translation;
mod waking;
mod window_icon;
mod windows;
mod workspaces;
mod zoom;

use std::{
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use tao::{
    dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize},
    event_loop::{EventLoop, EventLoopProxy, EventLoopWindowTarget},
    window::{Fullscreen, ResizeDirection, Window, WindowBuilder},
};
use url::Url;
use wry::{NewWindowResponse, RGBA, Rect, WebContext, WebView, WebViewBuilder};

use crate::net::{After, Reconf, Toggle};
use crate::{
    ai_panel::AiPanel,
    downloads::{self, DownloadEvent, Downloads, Status},
    events::{TICK, UserEvent},
    ipc::{self, DownloadView, Edge, TabView, ToUi, UiCmd, WindowAction},
    settings::Settings,
    storage::{
        Paths,
        bookmarks::Bookmarks,
        history::History,
        import::{self, Browser},
        pinned::Pinned,
        session::{Place, SavedGroup, SavedSpace, SavedTab, SavedWindow, Session},
    },
    system,
    tabs::{
        GroupId, SETTINGS, SETTINGS_TITLE, TabId, TabStore, WinId,
        fullscreen::{self, Owner},
        identity::{Agent, Referer},
        omnibox::{self, NEWTAB},
        script,
        sleep::{self, PageState, SiteToggle},
        snapshot::{self, Part, Snapshots},
        webview::{self as tab_webview, Look, TabSpec},
    },
    ui::{self, hotkeys::Hotkey},
    update::{UpdateEvent, Updater},
};

/// Дольше не ждём, пока интерфейс уберёт лист закрытых настроек.
const SETTINGS_LEAVE_LIMIT: Duration = Duration::from_secs(1);
/// Номер первого окна.
const FIRST_WIN: WinId = 1;
/// Фон окна инкогнито, пока не загрузился интерфейс: его `--bg` (см. `ui/styles.css`).
const INCOGNITO_BG: RGBA = (10, 9, 18, 255);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Exit,
}

/// Окно браузера: окно tao, его интерфейс и то, что интерфейс прислал о раскладке.
/// Поля объявлены в порядке уничтожения: интерфейс раньше окна.
pub(crate) struct Win {
    id: WinId,
    ui: WebView,
    window: Window,
    /// Окно инкогнито (см. `app/windows.rs`).
    private: bool,
    /// Область контента и панели ИИ от интерфейса (логические px).
    content: Option<Rect>,
    ai_rect: Option<Rect>,
    /// Загрузки, приветствие и другие окна поверх контента: webview временно прячутся.
    overlay: bool,
    /// Подсказки адресной строки и меню поверх контента (логические px и радиус углов):
    /// webview не прячутся, в них прорезается вырез по окну (см. `sync_holes`).
    popups: Vec<(crate::tabs::zoom::Area, f64)>,
    /// Снимок страницы на месте спрятанных webview, чтобы под окном не было пустого фона.
    snapshot: Snapshots,
    shown: bool,
    /// Что последним сообщили интерфейсу о развёрнутости окна.
    maximized: Option<bool>,
    /// Видео или страница (F11) на весь экран.
    fullscreen: fullscreen::State,
    /// Активную вкладку настроек закрыли, и интерфейс ещё плавно убирает их лист:
    /// webview под ним ждут, иначе нативная страница сразу перекрыла бы анимацию.
    settings_leaving: Option<Instant>,
    /// Где в окне чёлка островка (от интерфейса, логические px); `None` — её нет.
    island_dock: Option<ipc::IslandDock>,
    /// Где окно в обычном виде (не свёрнуто, не развёрнуто, не на весь экран): для сессии.
    place: Option<Place>,
    /// Вторая половина разделённого вида, которую `apply_layout` показал последней:
    /// пару разъединили или открыли другую вкладку — её надо спрятать.
    shown_side: std::cell::Cell<Option<TabId>>,
    /// Когда вторая половина встала на экран: новой парой или снова после окна поверх
    /// страниц, полного экрана (см. `App::on_page_focused`).
    side_since: std::cell::Cell<Option<Instant>>,
    /// Страницы окна были на экране, когда `apply_layout` раскладывал их последний раз.
    pages_shown: std::cell::Cell<bool>,
    /// Окно свёрнуто: его страницы, интерфейс и панель ИИ — в экономном режиме памяти
    /// (см. `App::sync_minimized`).
    minimized: bool,
}

/// Поля объявлены в порядке уничтожения: сначала webview, окна — последними.
pub struct App {
    tabs: TabStore,
    /// Webview вкладок, закрытых посреди загрузки. Без своего webview WebView2
    /// перестаёт сообщать о загрузке и не может её завершить, поэтому держим
    /// его скрытым, пока загрузка не закончится.
    parked: Vec<(TabId, WebView)>,
    /// Окружение вкладок инкогнито, пока открыто хоть одно окно инкогнито.
    incognito: Option<tab_webview::Incognito>,
    /// Окно, где лежит спрятанный webview окружения инкогнито.
    incognito_win: WinId,
    ai: AiPanel,
    /// Окно, в котором панель ИИ (она одна: открывают в другом окне — переезжает туда).
    ai_win: WinId,
    /// Цвета страницы Google в панели ИИ: интерфейс нового окна получает их сразу.
    ai_look: Option<crate::ai_panel::composer::Look>,
    /// Скрытый webview профиля вкладок: через него идут расширения, разрешения и
    /// история движка. Расширений нет — закрыт, чтобы не держать процесс движка
    /// (см. `App::drop_idle_extension_host`); понадобится — `App::extension_host`.
    #[cfg(windows)]
    extension_host: Option<WebView>,
    /// Последний прочитанный список расширений пуст.
    #[cfg(windows)]
    extensions_none: bool,
    /// Когда служебный webview расширений был нужен последний раз.
    #[cfg(windows)]
    extension_host_used: Instant,
    #[cfg(windows)]
    extensions_busy: bool,
    #[cfg(windows)]
    extension_install: Option<extensions::store::Package>,
    #[cfg(windows)]
    extension_folders: std::collections::HashMap<String, std::path::PathBuf>,
    /// Расширения, которым при запуске обновили прослойки в service worker: перезапустить.
    #[cfg(windows)]
    extension_restart: Vec<String>,
    #[cfg(windows)]
    extension_popup: Option<extensions::popup::Popup>,
    /// Окно, где открыто окошко расширения.
    #[cfg(windows)]
    extension_popup_win: WinId,
    /// Окно расширения закрылось потерей фокуса: чьё и когда (см. `open_extension`).
    #[cfg(windows)]
    extension_popup_blurred: Option<(String, std::time::Instant)>,
    #[cfg(windows)]
    extension_popup_token: u64,
    /// Расширение вместо страницы истории и `chrome.history` для страниц расширений.
    #[cfg(windows)]
    extension_history: extensions::history::State,
    #[cfg(windows)]
    extension_newtab: Option<String>,
    /// Окно, в котором живут служебный webview расширений и новые окна сайтов.
    #[cfg(windows)]
    host_win: WinId,
    context: WebContext,
    /// Окна браузера; пустым список не бывает: последнее окно закрывает Axiom.
    wins: Vec<Win>,
    /// Окно, ради которого обрабатывается событие: откуда пришла команда интерфейса,
    /// чья вкладка прислала событие. Ему — ответы, сообщения и новые вкладки.
    cur: WinId,
    /// Окно, где человек последним что-то делал в интерфейсе: ему — фоновые события.
    last_win: WinId,
    /// Загрузился интерфейс этого окна: общее (настройки, загрузки…) — только ему,
    /// остальные окна и так знают его.
    only: Option<WinId>,
    next_win: WinId,
    /// Окна, которые надо открыть: их создают в главном цикле (`open_windows`).
    pending_windows: Vec<windows::NewWindow>,
    events: EventLoopProxy<UserEvent>,
    paths: Paths,
    settings: Settings,
    history: History,
    /// Локальные зашифрованные пароли; ключи и чтение записей — в фоновом потоке.
    passwords: passwords::Manager,
    /// Закреплённые плитки новой вкладки.
    pinned: Pinned,
    bookmarks: Bookmarks,
    downloads: Downloads,
    session_dirty: bool,
    importing: bool,
    /// Принудительно тёмные сайты: аргумент запуска WebView2, меняется только перезапуском.
    force_dark: bool,
    updater: Updater,
    /// Запущены сразу после обновления: скажем об этом, когда интерфейс будет готов.
    just_updated: bool,
    /// `shutdown` уже сохранил состояние.
    closed: bool,
    /// Закрыли последнюю вкладку: окно закрывается так же, как кнопкой ×.
    quit: bool,
    /// Окно закрывается, чтобы Axiom запустился заново (поставили WARP).
    restart: bool,
    /// Когда открылось окно: движок, умерший сразу после запуска, не перезапускаем по кругу.
    started: Instant,
    /// Цвета темы поменялись, а настройки ещё не записаны.
    settings_dirty: bool,
    /// Перевод страниц во вкладках.
    translate: crate::translate::Translator,
    /// Ссылки на приложения: окошко «Открыть?» и запомненные разрешения.
    app_links: app_links::State,
    /// Масштаб по сайтам и окошко масштаба.
    zoom: zoom::State,
    /// Разрешения сайтов: память и окошко «Сайт хочет…».
    permissions: permissions::State,
    /// Видео вкладки, показанное внутри островка (`tabs::mini`).
    mini: Option<crate::tabs::mini::Show>,
    /// Подсказки поисковой системы в адресной строке.
    suggest: crate::suggest::Remote,
    /// Блокировка рекламы: списки, сборка движка, обновления.
    adblock: crate::adblock::Manager,
    /// Прокси для вкладок и панели ИИ (кнопка на панели).
    net: crate::net::TabProxy,
    /// Диспетчер задач: замеры процессов и вкладки, усыплённые из него.
    tasks: task_manager::State,
    /// Страница загрузок: повторы загрузок, которые ещё не начались.
    dl_page: downloads_page::State,
}

impl App {
    pub fn new(
        event_loop: &EventLoop<UserEvent>,
        paths: Paths,
        open: &[String],
        just_updated: bool,
        updated_from: Option<crate::update::Version>,
        relaunched: bool,
    ) -> Result<Self> {
        let mut settings = Settings::load(&paths);
        downloads::set_folder(&settings.download_dir);
        crate::reports::set_auto(settings.crash_reports);
        // Статистика — только после приветствия, где человек видит, что Axiom отправляет
        // и где это выключить. Заодно неподписанный exe не стучится на сервер в первые
        // секунды первого запуска — так ведут себя трояны, и так его видят антивирусы.
        crate::stats::set_enabled(settings.usage_stats && settings.onboarded);
        let events = event_loop.create_proxy();
        // Движок блокировщика собирается в фоне, пока строятся окно и интерфейс:
        // к первым запросам восстановленных вкладок он уже готов.
        let adblock = crate::adblock::Manager::start(&paths, &settings.adblock(), events.clone());
        crate::reports::answers::listen(&paths.root, events.clone());
        crate::reports::on_engine_lost(events.clone());
        let mut updater = Updater::new();
        updater.set_updated_from(updated_from);
        // Пакет обновили apt или pacman — Axiom узнаёт об этом по записи в профиле.
        let just_updated = just_updated || updated_from.is_some();
        updater.set_beta(settings.beta_channel(crate::update::Version::current().is_beta()));
        crate::stats::set_beta(updater.beta());
        let history = History::load(&paths);
        crate::tabs::passwords::set_enabled(settings.password_manager);
        let passwords = passwords::Manager::new(&paths.root, events.clone());
        let pinned = Pinned::load(&paths);
        let bookmarks = Bookmarks::load(&paths);
        let downloads = Downloads::load(&paths);
        let zoom = zoom::State::load(&paths);
        // Сессия — до первого окна: оно встаёт туда, где было в прошлый раз.
        // «Восстанавливать вкладки» выключено — только окно и закреплённые вкладки,
        // но не после обновления, перезапуска самим Axiom и вылета: там вкладки ждут.
        let restore = settings.restore_tabs
            || just_updated
            || updated_from.is_some()
            || relaunched
            || crate::reports::crashed_before();
        let session = Session::load(&paths).map(|s| {
            if restore {
                s
            } else {
                s.pinned_only(settings.home_url(false))
            }
        });
        let first = session
            .as_ref()
            .and_then(|s| s.windows().next().map(|(w, _)| w.clone()))
            .unwrap_or_default();
        // Развёрнутым — если так было, если так просят настройки и в самый первый раз
        // (сессии ещё нет): окно 1280×820 на большом экране выглядит островком.
        let maximized = first.maximized || settings.start_maximized || session.is_none();
        let window = build_window(event_loop, first.place, maximized, false, &settings)?;
        // Окна, которые открывают сайты, создаются в этом окне, а потом переезжают
        // в окно своей вкладки.
        #[cfg(windows)]
        crate::tabs::popups::set_parent(&window);
        #[cfg(any(windows, target_os = "linux"))]
        crate::ui::hotkeys::install_window(&window, events.clone());
        // Папку движок создал бы и сам, но на Linux — с открытыми правами.
        let _ = crate::storage::private_dir(&paths.webview_data());
        // Прокси движка решается до первого webview: у всех он обязан быть одинаковым.
        let net = crate::net::TabProxy::start(
            &paths.root,
            settings.proxy_on,
            &settings.proxy_choice(),
            &events,
        );
        let mut context = WebContext::new(Some(paths.webview_data()));
        // Папки прежнего «прокси только для ИИ» больше никому не нужны.
        crate::storage::drop_ai_data(&paths.root);
        let force_dark = settings.force_dark;
        let ui_look = Look {
            background: ipc::parse_hex(&settings.colors.window).unwrap_or((20, 20, 24, 255)),
            theme: settings.colors.theme(),
            force_dark,
        };
        #[cfg(target_os = "linux")]
        tab_webview::apply_theme_globally(ui_look.theme);
        // Расширения из магазинов, поставленные прежней версией Axiom, — с нынешними
        // прослойками: движок прочтёт их фон, когда загрузит профиль вкладок. Движок
        // общий с интерфейсом и запускается вместе с ним — поэтому до интерфейса.
        #[cfg(windows)]
        let extension_restart = extensions::refresh_installed(&paths.root);
        // Интерфейс с доступом к командам браузера — в своём профиле без расширений, но в
        // общем со вкладками окружении (см. `ui::PROFILE`).
        let ui = retry_busy(&paths.root, || {
            build_ui(&window, &mut context, &events, ui_look, FIRST_WIN, false)
        })?;
        apply_surface(&window, &ui, &settings);
        // Прежние версии держали интерфейс в отдельном окружении — его папка не нужна.
        #[cfg(windows)]
        crate::storage::drop_dir(paths.root.join("webview-ui"));
        #[cfg(windows)]
        let extension_host = retry_busy(&paths.root, || {
            extensions::build_host(&window, &mut context, ui_look)
        })?;
        #[cfg(target_os = "linux")]
        if settings.ui_cpu {
            tab_webview::render_on_cpu(&ui);
            eprintln!("интерфейс рисует процессор (настройка «Интерфейс без видеокарты»)");
        }
        // Linux: прокси — на окружение WebKitGTK, общее для интерфейса и вкладок.
        #[cfg(target_os = "linux")]
        crate::net::apply_to(&ui);
        // Интерфейс ещё без подмены: его User-Agent — строка движка.
        crate::tabs::identity::remember_engine(&ui);
        crate::tabs::identity::install_ui(&ui);
        crate::tabs::identity::prepare(&paths.root);
        // Что WebView2 запомнил своим окном разрешений — к себе (профиль у всех webview один).
        #[cfg(windows)]
        {
            let events = events.clone();
            crate::tabs::permissions::take_saved(&extension_host, move |saved| {
                if !saved.is_empty() {
                    let _ = events.send_event(UserEvent::PermissionsSaved(saved));
                }
            });
        }
        let ai = AiPanel::new(paths.ai_webview_data(), settings.ai_google_header);

        let mut app = Self {
            tabs: TabStore::default(),
            parked: Vec::new(),
            incognito: None,
            incognito_win: 0,
            ai,
            ai_win: FIRST_WIN,
            ai_look: None,
            #[cfg(windows)]
            extension_host: Some(extension_host),
            #[cfg(windows)]
            extensions_none: false,
            #[cfg(windows)]
            extension_host_used: Instant::now(),
            #[cfg(windows)]
            extensions_busy: false,
            #[cfg(windows)]
            extension_install: None,
            #[cfg(windows)]
            extension_folders: std::collections::HashMap::new(),
            #[cfg(windows)]
            extension_restart,
            #[cfg(windows)]
            extension_popup: None,
            #[cfg(windows)]
            extension_popup_win: FIRST_WIN,
            #[cfg(windows)]
            extension_popup_blurred: None,
            #[cfg(windows)]
            extension_popup_token: 0,
            #[cfg(windows)]
            extension_history: extensions::history::State::default(),
            #[cfg(windows)]
            extension_newtab: None,
            #[cfg(windows)]
            host_win: FIRST_WIN,
            context,
            wins: vec![Win::new(FIRST_WIN, window, ui, false)],
            cur: FIRST_WIN,
            last_win: FIRST_WIN,
            only: None,
            next_win: FIRST_WIN + 1,
            pending_windows: Vec::new(),
            events,
            paths,
            settings,
            history,
            passwords,
            pinned,
            bookmarks,
            downloads,
            session_dirty: false,
            importing: false,
            force_dark,
            updater,
            just_updated,
            closed: false,
            quit: false,
            restart: false,
            started: Instant::now(),
            settings_dirty: false,
            translate: crate::translate::Translator::default(),
            app_links: app_links::State::default(),
            zoom,
            permissions: permissions::State::default(),
            mini: None,
            suggest: crate::suggest::Remote::default(),
            adblock,
            net,
            tasks: task_manager::State::default(),
            dl_page: downloads_page::State::default(),
        };
        app.sync_tracking();
        app.sync_identity();
        app.tabs.set_spaces_enabled(app.spaces_setting());
        app.restore_session(event_loop, session, open);
        Ok(app)
    }

    pub fn handle(&mut self, event: UserEvent) -> Flow {
        self.cur = self.event_window(&event);
        if matches!(event, UserEvent::Ui(..)) {
            self.last_win = self.cur;
        }
        let flow = match self.dispatch(event) {
            Ok(flow) => flow,
            Err(err) => {
                eprintln!("ошибка: {err:#}");
                Flow::Continue
            }
        };
        if self.quit { Flow::Exit } else { flow }
    }

    fn dispatch(&mut self, event: UserEvent) -> Result<Flow> {
        match event {
            UserEvent::Ui(_, raw) => match ipc::parse(&raw) {
                Ok(cmd) => return self.on_ui(cmd),
                Err(err) => {
                    eprintln!("IPC отклонён: {err}");
                    if let Some(text) = err.user_text() {
                        self.send(&ToUi::Toast { text });
                    }
                }
            },
            UserEvent::Hotkey(hotkey) => self.on_hotkey(hotkey)?,
            #[cfg(windows)]
            UserEvent::KeyboardOnWindow(_) => self.keyboard_from_window(),
            UserEvent::Adblock(event) => self.on_adblock(event),
            #[cfg(windows)]
            UserEvent::Extensions(event) => self.on_extensions(event),
            UserEvent::Proxy(health) => self.on_proxy_health(health),
            UserEvent::Warp(event) => self.on_warp(event),
            UserEvent::TabTitle(id, title) => self.on_title(id, title),
            #[cfg(windows)]
            UserEvent::SiteIcon(id, url, png) => {
                if self
                    .tabs
                    .get(id)
                    .is_some_and(|tab| !tab.private && tab.url == url)
                {
                    self.send(&ToUi::SiteIcon {
                        id,
                        url: &url,
                        png: &png,
                    });
                }
            }
            UserEvent::PageFocused(id) => self.on_page_focused(id),
            UserEvent::TabLoad { id, started, url } => self.on_load(id, started, url),
            #[cfg(windows)]
            UserEvent::TabNavigating(id) => self.on_navigating(id),
            UserEvent::OpenTab { url, ai, from } => {
                let url = self.untracked(url);
                self.open_from_page(url, ai, from);
            }
            UserEvent::PopupTab {
                id,
                url,
                from,
                ai,
                background,
            } => self.adopt_popup(id, url, from, ai, background),
            UserEvent::PopupClosed(id) => self.popup_closed(id),
            UserEvent::AiLeft(url) => self.ai_left(url),
            UserEvent::PageTab {
                url,
                ai,
                from,
                background,
            } => {
                let url = self.untracked(url);
                self.add_page_tab(url, ai, from, background);
            }
            UserEvent::TabAudio { id, playing } => self.on_tab_audio(id, playing),
            UserEvent::TabQuiet(id) => self.on_tab_quiet(id),
            UserEvent::TabZoom(id, event) => self.on_tab_zoom(id, event),
            UserEvent::TabMedia { id, raw } => self.send(&ToUi::Media {
                id,
                info: crate::tabs::media::Info::parse(&raw),
            }),
            UserEvent::MiniReady { id, raw } => self.mini_ready(id, &raw),
            UserEvent::MiniShown { id, serial, ready } => self.mini_shown(id, serial, ready),
            UserEvent::MiniFrame { id, run } => self.mini_frame(id, run),
            UserEvent::MiniEnded(id) => self.mini_ended(id),
            UserEvent::SleepChecked(id, page) => self.finish_sleep(id, page),
            UserEvent::FindResult(found) => self.send(&ToUi::Find { found }),
            UserEvent::Fullscreen { owner, on } => self.on_page_fullscreen(owner, on),
            UserEvent::Download(event) => self.on_download(event),
            #[cfg(windows)]
            UserEvent::DownloadsPoll => self.poll_downloads(),
            UserEvent::DownloadsTrashed(result) => self.on_downloads_trashed(result),
            UserEvent::Update(event) => return Ok(self.on_update(event)),
            UserEvent::External(urls) => {
                // Ссылки из других программ — в обычное окно, а не в окно инкогнито.
                if self.win().private {
                    match self.normal_window() {
                        Some(win) => self.enter(win),
                        None => {
                            self.pending_windows.push(windows::NewWindow {
                                tabs: Vec::new(),
                                at: None,
                                private: false,
                                then: Some(windows::Then::External(urls)),
                            });
                            return Ok(Flow::Continue);
                        }
                    }
                }
                self.open_external(&urls);
                let window = &self.win().window;
                window.set_minimized(false);
                if !crate::tabs::webview::test_mode() {
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            UserEvent::Installed(result) => {
                self.send(&ToUi::Installed {
                    ok: result.is_ok(),
                    error: result.as_ref().err().map_or("", String::as_str),
                });
                self.send(&ToUi::System {
                    status: system::status(),
                });
            }
            UserEvent::MadeDefault(result) => match result {
                Ok(true) => {
                    self.send(&ToUi::Toast {
                        text: "Axiom — браузер по умолчанию",
                    });
                    self.send(&ToUi::System {
                        status: system::status(),
                    });
                }
                Ok(false) => {}
                Err(text) => self.send(&ToUi::Toast { text: &text }),
            },
            UserEvent::Imported(browser, result) => self.finish_import(browser, result),
            UserEvent::Translate(event) => self.on_translate(event),
            UserEvent::PageMenu(id, item) => self.on_page_menu(id, item),
            UserEvent::ShowFallback => {
                for win in self.wins.iter().map(|w| w.id).collect::<Vec<_>>() {
                    self.enter(win);
                    self.show_window();
                }
            }
            UserEvent::Snapshot(event) => {
                let events = self.events.clone();
                let step = self.win_mut().snapshot.on_event(event, &events);
                self.snapshot_step(step);
            }
            UserEvent::SettingsLeft => {
                let late: Vec<WinId> = self
                    .wins
                    .iter()
                    .filter(|w| {
                        w.settings_leaving
                            .is_some_and(|at| at.elapsed() >= SETTINGS_LEAVE_LIMIT)
                    })
                    .map(|w| w.id)
                    .collect();
                for win in late {
                    self.enter(win);
                    self.settings_left();
                }
            }
            UserEvent::Waking(id, event) => self.on_waking(id, event),
            UserEvent::AppLink(event) => self.on_app_link(event),
            UserEvent::Passwords(event) => self.password_event(*event),
            UserEvent::PasswordSubmit(submission) => self.password_submit(submission),
            UserEvent::PasswordField { tab, origin, x, y } => {
                self.password_field(tab, origin, x, y)
            }
            UserEvent::Permission(request) => self.on_permission(request),
            UserEvent::PermissionsSaved(saved) => self.on_permissions_saved(saved),
            UserEvent::PermissionPageLeft(tab) => self.permissions_tab_gone(tab),
            UserEvent::Untracked { id, url } => self.load_untracked(id, url),
            UserEvent::Reported(outcome) => self.on_reported(outcome),
            UserEvent::Answers => self.push_answers(true),
            UserEvent::Quit => return Ok(Flow::Exit),
            UserEvent::EngineLost => self.on_engine_lost(),
            UserEvent::TaskProcs {
                serial,
                browser,
                procs,
            } => self.on_task_procs(serial, browser, procs),
            UserEvent::Completions(answer) => {
                self.suggest.remember(&answer);
                // Пока шёл запрос, систему могли сменить или подсказки выключить.
                if self.settings.search_suggest && answer.engine == self.settings.search_engine {
                    self.send(&ToUi::Completions {
                        q: &answer.q,
                        items: &answer.items,
                    });
                }
            }
            UserEvent::Agent(reply) => self.on_agent(reply),
            UserEvent::AiAskNew(query) => {
                self.ai_command(true, Some(&query))?;
                self.push_state();
            }
            UserEvent::AiImage {
                win,
                request,
                status,
            } => {
                self.send_to(win, &ToUi::AiImage { request, status });
            }
            UserEvent::AiLookCheck => {
                let events = self.events.clone();
                self.ai.read_look(move |look| {
                    let _ = events.send_event(UserEvent::AiLook(look));
                });
            }
            UserEvent::AiLook(look) => {
                if self.ai_look.as_ref() != Some(&look) {
                    self.send(&ToUi::AiLook(&look));
                    self.ai_look = Some(look);
                }
            }
            UserEvent::Tick => self.on_tick(),
        }
        Ok(Flow::Continue)
    }

    // ---------- команды интерфейса ----------

    fn on_ui(&mut self, cmd: UiCmd) -> Result<Flow> {
        if matches!(cmd, UiCmd::Ready) {
            self.only = Some(self.cur);
            let flow = self.on_ui_inner(cmd);
            self.only = None;
            return flow;
        }
        self.on_ui_inner(cmd)
    }

    fn on_ui_inner(&mut self, cmd: UiCmd) -> Result<Flow> {
        if !self.settings.password_manager && passwords::needs_manager(&cmd) {
            return Ok(Flow::Continue);
        }
        match cmd {
            UiCmd::Ready => {
                self.send(&ToUi::Settings {
                    settings: &self.settings,
                });
                self.send(&ToUi::System {
                    status: system::status(),
                });
                if let Some(look) = &self.ai_look {
                    self.send(&ToUi::AiLook(look));
                }
                self.push_state();
                self.push_proxy();
                // Интерфейс нового окна: идущую установку расширения не сбрасывает.
                #[cfg(windows)]
                if self.win().shown || self.wins.len() == 1 {
                    self.extensions_ui_ready();
                } else if !self.extensions_busy {
                    self.run_extensions(extensions::Action::List);
                }
                if std::mem::take(&mut self.settings.moved_ai_proxy) {
                    // Записать без прежнего поля, чтобы перенос не повторялся.
                    self.persist_settings();
                    self.send(&ToUi::Toast {
                        text: "Прокси для ИИ больше нет: щит на панели пускает все вкладки через WARP от Cloudflare",
                    });
                }
                self.push_downloads();
                self.push_bookmarks();
                self.push_permissions();
                self.passwords_refresh();
                self.push_adblock();
                self.push_update(false);
                self.push_answers(false);
                self.push_window_state();
                self.push_translate_all();
                self.show_window();
                if std::mem::take(&mut self.just_updated) {
                    let text = format!(
                        "Axiom обновлён до версии {}",
                        crate::update::current_string()
                    );
                    self.send(&ToUi::Toast { text: &text });
                }
                // Тяжёлый режим отрисовки сброшен после вылетов подряд (Linux).
                if let Some(text) = system::gpu::reset_notice() {
                    self.send(&ToUi::Toast { text });
                }
                // Ссылка на файл при запуске: загрузка могла начаться раньше, чем
                // интерфейс загрузился, и её сообщение не дошло.
                if let Some(d) = self.downloads.iter().find(|d| d.status == Status::Active) {
                    let text = if d.ask {
                        format!("Файл может быть опасен: {}", d.name())
                    } else {
                        format!("Скачивается {}", d.name())
                    };
                    self.send(&ToUi::Toast { text: &text });
                }
                // Вкладка, что переехала сюда, могла ждать ответа на запрос разрешения.
                self.reshow_permission_ask();
                if self.active_tab().is_some_and(|t| t.is_newtab()) {
                    let _ = self.win().ui.focus();
                } else {
                    // Окно только что показано, и фокус у самого окна, а не у
                    // страницы: без этого F на YouTube и другие клавиши сайта
                    // не работали, пока по странице не щёлкнут мышью.
                    self.focus_active_page();
                }
            }
            UiCmd::Layout { content, ai } => {
                let win = self.win_mut();
                win.content = Some(to_rect(content));
                win.ai_rect = ai.map(to_rect);
                self.apply_layout();
                self.sync_holes();
            }
            UiCmd::Navigate { input } => self.navigate(&input)?,
            UiCmd::NewTab { input } => self.new_tab(input.as_deref()),
            UiCmd::CloseTab { id } => self.close_tab(id),
            UiCmd::RenameTab { id, title } => {
                if let Some(tab) = self.tabs.get_mut(id).filter(|t| t.win == self.cur) {
                    tab.alias = title.trim().chars().take(100).collect();
                    self.push_state();
                }
            }
            UiCmd::ActivateTab { id } => {
                if self.tabs.get(id).is_some() {
                    self.activate(id);
                }
            }
            UiCmd::MoveTab { id, to, group } => {
                self.tabs.move_to_group(id, to, group);
                self.session_dirty = true;
                self.push_state();
            }
            UiCmd::TearTab { id, x, y } => self.tear_tab(id, x, y),
            UiCmd::AdoptTab { id, to, group } => self.adopt_tab(id, to, group),
            UiCmd::TabToWindow { id } => self.tab_to_window(id),
            UiCmd::RestoreTab => self.restore_tab(),
            UiCmd::Back => self.on_hotkey(Hotkey::Back)?,
            UiCmd::Forward => self.on_hotkey(Hotkey::Forward)?,
            UiCmd::Reload => self.on_hotkey(Hotkey::Reload)?,
            UiCmd::Hotkey { action } => {
                if let Some(hotkey) = Hotkey::parse(&action) {
                    self.on_hotkey(hotkey)?;
                }
            }
            UiCmd::Ai { open, query } => {
                self.ai_command(open, query.as_deref())?;
                self.push_state();
                // Запрос панели ИИ виден, только пока она открыта.
                self.show_permission_ask();
            }
            UiCmd::AiAsk { query } => {
                self.ai_ask(query)?;
                self.push_state();
                self.show_permission_ask();
            }
            UiCmd::AiImage {
                request,
                action,
                query,
                jpeg,
            } => {
                self.ai_image(request, action, &query, jpeg.as_ref().map(|s| s.expose()))?;
            }
            UiCmd::AiNew => {
                self.ai.forget();
                self.push_state();
            }
            UiCmd::AiPopOut => self.pop_out_ai(),
            UiCmd::Overlay { open } => self.set_overlay(open),
            UiCmd::OpenSettings => self.open_settings(),
            UiCmd::PasswordList {
                request,
                container,
                q,
            } => self.passwords.command(passwords::Command::List {
                win: self.cur,
                request,
                container,
                query: q,
            }),
            UiCmd::PasswordEnabled { enabled } => self.password_enabled(enabled),
            UiCmd::PasswordLegacy { request, master } => {
                self.passwords.command(passwords::Command::Legacy {
                    win: self.cur,
                    request,
                    master,
                })
            }
            UiCmd::PasswordImport {
                request,
                container,
                source,
            } => self.password_import(request, container, &source),
            UiCmd::PasswordExport {
                request, container, ..
            } => self.password_export(request, container),
            UiCmd::PasswordExportShow => self.password_export_show(),
            UiCmd::PasswordImportDelete => self.password_import_delete(),
            UiCmd::PasswordSources { request } => {
                self.passwords.command(passwords::Command::Sources {
                    win: self.cur,
                    request,
                })
            }
            UiCmd::PasswordEngineClear => self.password_engine_clear(),
            UiCmd::PasswordContainerCreate { request, name } => {
                self.passwords.command(passwords::Command::ContainerCreate {
                    win: self.cur,
                    request,
                    name,
                })
            }
            UiCmd::PasswordContainerRename { request, id, name } => {
                self.passwords.command(passwords::Command::ContainerRename {
                    win: self.cur,
                    request,
                    id,
                    name,
                })
            }
            UiCmd::PasswordContainerDelete { request, id } => {
                self.passwords.command(passwords::Command::ContainerDelete {
                    win: self.cur,
                    request,
                    id,
                })
            }
            UiCmd::PasswordSave { request, draft } => {
                self.passwords.command(passwords::Command::Save {
                    win: self.cur,
                    request,
                    draft,
                })
            }
            UiCmd::PasswordDelete {
                request,
                container,
                id,
            } => self.passwords.command(passwords::Command::Delete {
                win: self.cur,
                request,
                container,
                id,
            }),
            UiCmd::PasswordReveal {
                request,
                container,
                id,
            } => self.passwords.command(passwords::Command::Reveal {
                win: self.cur,
                request,
                container,
                id,
            }),
            UiCmd::PasswordGenerate {
                request,
                length,
                uppercase,
                numbers,
                symbols,
            } => self.password_generate(request, length, uppercase, numbers, symbols),
            UiCmd::PasswordOfferSave { id, container } => self.password_offer_save(id, container),
            UiCmd::PasswordOfferDismiss { id } => self.password_offer_dismiss(id),
            UiCmd::PasswordFill { id } => self.password_fill_panel(id),
            UiCmd::PasswordFillApply {
                id,
                container,
                entry,
            } => self.password_fill_apply(id, container, entry),
            UiCmd::PasswordCopy { text } => self.password_copy(text.take()),
            #[cfg(windows)]
            UiCmd::ExtensionsList => self.run_extensions(extensions::Action::List),
            #[cfg(windows)]
            UiCmd::ExtensionOpen { id, anchor } => self.open_extension(id, anchor),
            #[cfg(windows)]
            UiCmd::ExtensionPopupClose => self.close_extension_popup(),
            #[cfg(windows)]
            UiCmd::ExtensionLoad { folder } => self.run_extensions(extensions::Action::Load(
                folder.into(),
                None,
                "WebView2 не загрузил расширение",
            )),
            #[cfg(windows)]
            UiCmd::ExtensionInstall { id } => self.install_store_extension(id),
            #[cfg(windows)]
            UiCmd::FirefoxAddonInstall { slug } => self.install_firefox_addon(slug),
            #[cfg(windows)]
            UiCmd::ExtensionInstallConfirm { install } => self.confirm_store_extension(install),
            #[cfg(windows)]
            UiCmd::ExtensionToggle { id, on } => {
                self.run_extensions(extensions::Action::Enable(id, on))
            }
            #[cfg(windows)]
            UiCmd::ExtensionRemove { id } => self.run_extensions(extensions::Action::Remove(id)),
            UiCmd::Proxy { on } => self.toggle_proxy(on),
            UiCmd::ProxySetup => {
                self.net.begin_setup();
                self.push_proxy();
            }
            UiCmd::ProxySetupCancel => {
                self.net.cancel_setup();
                self.push_proxy();
            }
            UiCmd::WarpLog => self.send(&ToUi::WarpLog {
                text: self.net.warp_log(),
            }),
            UiCmd::SettingsLeft => self.settings_left(),
            UiCmd::OpenHistory { own } => self.open_history(own),
            UiCmd::History { q, offset, limit } => self.send_history(&q, offset, limit),
            UiCmd::HistoryOpen { url, background } => self.history_open(url, background)?,
            UiCmd::HistoryDelete { url } => self.history_delete(&url),
            UiCmd::HistoryClear { since } => self.history_clear(since),
            UiCmd::HistoryCount { since } => self.history_count(since),
            UiCmd::OpenTasks => self.open_tasks(),
            UiCmd::Tasks => self.tasks_request(),
            UiCmd::TasksSleep { id } => self.tasks_sleep(id),
            UiCmd::TasksSleepAll => self.tasks_sleep_all(),
            UiCmd::SnapshotShown { seq } => {
                if self.win_mut().snapshot.shown(seq) {
                    self.apply_layout();
                }
            }
            UiCmd::Suggest { q } => self.suggest(&q),
            UiCmd::AgentAsk { id, body } => self.agent_ask(id, body),
            UiCmd::ToggleBookmark => self.toggle_bookmark(),
            UiCmd::BookmarkOpen { url, how } => self.bookmark_open(url, how)?,
            UiCmd::BookmarkRemove { url } => self.bookmark_remove(&url),
            UiCmd::BookmarkMove { what, to, before } => {
                self.bookmark_move(&what, &to, before.as_ref());
            }
            UiCmd::ToggleNoSleep { id } => self.toggle_no_sleep(id),
            UiCmd::ToggleSiteNoSleep { id } => self.toggle_site_no_sleep(id),
            UiCmd::HideSite { url, hidden } => self.hide_site(&url, hidden),
            UiCmd::PinSite {
                url,
                title,
                at,
                replace,
            } => self.pin_site(&url, &title, at, replace.as_deref()),
            UiCmd::UnpinSite { url } => self.unpin_site(&url),
            UiCmd::ReloadTab { id } => self.reload_tab(id),
            UiCmd::DuplicateTab { id } => self.duplicate_tab(id),
            UiCmd::PinTab { id, pinned } => self.pin_tab(id, pinned),
            UiCmd::GroupTab { id, group } => self.group_tab(id, group),
            UiCmd::UngroupTab { id } => self.ungroup_tab(id),
            UiCmd::EditGroup { id, name, color } => {
                self.edit_group(id, name.as_deref(), color.as_deref());
            }
            UiCmd::CollapseGroup { id, collapsed } => self.collapse_group(id, collapsed),
            UiCmd::Ungroup { id } => self.ungroup(id),
            UiCmd::CloseGroup { id } => self.close_group(id),
            UiCmd::GroupNewTab { id } => self.group_new_tab(id),
            UiCmd::NewSpace => self.new_space(),
            UiCmd::SwitchSpace { id } => self.switch_space(id),
            UiCmd::EditSpace {
                id,
                name,
                icon,
                color,
            } => self.edit_space(id, name.as_deref(), icon.as_deref(), color.as_deref()),
            UiCmd::DeleteSpace { id } => self.delete_space(id),
            UiCmd::SpaceTab { id, space } => self.space_tab(id, space),
            UiCmd::ToggleMute { id } => self.toggle_mute(id),
            UiCmd::Media { id, action } => self.media(id, action),
            UiCmd::IslandDock { dock } => {
                self.win_mut().island_dock = dock;
                self.redock_mini();
            }
            UiCmd::SetVolume { id, volume } => self.set_volume(id, volume),
            UiCmd::CloseOtherTabs { id } => self.close_other_tabs(id),
            UiCmd::CloseTabsRight { id } => self.close_tabs_right(id),
            UiCmd::SplitTab { id } => self.split_with_active(id),
            UiCmd::SplitNew { id } => self.split_new(id),
            UiCmd::Unsplit { id } => self.unsplit(id),
            UiCmd::SplitSwap { id } => self.split_swap(id),
            UiCmd::SplitRatio { ratio, done } => self.split_ratio(ratio, done),
            UiCmd::Import { browser } => self.start_import(browser),
            UiCmd::Install => {
                let events = self.events.clone();
                std::thread::spawn(move || {
                    let result = system::install().map(drop).map_err(|e| format!("{e:#}"));
                    let _ = events.send_event(UserEvent::Installed(result));
                });
            }
            UiCmd::OpenDefaultApps => {
                let events = self.events.clone();
                std::thread::spawn(move || {
                    let result = system::make_default().map_err(|e| format!("{e:#}"));
                    let _ = events.send_event(UserEvent::MadeDefault(result));
                });
            }
            UiCmd::ListProfiles | UiCmd::OpenProfile { .. } if self.win().private => {
                self.send(&ToUi::Toast {
                    text: "Управление профилями доступно в обычном окне",
                });
            }
            UiCmd::ListProfiles => self.show_profiles(),
            UiCmd::OpenProfile { name, create } => {
                if let Err(e) = crate::profiles::launch(&self.paths.root, &name, create) {
                    self.toast_error(&e.into());
                }
                self.show_profiles();
            }
            UiCmd::SaveSettings { settings } => self.save_settings(settings),
            // Окно инкогнито всегда своего цвета: тему человека оно не меняет.
            UiCmd::ThemeColors { .. } if self.win().private => {}
            UiCmd::ThemeColors {
                window,
                page,
                scheme,
            } => {
                let colors = &self.settings.colors;
                let scheme_changed = !scheme.is_empty() && colors.scheme != scheme;
                if colors.window != window || colors.page != page || scheme_changed {
                    if let Some(rgba) = ipc::parse_hex(&window) {
                        for win in &self.wins {
                            if !win.private && !frosted(&self.settings) {
                                let _ = win.ui.set_background_color(rgba);
                            }
                        }
                    }
                    self.settings.colors.window = window;
                    self.settings.colors.page = page;
                    if scheme_changed {
                        self.settings.colors.scheme = scheme;
                        self.apply_site_theme();
                        // Страница Google в панели перекрашивается не сразу.
                        if self.ai.webview.is_some() {
                            let events = self.events.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(600));
                                let _ = events.send_event(UserEvent::AiLookCheck);
                            });
                        }
                    }
                    // Ползунок цвета шлёт это каждый кадр: на диск — по таймеру и при выходе.
                    self.settings_dirty = true;
                }
            }
            UiCmd::Window { action } => match action {
                WindowAction::Minimize => self.win().window.set_minimized(true),
                WindowAction::Maximize => {
                    let window = &self.win().window;
                    window.set_maximized(!window.is_maximized());
                    self.push_window_state();
                }
                WindowAction::Close => return Ok(self.close_window(self.cur)),
                WindowAction::Drag => {
                    let _ = self.win().window.drag_window();
                }
            },
            UiCmd::ResizeWindow { dir } => {
                let _ = self.win().window.drag_resize_window(resize_direction(dir));
            }
            UiCmd::Find { q, backwards } => self.find(&q, backwards),
            UiCmd::DownloadOpen { id } => {
                if self
                    .downloads
                    .get(id)
                    .is_some_and(|d| d.status == Status::Done)
                {
                    self.download_action(id, downloads::open);
                }
            }
            UiCmd::DownloadDrag { id } => {
                // Только скачанный файл, и путь — из своего списка, не от интерфейса.
                let path = self
                    .downloads
                    .get(id)
                    .filter(|d| d.status == Status::Done)
                    .map(|d| d.path.clone());
                // Файл тянут из окна, где нажали мышью.
                if let Some(path) = path
                    && let Err(err) = downloads::drag::start(&path, &self.win().window)
                {
                    self.toast_error(&err);
                    // Файл могли удалить: список покажет это.
                    self.push_downloads();
                }
            }
            UiCmd::DownloadShow { id } => self.download_action(id, downloads::reveal),
            UiCmd::DownloadPause { id, paused } => {
                // Состояние меняем только по ответу движка. Загрузка могла
                // закончиться, пока в интерфейсе ещё была видна кнопка.
                if !downloads::set_paused(id, paused) {
                    self.poll_downloads();
                    if self
                        .downloads
                        .get(id)
                        .is_some_and(|d| d.status == Status::Active && !d.ask && d.paused != paused)
                    {
                        self.send(&ToUi::Toast {
                            text: if paused {
                                "Эту загрузку не удалось приостановить"
                            } else {
                                "Не удалось продолжить загрузку"
                            },
                        });
                    }
                }
            }
            UiCmd::DownloadCancel { id } => {
                // Программа под видом обычного файла уже скачана: «Удалить» удаляет её.
                if let Some(event) = self.downloads.answer_disguised(id, false) {
                    self.on_download(event);
                } else if !downloads::cancel(id) {
                    // Объект загрузки замолчал (см. `downloads::poll`): остановить её
                    // нечем, но файл, может быть, уже скачан.
                    self.poll_downloads();
                    if self
                        .downloads
                        .get(id)
                        .is_some_and(|d| d.status == Status::Active)
                    {
                        self.send(&ToUi::Toast {
                            text: "Эту загрузку уже не остановить — файл докачается",
                        });
                    }
                }
            }
            UiCmd::DownloadKeep { id } => match self.downloads.answer_disguised(id, true) {
                Some(event) => self.on_download(event),
                None => downloads::keep(id),
            },
            UiCmd::DownloadRemove { id } => {
                if self.downloads.remove(id) {
                    self.push_downloads();
                }
            }
            UiCmd::DownloadsClear => {
                self.downloads.clear();
                self.push_downloads();
            }
            UiCmd::OpenDownloads => self.open_downloads(),
            UiCmd::DownloadsList => self.push_downloads(),
            UiCmd::DownloadsRemove { ids } => self.downloads_remove(&ids),
            UiCmd::DownloadsPrune { what } => self.downloads_prune(what),
            UiCmd::DownloadRetry { id } => self.download_retry(id),
            UiCmd::DownloadsTrash { ids } => self.downloads_trash(&ids),
            UiCmd::DownloadsFolder => match downloads::folder() {
                Some(dir) => {
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(err) = downloads::open(&dir) {
                        self.toast_error(&err);
                    }
                }
                None => self.send(&ToUi::Toast {
                    text: "Не найдена папка «Загрузки»",
                }),
            },
            UiCmd::DownloadsFolderPick => self.pick_download_folder(),
            UiCmd::DownloadsFolderReset => self.set_download_folder(String::new()),
            UiCmd::UpdateCheck => {
                if self.updater.check(&self.events, true) {
                    self.push_update(false);
                }
            }
            UiCmd::UpdateInstall => {
                if self.updater.install(&self.events) {
                    self.push_update(false);
                }
            }
            UiCmd::UpdateNotes { which } => self.updater.notes(which, &self.events),
            UiCmd::Translate => self.translate_active(),
            UiCmd::TranslateOriginal => self.translate_original(),
            UiCmd::TranslatePrefs { prefs } => self.translate_prefs(prefs),
            UiCmd::AppLink { id, open, always } => self.answer_app_link(id, open, always),
            UiCmd::Permission { id, answer } => self.answer_permission(id, answer),
            UiCmd::SitePermission {
                site,
                kind,
                decision,
            } => self.set_site_permission(&site, kind, decision),
            UiCmd::ForgetSite { site } => self.forget_site(&site),
            UiCmd::AdblockSite { on } => self.adblock_site(on),
            UiCmd::AdblockAllow { site } => self.adblock_list(&site, true),
            UiCmd::AdblockForget { site } => self.adblock_list(&site, false),
            UiCmd::AdblockUpdate => self.adblock_update(),
            UiCmd::PermissionDefault { kind, block } => self.set_permission_default(kind, block),
            UiCmd::ForgetAppLink { site, scheme } => self.forget_app_link(&site, &scheme),
            UiCmd::Zoom { step } => self.zoom_from_bubble(step),
            UiCmd::ZoomBubble { rect, radius } => self.set_zoom_bubble(rect, radius),
            UiCmd::PopupHoles { holes } => self.set_popup_holes(holes),
            UiCmd::ReportInfo => {
                let warp = self.net.warp_report();
                self.send(&ToUi::ReportInfo {
                    log: crate::reports::log_size(warp.as_deref()),
                    warp: warp.is_some(),
                });
            }
            // Человек сам нажал «Отправить»: уходит и при выключенных автоматических отчётах.
            // Журнал WARP — к журналу, если WARP включали недавно.
            UiCmd::Report { text, log, files } => {
                let files: Vec<(usize, String)> =
                    files.into_iter().map(|f| (f.slot, f.name)).collect();
                let warp = if log { self.net.warp_report() } else { None };
                crate::reports::send_user(&text, log, warp.as_deref(), &files, self.events.clone());
            }
            UiCmd::AnswersSeen { ids } => crate::reports::answers::seen(&ids),
            UiCmd::ReportFile { slot, offset, data } => {
                let written = crate::reports::attach(slot, offset, &data);
                self.send(&ToUi::ReportFile {
                    slot,
                    size: *written.as_ref().unwrap_or(&0),
                    error: written.err(),
                });
            }
            UiCmd::ReportFileDrop { slot } => crate::reports::detach(slot),
            UiCmd::WallpaperChunk { offset, data } => {
                let written = crate::ui::wallpaper::write_chunk(offset, &data);
                self.send(&ToUi::Wallpaper {
                    size: *written.as_ref().unwrap_or(&0),
                    done: false,
                    error: written.err(),
                });
            }
            UiCmd::WallpaperCommit => {
                let done = crate::ui::wallpaper::commit();
                self.send(&ToUi::Wallpaper {
                    size: 0,
                    done: done.is_ok(),
                    error: done.err(),
                });
            }
            UiCmd::WallpaperClear => crate::ui::wallpaper::clear(),
        }
        Ok(Flow::Continue)
    }

    fn on_reported(&self, outcome: crate::reports::Outcome) {
        use crate::reports::Outcome;
        let text = match outcome {
            Outcome::Sent => "Спасибо! Отчёт отправлен разработчику",
            Outcome::Queued => "Нет связи с сервером — отчёт уйдёт позже сам",
            Outcome::Failed => "Не удалось отправить отчёт",
            Outcome::Files(why) => why,
        };
        self.send(&ToUi::Reported {
            done: matches!(outcome, Outcome::Sent | Outcome::Queued),
        });
        self.send(&ToUi::Toast { text });
    }

    /// Свои сообщения разработчику — интерфейсу. `fresh`: пришло из фонового потока
    /// (новый ответ или «Понятно»), а не при загрузке интерфейса.
    fn push_answers(&self, fresh: bool) {
        self.send(&ToUi::Answers {
            items: crate::reports::answers::list(),
            fresh,
        });
    }

    fn on_hotkey(&mut self, hotkey: Hotkey) -> Result<()> {
        if self.win().fullscreen.leaves_on(hotkey) {
            self.leave_fullscreen();
        }
        if hotkey.is_ui() {
            let _ = self.win().ui.focus();
            self.send(&ToUi::Hotkey {
                action: hotkey.name(),
            });
            return Ok(());
        }
        let active = self.active();
        match hotkey {
            Hotkey::NewTab => self.new_tab(None),
            Hotkey::NewWindow => self.new_window(false),
            Hotkey::NewIncognitoWindow => self.new_window(true),
            Hotkey::CloseTab => {
                if let Some(id) = active {
                    self.close_tab(id);
                }
            }
            Hotkey::RestoreTab => self.restore_tab(),
            Hotkey::NextTab | Hotkey::PrevTab => {
                let step = if hotkey == Hotkey::NextTab { 1 } else { -1 };
                if let Some(next) = active.and_then(|id| self.tabs.neighbor(id, step)) {
                    self.activate(next);
                    self.focus_switched();
                }
            }
            Hotkey::NextSpace => self.step_space(1),
            Hotkey::PrevSpace => self.step_space(-1),
            Hotkey::SelectTab(n) => {
                if let Some(id) = self.tabs.nth(self.cur, n) {
                    self.activate(id);
                    self.focus_switched();
                }
            }
            Hotkey::Bookmark => self.toggle_bookmark(),
            Hotkey::Fullscreen => self.toggle_fullscreen(),
            Hotkey::TaskManager => self.toggle_tasks(),
            Hotkey::Escape => {
                if self.win().fullscreen.leaves_on_escape() {
                    self.leave_fullscreen();
                }
            }
            _ if hotkey.is_page_tool() => self.page_hotkey(hotkey),
            Hotkey::Reload | Hotkey::Back | Hotkey::Forward => {
                let Some(id) = active else { return Ok(()) };
                let Some(tab) = self.tabs.get(id) else {
                    return Ok(());
                };
                match &tab.webview {
                    Some(webview) => match hotkey {
                        Hotkey::Reload => webview.reload()?,
                        Hotkey::Back => webview.go_back()?,
                        _ => webview.go_forward()?,
                    },
                    None if !tab.is_newtab() => self.wake(id)?,
                    None => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    // ---------- вкладки ----------

    /// Окна и вкладки прошлого запуска. `open` — адреса из командной строки (клик по
    /// ссылке в другой программе): они открываются в окне, которое было впереди.
    fn restore_session(
        &mut self,
        target: &EventLoopWindowTarget<UserEvent>,
        session: Option<Session>,
        open: &[String],
    ) {
        if let Some(session) = &session {
            for (n, (saved, tabs)) in session.windows().enumerate() {
                let win = match n {
                    0 => FIRST_WIN,
                    _ => self.restore_window(target, saved).unwrap_or(FIRST_WIN),
                };
                self.enter(win);
                // Пространства окна: номер в файле → пространство здесь, в том же порядке.
                // Вкладка без своего (или с незнакомым) — в первом.
                let spaces: Vec<(u64, crate::tabs::SpaceId)> = saved
                    .spaces
                    .iter()
                    .map(|s| {
                        let color = crate::tabs::group_color(&s.color)
                            .unwrap_or(crate::tabs::GROUP_COLORS[1]);
                        let id = self
                            .tabs
                            .make_space(win, s.name.clone(), s.icon.clone(), color);
                        (s.id, id)
                    })
                    .collect();
                // Группы окна: номер в файле → группа здесь; свёрнутые — после всех
                // вкладок, когда известна активная (её группа не сворачивается).
                let mut groups: Vec<(u64, GroupId)> = Vec::new();
                let mut collapsed = Vec::new();
                // Пары разделённого вида: левая вкладка и доля её половины.
                let mut ids = Vec::new();
                for (i, saved_tab) in tabs.iter().enumerate() {
                    let group = saved_tab.group.and_then(|key| {
                        if let Some(&(_, g)) = groups.iter().find(|(k, _)| *k == key) {
                            return Some(g);
                        }
                        let saved = session.groups.iter().find(|g| g.id == key)?;
                        let color = crate::tabs::group_color(&saved.color)
                            .unwrap_or(crate::tabs::GROUP_COLORS[0]);
                        let g = self.tabs.make_group(win, None, saved.name.clone(), color);
                        groups.push((key, g));
                        if saved.collapsed {
                            collapsed.push(g);
                        }
                        Some(g)
                    });
                    let id = self.tabs.add_in_group(
                        win,
                        saved_tab.url.clone(),
                        saved_tab.title.clone(),
                        saved_tab.ai,
                        Some(usize::MAX),
                        group,
                    );
                    if let Some(tab) = self.tabs.get_mut(id) {
                        tab.no_sleep = saved_tab.no_sleep;
                        tab.volume = crate::tabs::volume::clamp(saved_tab.volume);
                        tab.loaded = true;
                        tab.pinned = saved_tab.pinned;
                    }
                    // Без номера (или с незнакомым) — в первом пространстве окна, а не в
                    // том, что открыто сейчас.
                    let space = saved_tab
                        .space
                        .and_then(|key| spaces.iter().find(|(k, _)| *k == key))
                        .or(spaces.first())
                        .map(|&(_, s)| s);
                    if let Some(space) = space {
                        self.tabs.join_space(id, space);
                    }
                    if i == saved.active || self.tabs.active(win).is_none() {
                        self.tabs.set_active(id);
                    }
                    ids.push(id);
                    // Вкладка, открытая в своём пространстве последней.
                    for (saved_space, &(_, space)) in saved.spaces.iter().zip(&spaces) {
                        if saved_space.active == Some(i)
                            && self.tabs.space_of(id) == Some(space)
                            && let Some(s) = self.tabs.space_mut(space)
                        {
                            s.last = Some(id);
                        }
                    }
                }
                // Закреплённые — первыми, группы — подряд, даже если файл правили руками.
                self.tabs.settle(win);
                // Пара — левая и следующая за ней вкладка окна.
                for (i, saved_tab) in tabs.iter().enumerate() {
                    if let (Some(ratio), Some(&left), Some(&right)) =
                        (saved_tab.split, ids.get(i), ids.get(i + 1))
                    {
                        self.tabs.split(left, right, ratio);
                    }
                }
                for g in collapsed {
                    self.tabs.set_collapsed(g, true);
                }
            }
        }
        // Окно, которое было впереди, создано последним.
        let front = self.cur;
        // Адреса снаружи встают после активной вкладки сессии, а она сама
        // остаётся спящей: незачем грузить страницу, которую сразу закроет другая.
        let restored = self.active();
        self.open_external(open);
        let wins: Vec<WinId> = self.wins.iter().map(|w| w.id).collect();
        for win in wins {
            self.enter(win);
            if win == front && self.active() != restored {
                continue;
            }
            let id = self.active().unwrap_or_else(|| {
                self.tabs.add(
                    win,
                    self.settings.home_url(false),
                    String::new(),
                    false,
                    None,
                )
            });
            // Остальные вкладки остаются спящими до первого клика.
            self.activate(id);
        }
        self.enter(front);
        // Кроме тех, что не усыпляются: почта и мессенджеры должны сразу
        // присылать уведомления и звук, а не ждать, пока на них нажмут.
        let kept: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|t| t.is_sleeping() && t.kept_awake(&self.settings.no_sleep_sites))
            .map(|t| t.id)
            .collect();
        for id in kept {
            if let Err(err) = self.wake(id) {
                eprintln!("не удалось разбудить вкладку «не усыплять»: {err:#}");
            }
        }
    }

    fn activate(&mut self, id: TabId) {
        let Some(win) = self.tabs.win_of(id) else {
            return;
        };
        if win != self.cur {
            // Вкладка другого окна (диспетчер задач): то окно — вперёд.
            self.enter(win);
            self.raise_window();
        }
        #[cfg(windows)]
        self.close_extension_popup();
        if self.mini.as_ref().is_some_and(|s| s.id == id) {
            self.mini_finish(id);
        }
        // Прежняя — со страницы, если это не вторая половина той же пары (тогда обе
        // остаются на экране, меняется только активная). Вторую половину прежней пары
        // спрячет `apply_layout`.
        let side = self.tabs.partner(id);
        let prev = self.active().filter(|&p| p != id);
        if let Some(prev) = prev
            && let Some(tab) = self.tabs.get_mut(prev)
        {
            tab.last_active = Instant::now();
            if side != Some(prev)
                && let Some(webview) = &tab.webview
            {
                let _ = webview.set_visible(false);
            }
        }
        if let Some(side) = side
            && self.mini.as_ref().is_some_and(|s| s.id == side)
        {
            self.mini_finish(side);
        }
        self.tabs.set_active(id);
        self.close_app_link_unless(id);
        // Запросы уснувших страниц устарели: проснувшаяся спросит заново.
        self.prune_permission_asks();
        if self.tabs.get(id).is_some_and(|t| t.is_sleeping())
            && let Err(err) = self.wake(id)
        {
            eprintln!("не удалось разбудить вкладку: {err:#}");
        }
        let mut internal = false;
        for (shown, active) in [(Some(id), true), (side, false)] {
            let Some(tab) = shown.and_then(|t| self.tabs.get_mut(t)) else {
                continue;
            };
            tab.last_active = Instant::now();
            tab.sleep_requested = None;
            tab.keep_alive = false;
            if active {
                internal = tab.is_internal();
            }
        }
        // Вторая половина пары тоже на экране — спящая просыпается.
        if let Some(side) = side
            && self.tabs.get(side).is_some_and(|t| t.is_sleeping())
            && let Err(err) = self.wake(side)
        {
            eprintln!("не удалось разбудить вторую половину: {err:#}");
        }
        if internal {
            let _ = self.win().ui.focus();
        }
        self.ai_follow_tab();
        // На вкладке настроек панель ИИ спрятана, при уходе с неё — снова на месте.
        self.apply_layout();
        // Прежняя ушла с экрана — в экономный режим памяти (пару сверяет `apply_layout`).
        if let Some(prev) = prev {
            self.sync_memory_level(prev);
        }
        // Вырезы под окнами интерфейса — только у страницы на экране.
        self.sync_holes();
        if self.win().fullscreen.is_on() {
            self.sync_fullscreen();
        }
        self.limit_live_tabs();
        self.session_dirty = true;
        self.push_state();
        // Вкладка, на которую перешли, могла ждать ответа на запрос разрешения.
        self.show_permission_ask();
        // Под открытым окном был снимок прежней вкладки.
        if self.win().overlay {
            let targets = self.snapshot_targets();
            let events = self.events.clone();
            let step = self.win_mut().snapshot.retake(targets, &events);
            self.snapshot_step(step);
        }
    }

    /// Создаёт webview для спящей вкладки.
    fn wake(&mut self, id: TabId) -> Result<()> {
        let Some(tab) = self.tabs.get(id) else {
            return Ok(());
        };
        if tab.webview.is_some() || tab.is_internal() {
            return Ok(());
        }
        let (url, ai, muted) = (tab.url.clone(), tab.ai, tab.engine_muted());
        // Масштаб сайта мог поменяться в другой вкладке, пока эта спала.
        let zoom = self.zoom.for_tab(&url, tab.private).unwrap_or(tab.zoom);
        let shown = self.tabs.is_active(id);
        // Вторая половина разделённого вида: на экране, но без клавиатуры и без
        // заглушки пробуждения (её интерфейс рисует только для активной).
        let side = !shown && self.tabs.is_shown(id);
        // Уснувшую страницу показываем, когда она нарисуется, а пока — заглушку
        // (см. `app/waking.rs`). Новую ссылку грузим на виду, как обычно.
        let waking = shown && tab.loaded;
        // Страница — в окне своей вкладки.
        let Some(at) = self
            .wins
            .iter()
            .position(|w| Some(w.id) == self.tabs.win_of(id))
        else {
            return Ok(());
        };
        let covered = self.wins[at].covered();
        let bounds = self.wins[at]
            .content
            .and_then(|rect| {
                self.page_places(&self.wins[at], rect, true)
                    .into_iter()
                    .find(|&(t, _)| t == id)
            })
            .map(|(_, place)| place)
            .or(self.wins[at].content)
            .unwrap_or_default();
        let spec = TabSpec {
            id,
            url: &url,
            bounds,
            visible: (shown || side) && !covered && !waking,
            focus: shown,
            look: self.look(),
            ai,
            muted,
            zoom,
            private: tab.private,
        };
        let webview =
            tab_webview::build_tab(&self.wins[at].window, &mut self.context, &self.events, spec)?;
        #[cfg(windows)]
        if !tab.private {
            tab_webview::watch_icons(&webview, id, self.events.clone());
        }
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.webview = Some(webview);
            tab.loading = true;
            tab.loaded = true;
            tab.waking = None;
            tab.zoom = zoom;
            // Звук прежней страницы до усыпления к новой не относится.
            tab.sound = Default::default();
        }
        // Проснулась в фоне («не усыплять» при запуске, ссылка в фоновую вкладку) —
        // сразу в экономном режиме, как вкладка, с которой ушли (см. `activate`).
        if !shown {
            self.sync_memory_level(id);
        }
        if waking {
            self.begin_waking(id);
        }
        Ok(())
    }

    fn navigate(&mut self, input: &str) -> Result<()> {
        if omnibox::is_history_address(input) {
            self.open_history_typed();
            return Ok(());
        }
        if self.open_typed_app(input) {
            return Ok(());
        }
        let Some(target) = omnibox::resolve_typed(input) else {
            return Ok(());
        };
        let Some(id) = self.active() else {
            return Ok(());
        };
        let prev = self.tabs.get(id).map(|t| t.url.clone()).unwrap_or_default();
        let url = self.untracked(target.into_url(self.settings.search()));
        // `data:` вкладка откроет, только если его набрал человек — это он.
        if url.starts_with("data:") {
            omnibox::allow_typed(id);
        }
        self.load_in_tab(id, url)?;
        self.mirror_search(id, &prev);
        Ok(())
    }

    fn load_in_tab(&mut self, id: TabId, url: String) -> Result<()> {
        if url == NEWTAB {
            self.park_if_busy(id);
        }
        // Человек ушёл с просыпающейся страницы: новую показываем сразу.
        self.end_waking(id);
        let Some(tab) = self.tabs.get_mut(id) else {
            return Ok(());
        };
        if url == NEWTAB {
            tab.url = url;
            tab.title.clear();
            tab.webview = None;
            tab.loading = false;
            tab.scroll = None;
            tab.sleep_requested = None;
            tab.keep_alive = false;
            self.session_dirty = true;
            self.push_state();
            return Ok(());
        }
        // Якорь на открытой странице: движок только прокрутит её, загрузки не будет.
        if let Some(webview) = &tab.webview
            && omnibox::same_document(&tab.url, &url)
        {
            tab.url = url.clone();
            webview.load_url(&url)?;
            let _ = webview.focus();
            self.session_dirty = true;
            self.push_state();
            return Ok(());
        }
        tab.title = display_title(&url);
        tab.url = url.clone();
        tab.loading = true;
        tab.loaded = false;
        tab.scroll = None;
        match &tab.webview {
            Some(webview) => {
                webview.load_url(&url)?;
                let _ = webview.focus();
            }
            None => {
                self.wake(id)?;
                if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
                    let _ = webview.focus();
                }
            }
        }
        self.session_dirty = true;
        self.push_state();
        Ok(())
    }

    fn new_tab(&mut self, input: Option<&str>) {
        if input.is_some_and(omnibox::is_history_address) {
            self.open_history(false);
            return;
        }
        if input.is_some_and(|i| self.open_typed_app(i)) {
            return;
        }
        let url = input
            .and_then(omnibox::resolve_typed)
            .map(|t| self.untracked(t.into_url(self.settings.search())))
            .unwrap_or_else(|| self.new_tab_url());
        let title = if url == NEWTAB {
            String::new()
        } else {
            display_title(&url)
        };
        let typed_data = url.starts_with("data:");
        let empty = url == NEWTAB;
        let parent = self.active();
        let (at, group) = self.tab_position(parent);
        let id = self
            .tabs
            .add_in_group(self.cur, url, title, false, at, group);
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.opener = parent;
        }
        if typed_data {
            omnibox::allow_typed(id);
        }
        self.ai_search_new_tab(id, input);
        if input.is_some() && self.settings.tab_flag("tabBackground") && parent.is_some() {
            let _ = self.wake(id);
            self.limit_live_tabs();
            self.session_dirty = true;
            self.push_state();
            return;
        }
        self.activate(id);
        if input.is_none() && !self.settings.tab_flag("tabFocusPage") {
            let _ = self.win().ui.focus();
            let _ = self.on_hotkey(Hotkey::FocusOmnibox);
        }
        if empty && self.settings.newtab_single {
            self.close_other_empty_tabs(id);
        }
    }

    /// Новая пустая вкладка закрывает прежние пустые в этом окне («Одна пустая
    /// вкладка», Настройки → Раскладка): сколько ни жми Ctrl+T, пустая — одна. Пустая —
    /// новая вкладка, в которой ничего не открывали (без страницы и истории), не
    /// закреплённая, не в группе и не половина разделённого вида: такие человек
    /// оставил нарочно. В «Недавно
    /// закрытые» они не попадают — возвращать там нечего.
    fn close_other_empty_tabs(&mut self, keep: TabId) {
        let Some(win) = self.tabs.win_of(keep) else {
            return;
        };
        // Только в полосе: пустая вкладка другого рабочего пространства — его, а не этого.
        let empty: Vec<TabId> = self
            .tabs
            .visible(win)
            .filter(|t| {
                t.id != keep
                    && t.is_newtab()
                    && t.webview.is_none()
                    && !t.pinned
                    && t.group.is_none()
                    && self.tabs.partner(t.id).is_none()
            })
            .map(|t| t.id)
            .collect();
        for id in empty {
            self.close_tab_with(id, false);
        }
    }

    fn close_tab(&mut self, id: TabId) {
        self.close_tab_with(id, true);
    }

    fn close_tab_with(&mut self, id: TabId, remember: bool) {
        self.close_tab_then(id, remember, None);
    }

    /// `prefer` — какую вкладку открыть вместо закрытой, если она ещё есть.
    fn close_tab_then(&mut self, id: TabId, remember: bool, prefer: Option<TabId>) {
        let (Some(index), Some(win)) = (self.tabs.index_of(id), self.tabs.win_of(id)) else {
            return;
        };
        // Закрывают и вкладку другого окна (диспетчер задач): дальше — в её окне.
        let back = self.cur;
        self.enter(win);
        let was_active = self.tabs.is_active(id);
        self.permissions_tab_gone(id);
        self.passwords_tab_gone(id);
        crate::adblock::forget(id);
        // Закрытые настройки, история, диспетчер задач и загрузки возвращают туда,
        // откуда их открыли.
        let own = self
            .tabs
            .get(id)
            .filter(|t| t.is_settings() || t.is_history() || t.is_tasks() || t.is_downloads());
        // Закрыли половину разделённого вида — вторая остаётся одна на экране.
        let side = self.tabs.partner(id);
        let shown_side = !was_active && self.tabs.is_shown(id);
        let prefer = prefer
            .or(own.and_then(|t| t.opener))
            .or(side)
            .or_else(|| was_active.then(|| self.after_close(id, index)).flatten());
        if was_active && own.is_some_and(|t| t.is_settings()) {
            self.leave_settings();
        }
        self.park_if_busy(id);
        let closed = self.tabs.remove(id, remember);
        self.ai_tab_closed(closed.as_ref().and_then(|t| t.ai_query.as_deref()));
        drop(closed);
        self.session_dirty = true;
        if self.tabs.count(win) == 0 && self.settings.tab_flag("tabKeepWindow") {
            self.new_tab(None);
        } else if self.tabs.count(win) == 0 {
            // Как в Chrome: последняя вкладка закрывает окно. Последнее окно закрывается
            // тем же путём, что и по кнопке ×: `shutdown` сохранит пустую сессию
            // (следующий запуск начнётся с новой вкладки) и список загрузок.
            self.close_window_now(win, false);
        } else if was_active {
            let next = prefer
                .filter(|&p| self.tabs.win_of(p) == Some(win))
                .or_else(|| self.tabs.successor_for(win, index));
            match next {
                Some(next) => self.activate(next),
                // Это была последняя вкладка пространства: в нём открывается новая.
                None => self.fill_space(win, index),
            }
            // Фокус был у закрытой страницы и пропал вместе с ней.
            self.focus_switched();
        } else {
            if shown_side {
                self.apply_layout();
                self.sync_holes();
            }
            self.push_state();
        }
        if !self.quit {
            self.enter(back);
        }
    }

    /// Кнопка настроек и Ctrl+,: вкладка настроек одна — есть, так переходим на неё,
    /// нет — открываем рядом с активной.
    fn open_settings(&mut self) {
        if !self.leave_private(SETTINGS) {
            return;
        }
        if let Some(id) = self.tabs.settings() {
            self.bring_tab(id);
            return;
        }
        let from = self.active();
        let id = self.tabs.add(
            self.cur,
            SETTINGS.into(),
            SETTINGS_TITLE.into(),
            false,
            None,
        );
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.opener = from;
        }
        self.activate(id);
    }

    /// Активные настройки закрываются: интерфейс плавно уберёт их лист, а webview
    /// под ним появятся после `settings_left` (или через [`SETTINGS_LEAVE_LIMIT`]).
    fn leave_settings(&mut self) {
        self.win_mut().settings_leaving = Some(Instant::now());
        self.send(&ToUi::SettingsLeave);
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(SETTINGS_LEAVE_LIMIT);
            let _ = events.send_event(UserEvent::SettingsLeft);
        });
    }

    fn settings_left(&mut self) {
        if self.win_mut().settings_leaving.take().is_some() {
            self.apply_layout();
        }
    }

    fn on_settings(&self) -> bool {
        self.active_tab().is_some_and(|t| t.is_settings())
    }

    /// Место панели ИИ. На вкладке настроек её нет: лист настроек занимает и её место.
    fn ai_bounds(&self) -> Option<Rect> {
        self.win().ai_rect.filter(|_| !self.on_settings())
    }

    /// Настройки, история и диспетчер задач — по одной на все окна: открывают их
    /// в другом окне — вкладка переезжает сюда.
    fn bring_tab(&mut self, id: TabId) {
        let win = self.cur;
        if self.tabs.win_of(id) == Some(win) {
            self.activate(id);
        } else {
            self.move_tab(id, win, None);
        }
    }

    fn restore_tab(&mut self) {
        match self.tabs.pop_closed(self.win().private) {
            Some(closed) => {
                // В своё окно, если оно ещё открыто, иначе — в это.
                let win = if self.win_by(closed.win).is_some() {
                    closed.win
                } else {
                    self.cur
                };
                // В свою группу: она ещё есть — к её вкладкам, нет — собирается заново.
                let group = closed
                    .group
                    .as_ref()
                    .filter(|_| !closed.pinned)
                    .map(|g| self.tabs.restore_group(win, g));
                let id = self.tabs.add_in_group(
                    win,
                    closed.url,
                    closed.title,
                    closed.ai,
                    Some(closed.index),
                    group,
                );
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.no_sleep = closed.no_sleep;
                    tab.volume = closed.volume;
                }
                if closed.pinned {
                    self.tabs.set_pinned(id, true);
                    self.tabs.move_to(id, closed.index);
                }
                // В своё пространство, если оно ещё есть: оно и откроется.
                self.tabs.join_space(id, closed.space);
                self.activate(id);
            }
            None => self.send(&ToUi::Toast {
                text: "Нет закрытых вкладок",
            }),
        }
    }

    fn on_title(&mut self, id: TabId, title: String) {
        let visible = self.tabs.is_shown(id);
        // Вкладка без webview: событие от уже выгруженной или припаркованной страницы.
        let Some(tab) = self.tabs.get_mut(id).filter(|t| t.webview.is_some()) else {
            return;
        };
        let title: String = title.chars().take(300).collect();
        let prev = tab.url.clone();
        // Адрес мог смениться без перезагрузки (history.pushState).
        if let Some(url) = tab.webview.as_ref().and_then(|w| w.url().ok())
            && (omnibox::is_navigable(&url) || crate::tabs::tools::is_source(&url))
            && url != "about:blank"
        {
            tab.url = crate::tabs::tools::keep_source(&tab.url, url);
        }
        // Фоновая уже загруженная страница может сбросить title при потере
        // видимости. Сохраняем название, которое человек видел перед сном.
        if !title.trim().is_empty() && (visible || tab.loading || tab.title.is_empty()) {
            tab.title = title;
            if !tab.private {
                self.history.retitle(&tab.url, &tab.title);
            }
        }
        self.session_dirty = true;
        self.mirror_search(id, &prev);
        self.push_state();
    }

    /// Переход во вкладке начался: полоска загрузки и крутилка на вкладке — сразу по
    /// клику, а не после первого ответа сайта (`on_load` с `started` — это уже он).
    #[cfg(windows)]
    fn on_navigating(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get_mut(id).filter(|t| t.webview.is_some()) else {
            return;
        };
        if tab.loading {
            return;
        }
        tab.loading = true;
        self.push_state();
    }

    fn on_load(&mut self, id: TabId, started: bool, url: String) {
        if self.tabs.get(id).is_none_or(|t| t.webview.is_none()) {
            return;
        }
        // Ушли со страницы: её запросы и «только сейчас» кончились.
        if started {
            self.permissions_tab_gone(id);
        }
        let Some(tab) = self.tabs.get_mut(id).filter(|t| t.webview.is_some()) else {
            return;
        };
        tab.loading = started;
        let prev = tab.url.clone();
        let blank = url == "about:blank";
        if (omnibox::is_navigable(&url) || crate::tabs::tools::is_source(&url)) && !blank {
            tab.url = crate::tabs::tools::keep_source(&tab.url, url);
        }
        // Исходный код (Ctrl+U) — тоже адрес вкладки, но не страница: без истории и перевода.
        let source = crate::tabs::tools::is_source(&tab.url);
        // Новая страница во вкладке начинает с полной громкости — даём ей громкость вкладки.
        Self::apply_volume(tab);
        if !started {
            // Вкладка, открытая ради загрузки, страницу так и не показала — в историю её не
            // пишем. Инкогнито в историю не пишется вовсе.
            if !blank && !source && !tab.private {
                self.history.record(&tab.url, &tab.title);
            }
            if let (Some(y), Some(webview)) = (tab.scroll.take(), &tab.webview) {
                script::run(webview, &format!("window.scrollTo(0,{y})"));
            }
        }
        self.session_dirty = true;
        // Записанное посещение — и страницам расширений (`chrome.history.onVisited`).
        #[cfg(windows)]
        if !started {
            self.extension_history_visited(id);
        }
        // Страница другого сайта — со своим масштабом.
        self.sync_page_zoom(id, started);
        if started {
            self.mirror_search(id, &prev);
        } else {
            // Загрузилась просыпающаяся страница: не ждём следующей проверки.
            self.on_waking(id, crate::tabs::waking::Event::Check);
        }
        self.push_state();
        if !source {
            self.translate_load(id, started);
        }
    }

    /// Двойной поиск работает и для поиска внутри самой страницы DuckDuckGo:
    /// как только активная вкладка перешла на результаты с новым запросом,
    /// тот же запрос уходит в AI Mode. `prev` — адрес вкладки до перехода:
    /// пробуждение и перезагрузка той же выдачи ИИ заново не спрашивают.
    fn mirror_search(&mut self, id: TabId, prev: &str) {
        if !self.settings.double_search || !self.tabs.is_active(id) {
            return;
        }
        let Some(query) = self.tabs.get(id).and_then(|t| self.settings.query(&t.url)) else {
            return;
        };
        if self.settings.query(prev).as_deref() == Some(query.as_str()) {
            return;
        }
        self.ai_search(id, &query);
    }

    // ---------- панель ИИ ----------

    fn open_ai(&mut self, query: Option<&str>) -> Result<()> {
        // Панели ИИ в окне инкогнито нет (см. `ai_command`).
        if self.win().private {
            return Ok(());
        }
        let look = self.look();
        let bounds = self.ai_bounds();
        // Панель одна: открывают в другом окне — она переезжает туда вместе с разговором.
        let at = self.wins.iter().position(|w| w.id == self.cur).unwrap_or(0);
        if self.ai_win != self.cur {
            if let Some(webview) = &self.ai.webview
                && tab_webview::reparent(webview, &self.wins[at].window).is_err()
            {
                self.ai.webview = None;
            }
            self.ai_win = self.cur;
        }
        self.ai.show(
            &self.wins[at].window,
            &mut self.context,
            &self.events,
            query,
            bounds,
            look,
        )?;
        // Через раскладку: поверх страницы на весь экран панель не показываем.
        self.apply_layout();
        Ok(())
    }

    /// Открепляет панель во вкладку. Вкладка — в профиле вкладок, не панели:
    /// там свой вход в Google, и разговор продолжится только через адрес.
    fn pop_out_ai(&mut self) {
        let url = self
            .ai
            .current_url()
            .unwrap_or_else(|| omnibox::AI_HOME.to_string());
        self.ai.hide();
        self.ai.webview = None;
        self.ai.mode = crate::ai_panel::follow::Mode::Closed;
        let id = self.tabs.add(self.cur, url, "AI Mode".into(), true, None);
        self.activate(id);
    }

    // ---------- загрузки ----------

    fn on_download(&mut self, event: DownloadEvent) {
        if let DownloadEvent::Progress { id, received, .. } = event {
            self.downloads.apply(event);
            if let Some(d) = self
                .downloads
                .get(id)
                .filter(|d| d.status == Status::Active)
            {
                self.send(&ToUi::DownloadProgress {
                    id,
                    received,
                    total: d.total,
                });
            }
            return;
        }
        // На Windows загрузку инкогнито узнаём по вкладке (на Linux — по окружению).
        let mut event = event;
        if let DownloadEvent::Started {
            tab: Some(tab),
            private,
            ..
        } = &mut event
        {
            *private |= self.tabs.is_private(*tab);
        }
        // С какой страницы файл и не повтор ли это со страницы загрузок.
        let origin = match &event {
            DownloadEvent::Started { id, url, tab, .. } => {
                Some(self.download_origin(*id, url, *tab))
            }
            _ => None,
        };
        let blank_tab = origin.as_ref().and_then(|o| o.tab);
        let text = self.downloads.apply(event).and_then(|d| match d.status {
            Status::Active if d.ask => Some(format!("Файл может быть опасен: {}", d.name())),
            Status::Active => Some(format!("Скачивается {}", d.name())),
            Status::Done => Some(format!("Скачано: {}", d.name())),
            // Отменил сам пользователь — сообщать незачем.
            Status::Cancelled => None,
            Status::Failed => Some(format!("{}: {}", d.error, d.name())),
        });
        if let Some(text) = text {
            self.send(&ToUi::Toast { text: &text });
        }
        if let Some(origin) = origin {
            self.download_origin_apply(origin);
        }
        if let Some(tab) = blank_tab {
            self.close_blank_tab(tab);
        }
        self.release_parked();
        self.push_downloads();
    }

    /// Сверяет идущие загрузки с их файлами: о части загрузок движок молчит
    /// (см. `downloads::poll`).
    fn poll_downloads(&mut self) {
        for event in downloads::poll() {
            self.on_download(event);
        }
    }

    /// Прячет webview вкладки, если она ещё что-то скачивает (см. `parked`).
    fn park_if_busy(&mut self, id: TabId) {
        if !self.downloads.is_busy(id) {
            return;
        }
        if let Some(webview) = self.tabs.get_mut(id).and_then(|t| t.webview.take()) {
            let _ = webview.set_visible(false);
            tab_webview::set_low_memory(&webview);
            self.parked.push((id, webview));
        }
    }

    fn release_parked(&mut self) {
        let downloads = &self.downloads;
        self.parked.retain(|(id, _)| downloads.is_busy(*id));
    }

    /// Ссылка с `target=_blank` или адрес файла в новой вкладке: страница так и не
    /// открылась, осталась пустая вкладка. Закрываем её, как Chrome; загрузка
    /// идёт дальше. Последнюю вкладку не закрываем — она становится новой.
    fn close_blank_tab(&mut self, id: TabId) {
        let blank = self.tabs.get(id).is_some_and(|t| {
            t.webview
                .as_ref()
                .and_then(|w| w.url().ok())
                .is_some_and(|u| u.is_empty() || u == "about:blank")
        });
        if !blank {
            return;
        }
        if self
            .tabs
            .win_of(id)
            .is_some_and(|win| self.tabs.count(win) > 1)
        {
            // Возвращаемся туда, где кликнули по ссылке, а не на соседнюю справа.
            let opener = self.tabs.get(id).and_then(|t| t.opener);
            self.close_tab_then(id, false, opener);
        } else if let Err(err) = self.load_in_tab(id, NEWTAB.into()) {
            eprintln!("вкладка загрузки: {err:#}");
        }
    }

    fn download_action(&mut self, id: u64, action: fn(&Path) -> Result<()>) {
        let Some(path) = self.downloads.get(id).map(|d| d.path.clone()) else {
            return;
        };
        if let Err(err) = action(&path) {
            self.toast_error(&err);
            // Файл могли удалить: список покажет это.
            self.push_downloads();
        }
    }

    fn toast_error(&self, err: &anyhow::Error) {
        let text = format!("{err:#}");
        let mut chars = text.chars();
        let text: String = match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => text.clone(),
        };
        self.send(&ToUi::Toast { text: &text });
    }

    /// Список загрузок окнам: загрузки инкогнито видны только в окнах инкогнито.
    fn push_downloads(&self) {
        if self.only.is_some() {
            let win = self.win();
            windows::send_ui(&win.ui, &self.downloads_view(win.private));
            return;
        }
        for win in &self.wins {
            windows::send_ui(&win.ui, &self.downloads_view(win.private));
        }
    }

    fn downloads_view(&self, private: bool) -> ToUi<'_> {
        let items = self
            .downloads
            .iter()
            .filter(|d| private || !d.private)
            .map(|d| DownloadView {
                id: d.id,
                name: d.name(),
                url: d.url.clone(),
                received: d.received,
                total: d.total,
                status: d.status,
                paused: d.paused,
                error: d.error.clone(),
                at: d.at,
                ended: d.ended,
                page: d.page.clone(),
                exists: d.status != Status::Done || d.path.exists(),
                ask: d.ask,
                disguised: d.disguised && d.program,
            })
            .collect();
        ToUi::Downloads {
            items,
            can_cancel: downloads::CAN_CANCEL,
            can_pause: downloads::CAN_PAUSE,
            can_drag: downloads::drag::CAN_DRAG,
        }
    }

    // ---------- закладки, импорт, ссылки извне ----------

    fn toggle_bookmark(&mut self) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.is_internal() {
            return;
        }
        let (url, title) = (tab.url.clone(), tab.title.clone());
        let added = self.bookmarks.toggle(&url, &title);
        if let Err(err) = self.bookmarks.save(&self.paths) {
            eprintln!("закладки не сохранены: {err:#}");
        }
        let text = if added {
            "Добавлено в закладки"
        } else {
            "Закладка удалена"
        };
        self.send(&ToUi::Toast { text });
        self.push_bookmarks();
        self.push_state();
    }

    /// Импорт читает файлы браузера в фоновом потоке, чтобы окно не подвисало.
    /// По одному браузеру за раз: интерфейс сам не даёт начать второй.
    fn start_import(&mut self, browser: Browser) {
        if self.importing {
            return;
        }
        self.importing = true;
        let (paths, events) = (self.paths.clone(), self.events.clone());
        std::thread::spawn(move || {
            let result = import::import(browser, &paths).map_err(|e| format!("{e:#}"));
            let _ = events.send_event(UserEvent::Imported(browser, result));
        });
    }

    fn finish_import(&mut self, browser: Browser, result: Result<import::Imported, String>) {
        self.importing = false;
        match result {
            Ok(data) => {
                let bookmarks = self.bookmarks.merge(data.bookmarks);
                let history = self.history.merge(data.history);
                let _ = self.bookmarks.save(&self.paths);
                let _ = self.history.save_if_dirty(&self.paths);
                if bookmarks > 0 {
                    self.push_bookmarks();
                }
                if bookmarks + history > 0 {
                    crate::stats::imported();
                }
                self.send(&ToUi::Imported {
                    ok: true,
                    browser,
                    name: browser.name(),
                    profile: &data.profile,
                    bookmarks,
                    history,
                    error: "",
                });
                self.push_state();
            }
            Err(error) => self.send(&ToUi::Imported {
                ok: false,
                browser,
                name: browser.name(),
                profile: "",
                bookmarks: 0,
                history: 0,
                error: &error,
            }),
        }
    }

    /// Адреса из командной строки: ссылки из других программ, файлы .html.
    fn open_external(&mut self, args: &[String]) {
        // Ссылка может оказаться файлом: тогда её пустая вкладка закроется
        // и вернёт туда, где был пользователь (при запуске — на вкладку из сессии).
        let from = self.active();
        for arg in args {
            let path = std::path::Path::new(arg);
            let file = path.is_absolute() && path.exists();
            // `mailto:`, `tg:` и другие ссылки на приложения — как набранные в адресной
            // строке: открываются программой (опасные схемы — нет), а не ищутся.
            // Windows сама передаёт Axiom только веб-адреса и файлы, такие ссылки
            // приходят от программы, которая запустила `axiom.exe` с ней.
            if !file && self.open_typed_app(arg) {
                continue;
            }
            let url = if file {
                Url::from_file_path(path).ok().map(String::from)
            } else {
                omnibox::resolve(arg).map(|t| self.untracked(t.into_url(self.settings.search())))
            };
            if let Some(url) = url.filter(|u| u != NEWTAB) {
                let id = self
                    .tabs
                    .add(self.cur, url.clone(), display_title(&url), false, None);
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.opener = from;
                }
                self.activate(id);
            }
        }
    }

    // ---------- настройки ----------

    /// Подсказки адресной строки на набранное: закладки, история и прошлые запросы
    /// сразу, подсказки поисковой системы — сразу из памяти или когда она ответит.
    fn suggest(&mut self, q: &str) {
        let mut items = self.bookmarks.search(q, 3);
        for hit in self.history.search(q, 8) {
            if items.len() >= 7 {
                break;
            }
            if !items.iter().any(|s| s.url == hit.url) {
                items.push(hit);
            }
        }
        let searches = self.history.searches(q, &self.settings.search_custom, 3);
        self.send(&ToUi::Suggestions { q, items, searches });
        let remote = if self.settings.search_suggest {
            self.suggest
                .ask(self.settings.search_engine, q, &self.events)
        } else {
            Some(Vec::new())
        };
        if let Some(items) = remote {
            self.send(&ToUi::Completions {
                q: q.trim(),
                items: &items,
            });
        }
    }

    fn show_profiles(&self) {
        match crate::profiles::state(&self.paths.root) {
            Ok((names, active)) => self.send(&ToUi::Profiles { names, active }),
            Err(e) => self.toast_error(&e.into()),
        }
    }

    fn save_settings(&mut self, mut incoming: ipc::SettingsIn) {
        let old_choice = self.settings.proxy_choice();
        let rejected = match incoming
            .proxy_custom
            .as_deref()
            .map(crate::net::address::parse)
        {
            Some(Err(err)) => {
                incoming.proxy_custom = None;
                Some(format!("Прокси не применён: {err}"))
            }
            _ => None,
        };
        let engine = incoming.search_engine;
        let (agent, referer) = (incoming.user_agent, incoming.referer);
        let sent_sites = incoming.no_sleep_sites.clone();
        let old_sites = self.settings.no_sleep_sites.clone();
        let old_frequent = self.settings.newtab_frequent;
        let old_tiles = self.settings.show_tiles();
        let home_requested = incoming
            .home_page
            .as_ref()
            .is_some_and(|url| !url.is_empty());
        let old_icon = window_icon::selected(&self.settings);
        let old_opacity = (frosted(&self.settings), window_opacity(&self.settings));
        self.settings.apply(incoming);
        let opacity = (frosted(&self.settings), window_opacity(&self.settings));
        if opacity != old_opacity {
            for win in &self.wins {
                if !win.private && !apply_surface(&win.window, &win.ui, &self.settings) {
                    self.send(&ToUi::Toast {
                        text: "Windows не смогла применить прозрачность",
                    });
                    break;
                }
            }
        }
        let new_icon = window_icon::selected(&self.settings);
        if new_icon != old_icon {
            let icon = window_icon::load(new_icon);
            for win in &self.wins {
                window_icon::apply(&win.window, icon.clone());
            }
        }
        crate::reports::set_auto(self.settings.crash_reports);
        crate::stats::set_enabled(self.settings.usage_stats && self.settings.onboarded);
        if !self.settings.search_suggest {
            self.suggest.forget();
        }
        let beta = self
            .settings
            .beta_channel(crate::update::Version::current().is_beta());
        if self.updater.set_beta(beta) {
            self.push_update(false);
        }
        crate::stats::set_beta(self.updater.beta());
        // Свой адрес поиска без %s или не http(s) настройки заменили на DuckDuckGo,
        // негодные свой User-Agent и Referer — на «как есть».
        let rejected = rejected
            .or_else(|| {
                (home_requested && self.settings.home_page.is_empty()).then(|| {
                    "Адрес главной страницы не подошёл. Включена встроенная страница".to_string()
                })
            })
            .or_else(|| {
                (self.settings.search_engine != engine)
                    .then(|| "Свой адрес поиска не подошёл: нужен http(s) и %s".to_string())
            })
            .or_else(|| {
                (agent == Some(Agent::Custom) && self.settings.user_agent != Agent::Custom).then(
                    || "Свой User-Agent не подошёл: латиница, цифры и знаки, до 512".to_string(),
                )
            })
            .or_else(|| {
                (referer == Some(Referer::Custom) && self.settings.referer != Referer::Custom)
                    .then(|| "Свой Referer не подошёл: нужен адрес сайта".to_string())
            });
        self.sync_tracking();
        self.sync_identity();
        if self.settings.proxy_choice() != old_choice {
            self.proxy_choice_changed();
        }
        self.sync_adblock();
        self.ai.set_google_header(self.settings.ai_google_header);
        if self.settings.no_sleep_sites != old_sites {
            self.sites_changed();
        }
        // Список сайтов настройки привели к своему виду: интерфейс показывает его.
        if sent_sites.is_some_and(|sites| sites != self.settings.no_sleep_sites) {
            self.send(&ToUi::NoSleepSites {
                sites: &self.settings.no_sleep_sites,
            });
        }
        self.limit_live_tabs();
        self.sync_spaces_setting();
        // Частые сайты включили или выключили — открытая новая вкладка меняет плитки сразу.
        if self.settings.newtab_frequent != old_frequent || self.settings.show_tiles() != old_tiles
        {
            self.push_state();
        }
        self.persist_settings();
        self.settings_to_other_windows();
        if let Some(text) = rejected {
            // Интерфейс держит отклонённый адрес у себя и слал бы его с каждым
            // сохранением — возвращаем ему настоящие настройки.
            self.send(&ToUi::Settings {
                settings: &self.settings,
            });
            self.send(&ToUi::Toast { text: &text });
        }
    }

    // ---------- прокси (WARP) ----------

    /// «Настройки → Прокси»: другой источник, адрес своего прокси или IPv6 в WARP.
    fn proxy_choice_changed(&mut self) {
        let choice = self.settings.proxy_choice();
        match self.net.reconfigure(&choice, self.settings.proxy_on) {
            Reconf::Applied => {}
            Reconf::Restart => {
                // Прокси движку дают только при запуске: окошко щита скажет
                // «Перезапускаю Axiom», потом окно закроется и откроется снова.
                self.send(&ToUi::Toast {
                    text: "Axiom перезапустится, чтобы подключить прокси",
                });
                self.restart_soon();
            }
        }
        self.push_proxy();
    }

    /// Умер браузерный процесс WebView2 (отчёты №148, №195–201, №217, №225): окно и
    /// вкладки остались мёртвыми, а каждое обращение к ним — `0x8007139F`. Поднять
    /// движок в том же процессе нельзя (окружение одно на весь запуск), поэтому Axiom
    /// закрывается как обычно — вкладки сохраняются — и запускается заново. Отчёт о
    /// падении успевает записаться: выход — после его паузы. Если движок умер в первые
    /// полминуты, по кругу не перезапускаемся — пусть человек увидит, что случилось.
    fn on_engine_lost(&mut self) {
        const TOO_SOON: Duration = Duration::from_secs(30);
        if self.restart || self.quit {
            return;
        }
        if self.started.elapsed() < TOO_SOON {
            eprintln!("движок WebView2 умер сразу после запуска — Axiom не перезапускается");
            return;
        }
        eprintln!("движок WebView2 умер — Axiom перезапускается, вкладки сохранены");
        self.restart = true;
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(crate::reports::CLOSE_GRACE + Duration::from_millis(500));
            let _ = events.send_event(UserEvent::Quit);
        });
    }

    /// Закрыть окно через полторы секунды и запустить Axiom заново.
    fn restart_soon(&mut self) {
        self.restart = true;
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let _ = events.send_event(UserEvent::Quit);
        });
    }

    /// Кнопка на панели.
    fn toggle_proxy(&mut self, on: bool) {
        match self.net.set_on(on) {
            Toggle::Changed => {
                // AXIOM_PROXY — на один запуск: его «включён» не сохраняем.
                if !self.net.is_env() {
                    self.settings.proxy_on = on;
                    self.persist_settings();
                }
                let text = if on {
                    format!("Прокси включён: вкладки идут через {}", self.net.target())
                } else {
                    "Прокси выключен: вкладки идут напрямую".to_string()
                };
                self.send(&ToUi::Toast { text: &text });
            }
            Toggle::NeedsRestart => self.send(&ToUi::Toast {
                text: "Прокси заработает после перезапуска Axiom",
            }),
            // Окошко кнопки само предложит поставить WARP.
            Toggle::NeedsSetup | Toggle::Same => {}
        }
        self.push_proxy();
    }

    /// Событие WARP: шаг установки, её итог, туннель.
    fn on_warp(&mut self, event: crate::net::WarpEvent) {
        match self.net.on_warp(event) {
            After::Nothing => return,
            After::Show => {}
            After::Ready => {
                self.settings.proxy_on = true;
                self.persist_settings();
                self.send(&ToUi::Toast {
                    text: "WARP включён: вкладки идут через Cloudflare",
                });
            }
            After::Restart => {
                // Движок запущен без релея — прокси ему на ходу не дать. Окошко кнопки
                // успевает сказать «Перезапускаю Axiom», потом окно закрывается.
                self.settings.proxy_on = true;
                self.persist_settings();
                self.restart_soon();
            }
            After::Lost => self.send(&ToUi::Toast {
                text: "WARP отключился — страницы не откроются, пока он не подключится снова или пока его не выключат",
            }),
        }
        self.push_proxy();
    }

    /// Релей заметил, что прокси перестал или снова начал отвечать.
    fn on_proxy_health(&mut self, health: crate::net::Health) {
        // У WARP о туннеле говорит он сам (`on_warp`).
        if health == crate::net::Health::Down && self.net.active() && self.net.is_custom() {
            let text = format!(
                "Прокси {} не отвечает — страницы не откроются, пока он не заработает или пока его не выключат",
                self.net.target()
            );
            self.send(&ToUi::Toast { text: &text });
        }
        self.push_proxy();
    }

    /// После выхода запустить Axiom заново (поставили WARP).
    pub fn wants_restart(&self) -> bool {
        self.restart
    }

    fn push_proxy(&self) {
        self.send(&ToUi::Proxy(self.net.view()));
    }

    /// Настройки поменяли в этом окне: интерфейсы остальных окон — по ним же (вид,
    /// раскладка, обои). Своему не шлём: он и так их знает, а ввод в поле не собьётся.
    fn settings_to_other_windows(&self) {
        for win in self.wins.iter().filter(|w| w.id != self.cur) {
            windows::send_ui(
                &win.ui,
                &ToUi::Settings {
                    settings: &self.settings,
                },
            );
        }
    }

    fn persist_settings(&self) {
        if let Err(err) = self.settings.save(&self.paths) {
            eprintln!("настройки не сохранены: {err:#}");
        }
    }

    // ---------- полный экран ----------

    /// Страница развернула элемент на весь экран или свернула его (в том числе по Esc).
    fn on_page_fullscreen(&mut self, owner: Owner, on: bool) {
        if !on {
            if self.win().fullscreen.page == Some(owner) {
                self.win_mut().fullscreen.page = None;
                self.sync_fullscreen();
            }
            return;
        }
        let shown = match owner {
            Owner::Tab(id) => self.tabs.is_shown(id),
            Owner::Ai => self.ai.open,
        };
        if !shown {
            // Невидимая страница не может занять собой весь экран.
            self.exit_page(owner);
            return;
        }
        // Видео во второй половине разделённого вида: она становится активной
        // и одна уходит на весь экран.
        if let Owner::Tab(id) = owner
            && !self.tabs.is_active(id)
        {
            self.activate(id);
        }
        if let Some(old) = self.win().fullscreen.page.filter(|&o| o != owner) {
            self.exit_page(old);
        }
        self.win_mut().fullscreen.page = Some(owner);
        self.sync_fullscreen();
    }

    /// F11: включает режим или выходит из любого полного экрана.
    fn toggle_fullscreen(&mut self) {
        if self.win().fullscreen.is_on() {
            self.leave_fullscreen();
            return;
        }
        if self.active_tab().is_some_and(|t| t.webview.is_some()) {
            self.win_mut().fullscreen.browser = true;
            self.sync_fullscreen();
        } else {
            self.send(&ToUi::Toast {
                text: "Откройте сайт, чтобы развернуть его на весь экран",
            });
        }
    }

    fn leave_fullscreen(&mut self) {
        if let Some(owner) = self.win_mut().fullscreen.page.take() {
            self.exit_page(owner);
        }
        self.win_mut().fullscreen.browser = false;
        self.sync_fullscreen();
    }

    fn exit_page(&self, owner: Owner) {
        let webview = match owner {
            Owner::Tab(id) => self.tabs.get(id).and_then(|t| t.webview.as_ref()),
            Owner::Ai => self.ai.webview.as_ref(),
        };
        if let Some(webview) = webview {
            fullscreen::exit_page(webview);
        }
    }

    /// Приводит окно и раскладку к `fullscreen` окна. Страница, которую больше
    /// не видно (переключили или закрыли вкладку, спрятали панель ИИ), выходит
    /// из полного экрана: окно не должно остаться без рамки и без интерфейса.
    fn sync_fullscreen(&mut self) {
        let visible = match self.win().fullscreen.page {
            Some(Owner::Tab(id)) => {
                self.active() == Some(id) && self.tabs.get(id).is_some_and(|t| t.webview.is_some())
            }
            Some(Owner::Ai) => {
                self.ai.open
                    && self.ai.webview.is_some()
                    && self.ai_win == self.cur
                    && !self.on_settings()
            }
            None => true,
        };
        if !visible && let Some(owner) = self.win_mut().fullscreen.page.take() {
            self.exit_page(owner);
        }
        // F11 растягивает страницу, а новая вкладка — это сам интерфейс.
        if self.win().fullscreen.browser && !self.active_tab().is_some_and(|t| t.webview.is_some())
        {
            self.win_mut().fullscreen.browser = false;
        }
        let on = self.win().fullscreen.is_on();
        let window = &self.win().window;
        let entering = on && window.fullscreen().is_none();
        window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
        self.apply_layout();
        if entering {
            // Фокус мог остаться в спрятанном интерфейсе — тогда Esc и клавиши
            // уходили бы туда, а не странице.
            let webview = match self.win().fullscreen.page {
                Some(Owner::Ai) => self.ai.webview.as_ref(),
                _ => self.active_tab().and_then(|t| t.webview.as_ref()),
            };
            if let Some(webview) = webview {
                let _ = webview.focus();
            }
        }
        self.sync_holes();
    }

    // ---------- раскладка и окно ----------

    fn apply_layout(&self) {
        let win = self.win();
        // На весь экран: страница на всё окно поверх интерфейса, остальное спрятано.
        let full = win.fullscreen.is_on().then(|| full_bounds(&win.window));
        let ai_full = win.fullscreen.page == Some(Owner::Ai);
        let covered = self.covered();
        let visible = if full.is_some() { !ai_full } else { !covered };
        // Страницы на экране: активная, а в разделённом виде — обе половины. Видео
        // одной половины на весь экран — только она (F11 делит весь экран на двоих).
        let page_full = matches!(win.fullscreen.page, Some(Owner::Tab(_)));
        let places = match full.or(win.content) {
            Some(rect) if page_full => self.active().map(|a| (a, rect)).into_iter().collect(),
            Some(rect) => self.page_places(win, rect, full.is_none()),
            None => Vec::new(),
        };
        let side = places
            .iter()
            .map(|&(id, _)| id)
            .find(|&id| Some(id) != self.active());
        let old = win.shown_side.replace(side);
        let shown = visible && !places.is_empty();
        let was_shown = win.pages_shown.replace(shown);
        if side.is_some() && shown && (old != side || !was_shown) {
            win.side_since.set(Some(Instant::now()));
        }
        // Половина, что была на экране, а теперь нет: пару разъединили, открыли вкладку
        // вне её, видео второй половины ушло на весь экран.
        if let Some(old) = old
            && Some(old) != side
            && Some(old) != self.active()
            && self.tabs.win_of(old) == Some(win.id)
            && let Some(webview) = self.tabs.get(old).and_then(|t| t.webview.as_ref())
        {
            let _ = webview.set_visible(false);
        }
        if places.is_empty()
            && let Some(tab) = self.active_tab()
            && let Some(webview) = &tab.webview
        {
            let _ = webview.set_visible(visible && tab.page_visible());
        }
        let on_screen: Vec<TabId> = places.iter().map(|&(id, _)| id).collect();
        for (id, place) in places {
            if let Some(tab) = self.tabs.get(id)
                && let Some(webview) = &tab.webview
            {
                tab_webview::set_bounds(webview, place);
                let _ = webview.set_visible(visible && tab.page_visible());
            }
        }
        // Экономный режим памяти — по тому, что теперь на экране: пару могли собрать
        // или разъединить и без переключения вкладки.
        for id in old.into_iter().chain(on_screen) {
            self.sync_memory_level(id);
        }
        // Панель ИИ — только в своём окне.
        if self.ai_win == win.id {
            match full {
                Some(rect) => self.ai.place(ai_full.then_some(rect), false),
                None => self.ai.place(self.ai_bounds(), covered),
            }
        }
        // Остров с видео — выше показанной вкладки.
        self.raise_mini();
    }

    /// Webview спрятаны под окном интерфейса: окно открыто, и снимок уже
    /// на их месте (или его не будет). Или уходит лист закрытых настроек.
    fn covered(&self) -> bool {
        self.win().covered()
    }

    /// Окно интерфейса поверх контента открылось или закрылось.
    fn set_overlay(&mut self, open: bool) {
        #[cfg(windows)]
        if open {
            self.close_extension_popup();
        }
        self.win_mut().overlay = open;
        if open
            && let Some(show) = &self.mini
            && self.tabs.win_of(show.id) == Some(self.cur)
        {
            show.stop();
        }
        let events = self.events.clone();
        if open {
            // Webview прячутся, когда интерфейс положит на их место снимок.
            let targets = self.snapshot_targets();
            let step = self.win_mut().snapshot.begin(targets, &events);
            self.snapshot_step(step);
        } else {
            // Сначала webview снова на экране, потом интерфейс убирает снимок.
            let view = self.win_mut().snapshot.end();
            self.apply_layout();
            self.send(&ToUi::Snapshot(view));
        }
    }

    fn snapshot_step(&self, step: snapshot::Step) {
        match step {
            snapshot::Step::Wait => {}
            snapshot::Step::Show(view) => self.send(&ToUi::Snapshot(view)),
            snapshot::Step::Hide(view) => {
                self.apply_layout();
                if let Some(view) = view {
                    self.send(&ToUi::Snapshot(view));
                }
            }
        }
    }

    /// Нативные webview, которые сейчас на экране: страница активной вкладки, вторая
    /// половина разделённого вида и панель ИИ.
    fn snapshot_targets(&self) -> Vec<snapshot::Target> {
        let page = self
            .active_tab()
            .filter(|t| !t.is_waking())
            .and_then(|t| snapshot::target(t.webview.as_ref()?, Part::Page, Some(t.id)));
        // Вторая половина разделённого вида — своим снимком на своём месте.
        let side = self
            .active()
            .and_then(|a| self.tabs.partner(a))
            .and_then(|id| self.tabs.get(id))
            .filter(|t| !t.is_waking())
            .and_then(|t| snapshot::target(t.webview.as_ref()?, Part::Side, Some(t.id)));
        let ai = self
            .ai
            .webview
            .as_ref()
            .filter(|_| self.ai.open && self.ai_win == self.cur && self.ai_bounds().is_some())
            .and_then(|w| snapshot::target(w, Part::Ai, None));
        page.into_iter().chain(side).chain(ai).collect()
    }

    fn on_resize(&mut self) {
        #[cfg(windows)]
        if self.extension_popup_win == self.cur {
            self.close_extension_popup();
        }
        let win = self.win();
        // Окно могло переехать на монитор с другим масштабом.
        tab_webview::pin_scale(&win.ui, win.window.scale_factor());
        tab_webview::fill_window(&win.ui, full_bounds(&win.window));
        // Окно разворачивается на монитор не сразу, а размер монитора может смениться.
        if win.fullscreen.is_on() {
            self.apply_layout();
        }
        // Resized приходит на каждый шаг перетаскивания рамки — шлём только перемену.
        let win = self.win();
        if win.maximized != Some(win.window.is_maximized()) {
            self.push_window_state();
        }
        self.redock_mini();
    }

    /// Окно переехало: остров с видео — дочернее окно и едет сам, но мышь мы
    /// отслеживаем в координатах экрана.
    fn on_moved(&mut self) {
        self.redock_mini();
    }

    /// Активная вкладка закрылась или её сменили с клавиатуры (Ctrl+Tab, Ctrl+1…9):
    /// клавиатура — новой активной вкладке, как в Chrome. Без этого после Ctrl+W
    /// фокус пропадал вместе с закрытой страницей, и следующее Ctrl+W никто
    /// не получал; после Ctrl+Tab клавиши шли спрятанной странице.
    fn focus_switched(&self) {
        let page = self.active_tab().is_some_and(|t| !t.is_internal());
        if page && !self.covered() {
            self.focus_active_page();
        } else {
            let _ = self.win().ui.focus();
        }
    }

    /// Клавиатура досталась самому окну, а вернуть её туда, где она была, нельзя
    /// (`hotkeys::install_window`): отдать её странице активной вкладки или интерфейсу.
    /// Сочетания у самого окна никто не ловит, и Ctrl+Tab молчал бы до щелчка мышью.
    #[cfg(windows)]
    fn keyboard_from_window(&self) {
        let win = &self.win().window;
        if !crate::tabs::webview::test_mode() && crate::ui::hotkeys::keyboard_on(win) {
            self.focus_switched();
        }
    }

    /// Клавиатура — странице активной вкладки, если она на экране.
    fn focus_active_page(&self) {
        if self.covered() || crate::tabs::webview::test_mode() {
            return;
        }
        if let Some(tab) = self.active_tab()
            && !tab.is_internal()
            && tab.page_visible()
            && let Some(webview) = &tab.webview
        {
            let _ = webview.focus();
        }
    }

    fn show_window(&mut self) {
        let win = self.win_mut();
        if !win.shown {
            win.shown = true;
            if crate::tabs::webview::test_mode() {
                show_inactive(&win.window);
            } else {
                win.window.set_visible(true);
                win.window.set_focus();
            }
        }
    }

    fn push_window_state(&mut self) {
        let win = self.win_mut();
        let maximized = win.window.is_maximized();
        win.maximized = Some(maximized);
        self.send(&ToUi::Window { maximized });
    }

    fn find(&self, query: &str, backwards: bool) {
        let Some(webview) = self.active_tab().and_then(|t| t.webview.as_ref()) else {
            return;
        };
        if query.is_empty() {
            script::run(webview, "window.getSelection()?.removeAllRanges()");
            return;
        }
        let Ok(q) = serde_json::to_string(query) else {
            return;
        };
        let js = format!("window.find({q}, false, {backwards}, true)");
        let events = self.events.clone();
        script::ask(webview, &js, move |result| {
            let _ = events.send_event(UserEvent::FindResult(result.trim() == "true"));
        });
    }

    // ---------- память: усыпление ----------

    fn on_tick(&mut self) {
        self.updater.tick(self.settings.check_updates, &self.events);
        if self.adblock.tick() {
            self.push_adblock();
        }
        crate::reports::tick();
        // Страховка: webview страницы на весь экран мог пропасть без нашего ведома.
        let full: Vec<WinId> = self
            .wins
            .iter()
            .filter(|w| w.fullscreen.is_on())
            .map(|w| w.id)
            .collect();
        for win in full {
            self.enter(win);
            self.sync_fullscreen();
        }
        self.drop_unanswered();
        let idle = self.idle_limit();
        self.sleep_idle_tabs(idle);
        self.limit_live_tabs();
        self.prune_permission_asks();
        self.passwords_tick();
        #[cfg(windows)]
        self.drop_idle_extension_host();
        // Скачивание из панели ИИ прервалось бы вместе с её webview.
        if !self.downloads.busy_untracked() {
            self.ai.sleep_if_idle(idle);
        }
        if self.session_dirty {
            self.save_session();
        }
        if std::mem::take(&mut self.settings_dirty) {
            self.persist_settings();
        }
        if let Err(err) = self.downloads.save_if_dirty(&self.paths) {
            eprintln!("список загрузок не сохранён: {err:#}");
        }
        if let Err(err) = self.history.save_if_dirty(&self.paths) {
            eprintln!("история не сохранена: {err:#}");
        }
        self.zoom.save_if_dirty(&self.paths);
    }

    /// Через сколько бездействия усыплять фоновые вкладки и спрятанную панель ИИ:
    /// `sleep_minutes`, а когда системе не хватает памяти — через минуту.
    /// `None` — усыпление выключено.
    fn idle_limit(&self) -> Option<Duration> {
        let minutes = self.settings.sleep_minutes;
        if minutes == 0 {
            return None;
        }
        let limit = Duration::from_secs(u64::from(minutes) * 60);
        Some(if system::memory::is_low() {
            limit.min(sleep::LOW_MEMORY_IDLE)
        } else {
            limit
        })
    }

    /// Усыпляет вкладки, которые не открывали дольше `limit`.
    fn sleep_idle_tabs(&mut self, limit: Option<Duration>) {
        let Some(limit) = limit else {
            return;
        };
        let idle: Vec<TabId> = self
            .sleep_candidates()
            .into_iter()
            .filter(|(seen, _)| seen.elapsed() >= limit)
            .map(|(_, id)| id)
            .collect();
        for id in idle {
            self.request_sleep(id);
        }
    }

    /// Держит загруженными не больше `live_tabs` фоновых вкладок:
    /// лишние, которые открывали давнее всего, засыпают сразу.
    fn limit_live_tabs(&mut self) {
        let keep = self.settings.live_tabs as usize;
        if keep == 0 {
            return;
        }
        let candidates = self.sleep_candidates();
        // Вкладки, которые усыплять нельзя (черновик, звук, загрузка, «не усыплять»), всё
        // равно живые и занимают место в лимите: вместо них засыпают следующие по давности.
        // Активные вкладки окон — на экране, они не в счёт.
        let live = self
            .tabs
            .iter()
            .filter(|t| {
                !self.tabs.is_shown(t.id) && t.webview.is_some() && t.sleep_requested.is_none()
            })
            .count();
        let keep = sleep::room(keep, live, candidates.len());
        for id in sleep::excess(candidates, keep) {
            self.request_sleep(id);
        }
    }

    /// Загруженные фоновые вкладки, которые можно усыпить: без звука, без недописанного
    /// текста, без идущих загрузок, без «не усыплять» (у вкладки или её сайта)
    /// и без уже отправленного запроса.
    fn sleep_candidates(&self) -> Vec<(Instant, TabId)> {
        let sites = &self.settings.no_sleep_sites;
        self.tabs
            .iter()
            // На экране — активные вкладки окон и вторые половины их пар.
            .filter(|t| !self.tabs.is_shown(t.id) && t.may_sleep(sites))
            .filter(|t| !self.downloads.is_busy(t.id))
            .filter(|t| {
                t.webview
                    .as_ref()
                    .is_some_and(|w| !tab_webview::is_playing_audio(w))
                    // Движок «молчит» и в паузе между фразами: вкладку, у которой горит
                    // значок звука, тоже не усыпляем (см. `tabs::sound`).
                    && !(tab_webview::AUDIO_KEEPS_AWAKE && t.sound.on())
            })
            .map(|t| (t.last_active, t.id))
            .collect()
    }

    /// Спрашивает страницу о прокрутке и недописанном тексте; ответ придёт в `finish_sleep`.
    fn request_sleep(&mut self, id: TabId) {
        let events = self.events.clone();
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let Some(webview) = &tab.webview else {
            return;
        };
        let asked = script::ask(webview, sleep::PROBE, move |raw| {
            let _ = events.send_event(UserEvent::SleepChecked(id, PageState::parse(&raw)));
        });
        if asked {
            tab.sleep_requested = Some(Instant::now());
        } else {
            tab.webview = None;
            self.push_state();
        }
    }

    /// Страница не ответила за целый тик (зависла) — усыпляем без позиции прокрутки.
    fn drop_unanswered(&mut self) {
        let mut changed = false;
        let downloads = &self.downloads;
        let sites = &self.settings.no_sleep_sites;
        for tab in self.tabs.iter_mut() {
            if !tab.sleep_requested.is_some_and(|at| at.elapsed() >= TICK) {
                continue;
            }
            tab.sleep_requested = None;
            // Пока ждали ответа, в странице началась загрузка или вкладка ушла на сайт
            // из списка «не усыплять» — не усыпляем.
            if !downloads.is_busy(tab.id) && !tab.kept_awake(sites) {
                tab.webview = None;
                changed = true;
            }
        }
        if changed {
            self.push_state();
        }
    }

    fn finish_sleep(&mut self, id: TabId, page: PageState) {
        // Усыпил человек (диспетчер задач): «не усыплять» его не держит.
        let manual = self.tasks.manual_sleep.remove(&id);
        let active = self.tabs.is_shown(id);
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if active || tab.sleep_requested.is_none() {
            return;
        }
        tab.sleep_requested = None;
        // Пока страница отвечала, в ней началась загрузка или открылся сайт
        // из списка «не усыплять».
        if self.downloads.is_busy(id) || (!manual && tab.kept_awake(&self.settings.no_sleep_sites))
        {
            return;
        }
        if page.keep {
            tab.keep_alive = true;
            if manual {
                let text = format!(
                    "Во вкладке «{}» недописанный текст — она не уснёт, чтобы он не пропал",
                    tab.title.chars().take(60).collect::<String>()
                );
                self.send(&ToUi::Toast { text: &text });
                return;
            }
            // Недописанный текст: вкладка остаётся, вместо неё усыпим следующую по давности.
            self.limit_live_tabs();
            return;
        }
        tab.webview = None;
        tab.scroll = (page.y.is_finite() && page.y > 0.0).then_some(page.y);
        self.push_state();
    }

    /// «Не усыплять»: вкладку не усыпят ни таймер, ни нехватка памяти, ни лимит живых вкладок.
    fn toggle_no_sleep(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get_mut(id).filter(|t| !t.is_internal()) else {
            return;
        };
        tab.no_sleep = !tab.no_sleep;
        // Запрос на усыпление мог уже уйти: без него ответ страницы ничего не сделает.
        if tab.no_sleep {
            tab.sleep_requested = None;
        }
        let text = if tab.no_sleep {
            "Вкладка не будет засыпать"
        } else {
            "Вкладка снова может засыпать"
        };
        self.session_dirty = true;
        self.send(&ToUi::Toast { text });
        self.push_state();
    }

    /// «Не усыплять на этом сайте» и «Снова усыплять на этом сайте» (меню вкладки,
    /// кружка у вкладки, чей сайт в списке): сайт вкладки — в список или из него.
    fn toggle_site_no_sleep(&mut self, id: TabId) {
        let Some(url) = self
            .tabs
            .get(id)
            .filter(|t| !t.is_internal())
            .map(|t| t.url.clone())
        else {
            return;
        };
        let (text, changed) = match sleep::toggle_site(&mut self.settings.no_sleep_sites, &url) {
            Some(SiteToggle::Added(site)) => (format!("Вкладки {site} не будут засыпать"), true),
            Some(SiteToggle::Removed(sites)) => (
                format!("Вкладки {} снова могут засыпать", sites.join(", ")),
                true,
            ),
            Some(SiteToggle::Full) => (
                format!(
                    "В списке уже {} сайтов: уберите лишние в настройках",
                    sleep::MAX_SITES
                ),
                false,
            ),
            None => (
                "Этот адрес не подходит для списка сайтов".to_string(),
                false,
            ),
        };
        self.send(&ToUi::Toast { text: &text });
        if !changed {
            return;
        }
        self.persist_settings();
        self.send(&ToUi::NoSleepSites {
            sites: &self.settings.no_sleep_sites,
        });
        self.sites_changed();
    }

    /// Список сайтов «не усыплять» поменялся. Запрос на усыпление их вкладок мог уже
    /// уйти — без него ответ страницы ничего не сделает; значки — по новому списку.
    fn sites_changed(&mut self) {
        let sites = &self.settings.no_sleep_sites;
        for tab in self.tabs.iter_mut() {
            if sleep::site_kept(sites, &tab.url) {
                tab.sleep_requested = None;
            }
        }
        self.push_state();
    }

    // ---------- сохранение ----------

    fn save_session(&mut self) {
        // Открыты только окна инкогнито: в сессии остаётся последнее обычное окно, как
        // в Chrome, — после выхода из инкогнито вернутся его вкладки.
        if self.wins.iter().all(|w| w.private) {
            self.session_dirty = false;
            return;
        }
        let mut session = Session::default();
        for (win, tabs) in self.session_windows() {
            let start = session.tabs.len();
            let mut active = 0;
            let spaces: Vec<&crate::tabs::Space> = self.tabs.spaces_in(win.id).collect();
            // Вкладки первого пространства номера пространства не пишут.
            let first = spaces.first().map(|s| s.id);
            for (i, t) in tabs.iter().enumerate() {
                if self.tabs.is_active(t.id) {
                    active = i;
                }
                session.tabs.push(SavedTab {
                    url: t.url.clone(),
                    title: t.title.clone(),
                    ai: t.ai,
                    no_sleep: t.no_sleep,
                    volume: t.volume,
                    pinned: t.pinned,
                    group: t.group,
                    // Пару запоминает левая вкладка: правая — следующая за ней.
                    split: self
                        .tabs
                        .split_of(t.id)
                        .filter(|p| p.left == t.id)
                        .map(|p| p.ratio),
                    space: (Some(t.space) != first).then_some(t.space),
                });
            }
            // Одно «Основное», как его создаёт окно, — в файле не нужно.
            let custom = spaces.len() > 1 || spaces.first().is_some_and(|s| !s.is_default());
            let saved_spaces = spaces
                .iter()
                .filter(|_| custom)
                .map(|s| SavedSpace {
                    id: s.id,
                    name: s.name.clone(),
                    icon: s.icon.clone(),
                    color: s.color.to_string(),
                    active: s.last.and_then(|l| tabs.iter().position(|t| t.id == l)),
                })
                .collect();
            session
                .groups
                .extend(self.tabs.groups_in(win.id).into_iter().map(|g| SavedGroup {
                    id: g.id,
                    name: g.name.clone(),
                    color: g.color.to_string(),
                    collapsed: g.collapsed,
                }));
            // Версии с одним окном откроют все вкладки и эту активной — окна, что было впереди.
            session.active = start + active;
            session.windows.push(SavedWindow {
                tabs: tabs.len(),
                active,
                place: win.place,
                maximized: win.window.is_maximized(),
                spaces: saved_spaces,
            });
        }
        match session.save(&self.paths) {
            Ok(()) => self.session_dirty = false,
            Err(err) => eprintln!("сессия не сохранена: {err:#}"),
        }
    }

    /// Сохраняет всё на диск. Повторный вызов (после `LoopDestroyed`) ничего не делает.
    pub fn shutdown(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        self.save_session();
        let _ = self.history.save_all(&self.paths);
        let _ = self.downloads.save_if_dirty(&self.paths);
        self.zoom.save_if_dirty(&self.paths);
        self.adblock.save_if_dirty();
        self.passwords.shutdown();
        self.persist_settings();
    }

    // ---------- обновления ----------

    fn on_update(&mut self, event: UpdateEvent) -> Flow {
        match event {
            UpdateEvent::Checked(latest, beta) => {
                let manual = self.updater.on_checked(latest, beta);
                self.push_update(manual);
            }
            UpdateEvent::Progress(received) => {
                self.updater.on_progress(received);
                self.push_update(false);
            }
            UpdateEvent::Downloaded(result) => {
                let restart = self.updater.on_downloaded(result);
                self.push_update(false);
                if restart {
                    // Новая версия уже запущена и ждёт, пока этот процесс закроется.
                    return Flow::Exit;
                }
            }
            UpdateEvent::Notes(which, range, result) => {
                let (sections, error) = match result {
                    Ok(sections) => (sections, String::new()),
                    Err(error) => (Vec::new(), error),
                };
                self.send(&ToUi::UpdateNotes {
                    which,
                    from: range.from.map(|v| v.to_string()),
                    to: range.to.to_string(),
                    page: crate::update::release_page(range.to),
                    sections,
                    error,
                });
            }
        }
        Flow::Continue
    }

    fn push_update(&self, manual: bool) {
        let busy = self.downloads.iter().any(|d| d.status == Status::Active);
        self.send(&ToUi::Update(self.updater.view(manual, busy)));
    }

    // ---------- связь с интерфейсом ----------

    /// Полоса вкладок и активная вкладка — интерфейсу каждого окна, своя.
    fn push_state(&self) {
        let mut tiles = None;
        for win in &self.wins {
            let tabs = self
                .tabs
                .in_window(win.id)
                .map(|t| TabView {
                    id: t.id,
                    title: if t.alias.is_empty() {
                        &t.title
                    } else {
                        &t.alias
                    },
                    url: &t.url,
                    loading: t.loading,
                    sleeping: t.is_sleeping(),
                    waking: t.is_waking(),
                    ai: t.ai,
                    bookmarked: self.bookmarks.contains(&t.url),
                    no_sleep: t.no_sleep,
                    site_no_sleep: sleep::site_kept(&self.settings.no_sleep_sites, &t.url),
                    // У спящей вкладки звука нет, но выключенный звук она помнит.
                    audible: t.sound.on() && t.webview.is_some(),
                    muted: t.muted,
                    volume: t.volume,
                    zoom: crate::tabs::zoom::percent(t.zoom),
                    blocked: crate::adblock::blocked(t.id),
                    ads_blocked: !crate::adblock::site_allowed(&t.url),
                    pinned: t.pinned,
                    group: t.group,
                    split: self.tabs.partner(t.id),
                    space: t.space,
                })
                .collect();
            let groups = self
                .tabs
                .groups_in(win.id)
                .into_iter()
                .map(|g| ipc::GroupView {
                    id: g.id,
                    name: &g.name,
                    color: g.color,
                    collapsed: g.collapsed,
                })
                .collect();
            let spaces = self
                .tabs
                .spaces_in(win.id)
                .map(|s| ipc::SpaceView {
                    id: s.id,
                    name: &s.name,
                    icon: &s.icon,
                    color: s.color,
                })
                .collect();
            let active = self.tabs.active(win.id);
            let split = self.tabs.shown_split(win.id);
            // Новая вкладка на экране — активная или вторая половина пары.
            let on_newtab = self.tabs.active_tab(win.id).is_some_and(|t| t.is_newtab())
                || split
                    .and_then(|p| active.and_then(|a| p.other(a)))
                    .and_then(|id| self.tabs.get(id))
                    .is_some_and(|t| t.is_newtab());
            // На новой вкладке инкогнито плиток нет — там рассказ об инкогнито.
            let top_sites = on_newtab.then(|| {
                if win.private || !self.settings.show_tiles() {
                    Vec::new()
                } else {
                    tiles.get_or_insert_with(|| self.newtab_tiles()).clone()
                }
            });
            windows::send_ui(
                &win.ui,
                &ToUi::State {
                    tabs,
                    active,
                    ai_open: self.ai.open && self.ai_win == win.id,
                    ai_chat: self.ai.open
                        && self.ai_win == win.id
                        && self.ai.shown_query().is_some(),
                    can_restore: self.tabs.can_restore(win.private),
                    top_sites,
                    groups,
                    split: split.map(|p| ipc::SplitView {
                        left: p.left,
                        right: p.right,
                        ratio: p.ratio,
                    }),
                    spaces,
                    space: self.tabs.current_space(win.id),
                },
            );
        }
    }

    /// Сообщение интерфейсу: общее (настройки, закладки, загрузки…) — всем окнам,
    /// остальное — окну, ради которого идёт обработка.
    fn send(&self, message: &ToUi<'_>) {
        if message.is_global() && self.only.is_none() {
            for win in &self.wins {
                windows::send_ui(&win.ui, message);
            }
        } else {
            windows::send_ui(&self.win().ui, message);
        }
    }

    fn look(&self) -> Look {
        Look {
            background: self.page_bg(),
            theme: self.settings.colors.theme(),
            force_dark: self.force_dark,
        }
    }

    /// Сайты сразу получают тему Axiom через `prefers-color-scheme`.
    fn apply_site_theme(&self) {
        let theme = self.settings.colors.theme();
        #[cfg(windows)]
        {
            for win in &self.wins {
                tab_webview::set_theme(&win.ui, theme);
            }
            for webview in self.tabs.iter().filter_map(|t| t.webview.as_ref()) {
                tab_webview::set_theme(webview, theme);
            }
            if let Some(webview) = &self.ai.webview {
                tab_webview::set_theme(webview, theme);
            }
        }
        #[cfg(target_os = "linux")]
        tab_webview::apply_theme_globally(theme);
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = theme;
    }

    fn page_bg(&self) -> RGBA {
        ipc::parse_hex(&self.settings.colors.page).unwrap_or((25, 25, 30, 255))
    }
}

/// Режим автотестов: окно появляется, не становясь активным (`SW_SHOWNOACTIVATE`).
#[cfg(windows)]
fn show_inactive(window: &Window) {
    use tao::platform::windows::WindowExtWindows;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }
    // SAFETY: hwnd принадлежит живому окну tao.
    unsafe { ShowWindow(window.hwnd(), 4) };
}

#[cfg(not(windows))]
fn show_inactive(window: &Window) {
    window.set_visible(true);
}

impl Win {
    /// Webview спрятаны под окном интерфейса: окно открыто, и снимок уже
    /// на их месте (или его не будет). Или уходит лист закрытых настроек.
    fn covered(&self) -> bool {
        (self.overlay && !self.snapshot.holding()) || self.settings_leaving.is_some()
    }
}

/// Окно браузера. `place` — где оно было (сессия) или где его просят (вкладку вытянули
/// под курсор); место за пределами экранов (монитор отключили) не берём.
fn build_window(
    target: &EventLoopWindowTarget<UserEvent>,
    place: Option<Place>,
    maximized: bool,
    private: bool,
    settings: &Settings,
) -> Result<Window> {
    // Заголовок видят панель задач и Alt+Tab: окно инкогнито — и там.
    let title = if private {
        "Axiom — инкогнито"
    } else {
        "Axiom"
    };
    let icon = window_icon::load(window_icon::selected(settings));
    let builder = WindowBuilder::new()
        .with_window_icon(icon.clone())
        .with_title(title)
        .with_inner_size(LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(LogicalSize::new(560.0, 380.0))
        .with_decorations(false)
        .with_visible(false)
        .with_maximized(maximized)
        .with_focused(!crate::tabs::webview::test_mode());
    let builder = match place.and_then(|p| windows::fit_on_screen(p, &monitors(target))) {
        Some(p) => builder
            .with_position(PhysicalPosition::new(p.x, p.y))
            .with_inner_size(PhysicalSize::new(p.w, p.h)),
        None => builder,
    };
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        // with_window_icon задаёт только ICON_SMALL. Без ICON_BIG панель задач берёт
        // иконку exe из кэша значков Windows, и после обновления там остаётся старый логотип.
        builder
            .with_undecorated_shadow(true)
            .with_taskbar_icon(icon)
    };
    let window = builder.build(target).context("не удалось создать окно")?;
    Ok(window)
}

fn frosted(settings: &Settings) -> bool {
    cfg!(windows)
        && settings
            .appearance
            .get("frosted")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
}
fn window_opacity(settings: &Settings) -> u8 {
    if frosted(settings) {
        return 100;
    }
    crate::opacity::percent(
        settings
            .appearance
            .get("windowOpacity")
            .and_then(|v| v.as_f64()),
    )
}
#[cfg(windows)]
fn apply_surface(window: &Window, ui: &WebView, settings: &Settings) -> bool {
    use tao::platform::windows::WindowExtWindows;
    let hwnd = window.hwnd();
    let smart = frosted(settings);
    let bg = ipc::parse_hex(&settings.colors.window).unwrap_or((20, 20, 24, 255));
    if smart {
        if crate::opacity::apply(hwnd, 100).is_err() {
            return false;
        }
        let native =
            crate::opacity::backdrop(hwnd, true) && ui.set_background_color((0, 0, 0, 0)).is_ok();
        if !native {
            let _ = ui.set_background_color(bg);
        }
        true
    } else {
        let _ = ui.set_background_color(bg);
        crate::opacity::backdrop(hwnd, false);
        crate::opacity::apply(hwnd, window_opacity(settings)).is_ok()
    }
}
#[cfg(not(windows))]
fn apply_surface(_: &Window, _: &WebView, _: &Settings) -> bool {
    true
}

/// Мониторы: левый верхний угол и размер (физические px).
fn monitors(target: &EventLoopWindowTarget<UserEvent>) -> Vec<windows::Screen> {
    target
        .available_monitors()
        .map(|m| {
            let (at, size) = (m.position(), m.size());
            windows::Screen {
                x: at.x,
                y: at.y,
                w: size.width,
                h: size.height,
            }
        })
        .collect()
}

fn build_ui(
    window: &Window,
    context: &mut WebContext,
    events: &EventLoopProxy<UserEvent>,
    look: Look,
    win: WinId,
    private: bool,
) -> Result<WebView> {
    let ipc_events = events.clone();
    // Linux: интерфейсы всех окон — в одном окружении WebKitGTK, а протокол
    // регистрируется на окружение один раз.
    let registered = cfg!(target_os = "linux") && context.is_custom_protocol_registered("axiom");
    let builder = WebViewBuilder::new_with_web_context(context);
    // Только текущий бинарник с AXIOM_BETA_BUILD, независимо от подписки на обновления.
    let builder = if crate::update::Version::current().is_beta() {
        builder.with_initialization_script_for_main_only(
            "Object.defineProperty(window, 'axiomBeta', {value: true});",
            true,
        )
    } else {
        builder
    };
    let builder = if registered {
        builder
    } else {
        builder.with_custom_protocol("axiom".into(), |_id, request| ui::serve(&request))
    };
    let builder = builder
        .with_url(ui::url_for(private))
        .with_bounds(full_bounds(window))
        .with_devtools(cfg!(debug_assertions))
        .with_hotkeys_zoom(false)
        .with_navigation_handler(|url| ui::is_ui_origin(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            // Принимаем сообщения только со страницы интерфейса.
            if ui::is_ui_origin(&request.uri().to_string()) {
                let _ = ipc_events.send_event(UserEvent::Ui(win, request.into_body()));
            }
        });
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder
            .with_https_scheme(true)
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(cfg!(debug_assertions))
            // Параметры окружения обязаны совпадать у всех его webview: расширения
            // в нём разрешены, но в профиль интерфейса их никто не ставит.
            .with_browser_extensions_enabled(true)
            .with_profile_name(ui::PROFILE)
    };
    let builder = tab_webview::styled(builder, look);
    // На Linux обработчик загрузок общий для всех webview, а путь выбирает первый
    // зарегистрированный — интерфейс создаётся раньше вкладок.
    let builder = downloads::attach(builder, events, false);
    let ui = tab_webview::build_child(builder, window).context("не удалось создать интерфейс")?;
    // Раскладку интерфейс шлёт в своих CSS-пикселях — они должны быть пикселями окна.
    tab_webview::pin_scale(&ui, window.scale_factor());
    crate::reports::watch(&ui, crate::reports::Source::Ui);
    tab_webview::fill_window(&ui, full_bounds(window));
    Ok(ui)
}

/// Создать webview первого окна; если мешает движок прошлого запуска с другими
/// аргументами (0x8007139F, #67), закрыть его и попробовать ещё раз — а не показывать
/// сразу окно «Axiom не смог открыться», после которого человек запускает Axiom снова
/// и снова застаёт тот же движок.
fn retry_busy<T>(root: &std::path::Path, mut make: impl FnMut() -> Result<T>) -> Result<T> {
    const TRIES: u32 = 3;
    let mut tried = 0;
    loop {
        match make() {
            Err(err) if tried < TRIES && crate::system::leftover::busy(&err) => {
                tried += 1;
                eprintln!("{err:#} — закрываем движок прошлого запуска, попытка {tried}");
                crate::system::leftover::kill(root);
                std::thread::sleep(std::time::Duration::from_millis(600 * u64::from(tried)));
            }
            other => return other,
        }
    }
}

fn full_bounds(window: &Window) -> Rect {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(size.width, size.height).into(),
    }
}

fn to_rect(r: ipc::Rect) -> Rect {
    Rect {
        position: LogicalPosition::new(r.x.max(0.0), r.y.max(0.0)).into(),
        size: LogicalSize::new(r.w, r.h).into(),
    }
}

fn resize_direction(edge: Edge) -> ResizeDirection {
    match edge {
        Edge::N => ResizeDirection::North,
        Edge::S => ResizeDirection::South,
        Edge::E => ResizeDirection::East,
        Edge::W => ResizeDirection::West,
        Edge::Ne => ResizeDirection::NorthEast,
        Edge::Nw => ResizeDirection::NorthWest,
        Edge::Se => ResizeDirection::SouthEast,
        Edge::Sw => ResizeDirection::SouthWest,
    }
}

/// Пока страница не прислала заголовок — показываем домен.
fn display_title(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.trim_start_matches("www.").to_string())
        })
        .unwrap_or_else(|| url.to_string())
}
