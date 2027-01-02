//! Несколько окон, как в Chrome: вкладку вытягивают из полосы в новое окно или
//! перетаскивают в полосу другого окна, «Переместить в новое окно» в меню вкладки,
//! Ctrl+N — новое окно.
//!
//! У каждого окна свой интерфейс (`ui/`) и своя полоса вкладок с активной вкладкой,
//! адресной строкой, окнами поверх контента, поиском, масштабом и полным экраном.
//! Настройки, закладки, история, загрузки, расширения, WARP и блокировка рекламы
//! общие: их сообщения уходят во все окна (`ToUi::is_global`). Команда интерфейса
//! действует в своём окне, событие вкладки — в окне вкладки (`App::cur`).
//!
//! Вкладка переезжает в другое окно вместе со своим webview (`tab_webview::reparent`):
//! страница не перезагружается, видео и набранный текст остаются.
//!
//! Окно инкогнито (Ctrl+Shift+N) — такое же окно, но его вкладки живут в отдельном
//! окружении движка без записи на диск (`tab_webview::Incognito`): cookies и данные
//! сайтов общие для всех окон инкогнито и пропадают с последним из них. Его вкладки
//! не пишутся в историю и сессию, а между обычными окнами и окнами инкогнито вкладки
//! не переезжают. Настройки, история, загрузки и диспетчер задач открываются
//! в обычном окне.

use tao::event::WindowEvent;

use super::*;

/// Где курсор держит вкладку в новом окне (логические px от угла окна): окно встаёт
/// так, чтобы вытянутая вкладка оказалась под курсором.
const GRAB: (f64, f64) = (110.0, 18.0);
/// Новое окно по Ctrl+N — со сдвигом от текущего (логические px).
const CASCADE: f64 = 32.0;

/// Окно, которое откроет главный цикл (`App::open_windows`): создать окно можно только
/// там, где есть `EventLoopWindowTarget`.
pub(super) struct NewWindow {
    /// Вкладки, которые переезжают в новое окно; пусто — новое окно с новой вкладкой.
    pub tabs: Vec<TabId>,
    /// Левый верхний угол окна на экране (физические px); `None` — со сдвигом от текущего.
    pub at: Option<PhysicalPosition<i32>>,
    /// Окно инкогнито.
    pub private: bool,
    /// Что открыть в новом окне без вкладок вместо новой вкладки.
    pub then: Option<Then>,
}

/// Что открыть в новом обычном окне, когда открыты только окна инкогнито.
pub(super) enum Then {
    /// Настройки, история, загрузки или диспетчер задач.
    Page(&'static str),
    /// Ссылки из других программ.
    External(Vec<String>),
}

impl Win {
    pub(super) fn new(id: WinId, window: Window, ui: WebView, private: bool) -> Self {
        let mut win = Self {
            id,
            ui,
            window,
            private,
            content: None,
            ai_rect: None,
            overlay: false,
            popups: Vec::new(),
            snapshot: Snapshots::default(),
            shown: false,
            maximized: None,
            fullscreen: fullscreen::State::default(),
            settings_leaving: None,
            island_dock: None,
            place: None,
            shown_side: std::cell::Cell::new(None),
            side_since: std::cell::Cell::new(None),
            pages_shown: std::cell::Cell::new(false),
            minimized: false,
        };
        win.remember_place();
        win
    }

    /// Запоминает место окна, пока оно в обычном виде: свёрнутое окно Windows уводит
    /// за край экрана, а развёрнутое и на весь экран занимают весь монитор.
    pub(super) fn remember_place(&mut self) {
        let window = &self.window;
        if window.is_minimized() || window.is_maximized() || window.fullscreen().is_some() {
            return;
        }
        let (Ok(at), size) = (window.outer_position(), window.inner_size()) else {
            return;
        };
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.place = Some(Place {
            x: at.x,
            y: at.y,
            w: size.width,
            h: size.height,
        });
    }

    /// Точка экрана (физические px) → логические px от угла окна.
    fn to_local(&self, screen: (f64, f64)) -> Option<(f64, f64)> {
        let origin = self.window.inner_position().ok()?;
        let scale = self.window.scale_factor();
        Some((
            (screen.0 - f64::from(origin.x)) / scale,
            (screen.1 - f64::from(origin.y)) / scale,
        ))
    }

    /// Точка экрана над окном (по его прямоугольнику).
    fn covers(&self, screen: (f64, f64)) -> bool {
        if self.window.is_minimized() || !self.window.is_visible() {
            return false;
        }
        let (Ok(at), size) = (self.window.outer_position(), self.window.outer_size()) else {
            return false;
        };
        let (x, y) = (f64::from(at.x), f64::from(at.y));
        screen.0 >= x
            && screen.1 >= y
            && screen.0 < x + f64::from(size.width)
            && screen.1 < y + f64::from(size.height)
    }
}

impl App {
    // ---------- какое окно ----------

    /// Окно, ради которого идёт обработка (см. `cur`).
    pub(super) fn win(&self) -> &Win {
        let i = self.wins.iter().position(|w| w.id == self.cur).unwrap_or(0);
        &self.wins[i]
    }

    pub(super) fn win_mut(&mut self) -> &mut Win {
        let i = self.wins.iter().position(|w| w.id == self.cur).unwrap_or(0);
        &mut self.wins[i]
    }

    pub(super) fn win_by(&self, id: WinId) -> Option<&Win> {
        self.wins.iter().find(|w| w.id == id)
    }

    /// `id`, если такое окно ещё открыто, иначе первое из открытых.
    pub(super) fn known(&self, id: WinId) -> WinId {
        if self.win_by(id).is_some() {
            id
        } else {
            self.wins.first().map_or(FIRST_WIN, |w| w.id)
        }
    }

    /// Дальше — ради окна `id`.
    pub(super) fn enter(&mut self, id: WinId) {
        self.cur = self.known(id);
    }

    /// Активная вкладка текущего окна.
    pub(super) fn active(&self) -> Option<TabId> {
        self.tabs.active(self.cur)
    }

    pub(super) fn active_tab(&self) -> Option<&crate::tabs::Tab> {
        self.tabs.active_tab(self.cur)
    }

    /// Окно, где человек сейчас: на переднем плане, иначе то, где он последним что-то
    /// делал в интерфейсе.
    pub(super) fn front(&self) -> WinId {
        self.foreground()
            .unwrap_or_else(|| self.known(self.last_win))
    }

    /// Окно Axiom на переднем плане; `None` — человек в другой программе.
    pub(super) fn foreground(&self) -> Option<WinId> {
        #[cfg(windows)]
        let is_front = {
            use tao::platform::windows::WindowExtWindows;
            #[link(name = "user32")]
            unsafe extern "system" {
                fn GetForegroundWindow() -> isize;
            }
            // SAFETY: без аргументов, только читает, какое окно на переднем плане.
            let front = unsafe { GetForegroundWindow() };
            move |w: &Win| w.window.hwnd() == front
        };
        #[cfg(not(windows))]
        let is_front = |w: &Win| w.window.is_focused();
        self.wins.iter().find(|w| is_front(w)).map(|w| w.id)
    }

    /// Ради какого окна событие: команда интерфейса — его окна, событие вкладки — окна
    /// вкладки, панели ИИ — окна панели, остальное — окна, где человек сейчас.
    pub(super) fn event_window(&self, event: &UserEvent) -> WinId {
        use crate::tabs::external::Event as Link;
        let tab = match event {
            UserEvent::Ui(win, _) => return self.known(*win),
            #[cfg(windows)]
            UserEvent::SiteIcon(id, ..) => Some(*id),
            UserEvent::TabTitle(id, _)
            | UserEvent::PageFocused(id)
            | UserEvent::TabZoom(id, _)
            | UserEvent::SleepChecked(id, _)
            | UserEvent::Waking(id, _)
            | UserEvent::MiniEnded(id)
            | UserEvent::PopupClosed(id)
            | UserEvent::PermissionPageLeft(id)
            | UserEvent::PageMenu(id, _)
            | UserEvent::TabLoad { id, .. }
            | UserEvent::TabAudio { id, .. }
            | UserEvent::TabQuiet(id)
            | UserEvent::TabMedia { id, .. }
            | UserEvent::MiniReady { id, .. }
            | UserEvent::MiniShown { id, .. }
            | UserEvent::MiniFrame { id, .. }
            | UserEvent::Untracked { id, .. }
            | UserEvent::PopupTab { from: id, .. }
            | UserEvent::Fullscreen {
                owner: Owner::Tab(id),
                ..
            } => Some(*id),
            #[cfg(windows)]
            UserEvent::TabNavigating(id) => Some(*id),
            UserEvent::OpenTab { from, .. } | UserEvent::PageTab { from, .. } => *from,
            UserEvent::PasswordSubmit(submission) => Some(submission.tab),
            UserEvent::PasswordField { tab, .. } => Some(*tab),
            UserEvent::Passwords(event) => {
                use crate::app::passwords::Event as Password;
                match event.as_ref() {
                    Password::State { win, .. }
                    | Password::Record { win, .. }
                    | Password::Sources { win, .. } => {
                        return self.known(*win);
                    }
                    Password::FillList { tab, .. }
                    | Password::Fill { tab, .. }
                    | Password::FillResult { tab, .. } => Some(*tab),
                    Password::Offer { offer, .. } | Password::OfferChecked { offer, .. } => {
                        Some(offer.tab)
                    }
                    Password::AutoLock { .. } => return self.front(),
                }
            }
            UserEvent::Permission(request) => Some(request.tab),
            UserEvent::AppLink(Link::Request(request) | Link::Checked { request, .. }) => {
                Some(request.tab)
            }
            UserEvent::AppLink(Link::NoApp { tab, .. }) => Some(*tab),
            UserEvent::Snapshot(event) => {
                return self
                    .wins
                    .iter()
                    .find(|w| w.snapshot.owns(event))
                    .map_or_else(|| self.front(), |w| w.id);
            }
            UserEvent::Fullscreen {
                owner: Owner::Ai, ..
            }
            | UserEvent::AiLeft(_) => return self.known(self.ai_win),
            #[cfg(windows)]
            UserEvent::KeyboardOnWindow(hwnd) => {
                use tao::platform::windows::WindowExtWindows;
                return self
                    .wins
                    .iter()
                    .find(|w| w.window.hwnd() == *hwnd)
                    .map_or_else(|| self.front(), |w| w.id);
            }
            _ => return self.front(),
        };
        match tab {
            Some(id) => self
                .tabs
                .win_of(id)
                .unwrap_or_else(|| self.known(self.ai_win)),
            // Ссылка из панели ИИ — вкладкой в окне панели.
            None => self.known(self.ai_win),
        }
    }

    /// Обычное окно (не инкогнито), где человек сейчас или был последним; `None` —
    /// открыты только окна инкогнито.
    pub(super) fn normal_window(&self) -> Option<WinId> {
        [self.front(), self.last_win]
            .into_iter()
            .find(|&id| self.win_by(id).is_some_and(|w| !w.private))
            .or_else(|| self.wins.iter().find(|w| !w.private).map(|w| w.id))
    }

    /// Настройки, история, загрузки и диспетчер задач — общие и в окне инкогнито не
    /// открываются: дальше — ради обычного окна, а нет его — главный цикл откроет новое
    /// обычное окно со страницей `page` (тогда `false`: открывать больше нечего).
    pub(super) fn leave_private(&mut self, page: &'static str) -> bool {
        if !self.win().private {
            return true;
        }
        if let Some(win) = self.normal_window() {
            self.enter(win);
            self.raise_window();
            return true;
        }
        self.pending_windows.push(NewWindow {
            tabs: Vec::new(),
            at: None,
            private: false,
            then: Some(Then::Page(page)),
        });
        false
    }

    /// Окно с вкладкой `id` вышло вперёд (диспетчер задач, вкладка из другого окна).
    pub(super) fn raise_window(&self) {
        let win = self.win();
        if !win.shown || crate::tabs::webview::test_mode() {
            return;
        }
        win.window.set_minimized(false);
        win.window.set_focus();
    }

    // ---------- события окна ----------

    /// Событие окна tao: закрыть, размер, место, фокус.
    pub fn on_window_event(&mut self, id: tao::window::WindowId, event: &WindowEvent) -> Flow {
        let Some(win) = self.wins.iter().find(|w| w.window.id() == id).map(|w| w.id) else {
            return Flow::Continue;
        };
        self.enter(win);
        match event {
            WindowEvent::CloseRequested => return self.close_window(win),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.on_resize();
                self.win_mut().remember_place();
                self.sync_minimized();
            }
            WindowEvent::Moved(_) => {
                self.on_moved();
                self.win_mut().remember_place();
            }
            WindowEvent::Focused(true) => self.last_win = win,
            _ => {}
        }
        if self.quit {
            Flow::Exit
        } else {
            Flow::Continue
        }
    }

    // ---------- открыть ----------

    /// Новое окно tao со своим интерфейсом. Окно появится, когда интерфейс загрузится.
    fn create_window(
        &mut self,
        target: &EventLoopWindowTarget<UserEvent>,
        place: Option<Place>,
        maximized: bool,
        private: bool,
    ) -> Result<WinId> {
        let window = build_window(target, place, maximized, private, &self.settings)?;
        let id = self.next_win;
        self.next_win += 1;
        #[cfg(any(windows, target_os = "linux"))]
        crate::ui::hotkeys::install_window(&window, self.events.clone());
        // Окно инкогнито всегда тёмное (см. `ui/app.js`): и фон до загрузки интерфейса.
        let background = if private {
            INCOGNITO_BG
        } else {
            ipc::parse_hex(&self.settings.colors.window).unwrap_or((20, 20, 24, 255))
        };
        let look = Look {
            background,
            theme: self.settings.colors.theme(),
            force_dark: self.force_dark,
        };
        let ui = build_ui(&window, &mut self.context, &self.events, look, id, private)?;
        if !private {
            super::apply_surface(&window, &ui, &self.settings);
        }
        // Интерфейс нового окна — так же, как первого (см. `App::new`).
        #[cfg(target_os = "linux")]
        if self.settings.ui_cpu {
            tab_webview::render_on_cpu(&ui);
        }
        crate::tabs::identity::install_ui(&ui);
        crate::tabs::identity::apply_ui(&ui);
        // Первое окно инкогнито открывает и его окружение.
        if private && self.incognito.is_none() {
            let look = self.look();
            self.incognito = Some(tab_webview::Incognito::start(
                &window,
                &mut self.context,
                &self.events,
                look,
            )?);
            self.incognito_win = id;
        }
        if private {
            self.tabs.mark_private(id);
        }
        self.wins.push(Win::new(id, window, ui, private));
        // Интерфейс так и не сказал `ready` — окно всё равно показать (как первое).
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let _ = events.send_event(UserEvent::ShowFallback);
        });
        Ok(id)
    }

    /// Окна вторым и дальше из сессии: каждое на своём месте и со своими вкладками.
    /// `None` — окно не создалось (вкладки тогда — в первое).
    pub(super) fn restore_window(
        &mut self,
        target: &EventLoopWindowTarget<UserEvent>,
        saved: &SavedWindow,
    ) -> Option<WinId> {
        match self.create_window(target, saved.place, saved.maximized, false) {
            Ok(id) => Some(id),
            Err(err) => {
                eprintln!("окно из сессии не открылось: {err:#}");
                None
            }
        }
    }

    /// Открывает окна, о которых попросили команды (главный цикл — после каждого события).
    pub fn open_windows(&mut self, target: &EventLoopWindowTarget<UserEvent>) {
        for request in std::mem::take(&mut self.pending_windows) {
            if let Err(err) = self.open_window(target, request) {
                eprintln!("новое окно не открылось: {err:#}");
                self.send(&ToUi::Toast {
                    text: "Не удалось открыть новое окно",
                });
            }
        }
    }

    fn open_window(
        &mut self,
        target: &EventLoopWindowTarget<UserEvent>,
        request: NewWindow,
    ) -> Result<()> {
        // Вкладки могли закрыть, пока окно ждало своей очереди.
        let tabs: Vec<TabId> = request
            .tabs
            .into_iter()
            .filter(|&id| self.tabs.get(id).is_some())
            .collect();
        if let Some(&first) = tabs.first()
            && let Some(win) = self.tabs.win_of(first)
        {
            self.enter(win);
        }
        // Размер — как у окна, откуда пришли (в обычном виде), место — под курсором
        // или со сдвигом от него.
        let from = self.win();
        let scale = from.window.scale_factor();
        let size = from.place.map(|p| (p.w, p.h)).unwrap_or_else(|| {
            let size = from.window.inner_size();
            (size.width, size.height)
        });
        let at = request.at.or_else(|| {
            let shift = (CASCADE * scale) as i32;
            from.place
                .map(|p| PhysicalPosition::new(p.x + shift, p.y + shift))
        });
        let place = at.map(|at| Place {
            x: at.x,
            y: at.y,
            w: size.0,
            h: size.1,
        });
        let win = self.create_window(target, place, false, request.private)?;
        if tabs.is_empty() {
            self.enter(win);
            match request.then {
                Some(Then::Page(crate::tabs::SETTINGS)) => self.open_settings(),
                Some(Then::Page(crate::tabs::HISTORY)) => self.open_history(false),
                Some(Then::Page(crate::tabs::TASKS)) => self.open_tasks(),
                Some(Then::Page(crate::tabs::DOWNLOADS)) => self.open_downloads(),
                Some(Then::External(urls)) => self.open_external(&urls),
                Some(Then::Page(_)) | None => {}
            }
            self.enter(win);
            if self.tabs.count(win) == 0 {
                let id = self.tabs.add(
                    win,
                    self.settings.home_url(request.private),
                    String::new(),
                    false,
                    None,
                );
                self.activate(id);
            }
        }
        for (i, id) in tabs.into_iter().enumerate() {
            self.move_tab(id, win, Some(i));
        }
        self.enter(win);
        self.session_dirty = true;
        Ok(())
    }

    /// Ctrl+N: новое окно с новой вкладкой (и из окна инкогнито — обычное, как в Chrome);
    /// Ctrl+Shift+N — новое окно инкогнито.
    pub(super) fn new_window(&mut self, private: bool) {
        self.pending_windows.push(NewWindow {
            tabs: Vec::new(),
            at: None,
            private,
            then: None,
        });
    }

    /// «Переместить в новое окно» в меню вкладки.
    pub(super) fn tab_to_window(&mut self, id: TabId) {
        let Some(win) = self.tabs.win_of(id) else {
            return;
        };
        // Единственная вкладка окна и так одна в своём окне.
        if self.tabs.count(win) < 2 {
            return;
        }
        self.pending_windows.push(NewWindow {
            tabs: vec![id],
            at: None,
            private: self.tabs.is_private(id),
            then: None,
        });
    }

    /// Вкладку вытянули из полосы и отпустили в точке `x`, `y` (логические px от угла
    /// окна, откуда тянули; за краем окна — отрицательные или больше его размера). Над
    /// полосой другого окна — вкладка переезжает туда (место скажет его интерфейс,
    /// `ToUi::TabDrop`), иначе — новое окно под курсором.
    pub(super) fn tear_tab(&mut self, id: TabId, x: f64, y: f64) {
        let Some(from) = self.tabs.win_of(id) else {
            return;
        };
        let Some(source) = self.win_by(from) else {
            return;
        };
        let scale = source.window.scale_factor();
        // Wayland не говорит, где окно на экране: тогда только новое окно, где решит система.
        let screen = source.window.inner_position().ok().map(|origin| {
            (
                f64::from(origin.x) + x * scale,
                f64::from(origin.y) + y * scale,
            )
        });
        let private = self.tabs.is_private(id);
        if let Some(screen) = screen
            && let Some(target) = self.window_at(screen, from)
            && let Some(w) = self.win_by(target)
            // В полосу окна другого вида (обычного или инкогнито) вкладка не встаёт.
            && w.private == private
            && let Some((x, y)) = w.to_local(screen)
        {
            // Над страницей другого окна вкладка не встаёт в полосу — как в Chrome,
            // это новое окно.
            let over_page = w
                .content
                .is_some_and(|c| rect_contains(c, w.window.scale_factor(), x, y));
            if !over_page {
                self.send_to(target, &ToUi::TabDrop { id, x, y });
                return;
            }
        }
        let at = screen.map(|screen| {
            PhysicalPosition::new(
                (screen.0 - GRAB.0 * scale) as i32,
                (screen.1 - GRAB.1 * scale) as i32,
            )
        });
        if self.tabs.count(from) < 2 {
            // Единственная вкладка: новое окно было бы тем же самым — окно едет к курсору.
            if let Some(at) = at
                && let Some(source) = self.win_by(from)
                && !source.window.is_maximized()
            {
                source.window.set_outer_position(at);
            }
            return;
        }
        self.pending_windows.push(NewWindow {
            tabs: vec![id],
            at,
            private,
            then: None,
        });
    }

    /// Окно Axiom (кроме `except`) в точке экрана `screen` (физические px).
    fn window_at(&self, screen: (f64, f64), except: WinId) -> Option<WinId> {
        // Windows: какое окно сверху в этой точке — чужое окно поверх нашего тоже в счёт.
        #[cfg(windows)]
        {
            use tao::platform::windows::WindowExtWindows;
            #[repr(C)]
            struct Point {
                x: i32,
                y: i32,
            }
            #[link(name = "user32")]
            unsafe extern "system" {
                fn WindowFromPoint(point: Point) -> isize;
                fn GetAncestor(hwnd: isize, flags: u32) -> isize;
            }
            const GA_ROOT: u32 = 2;
            let point = Point {
                x: screen.0.round() as i32,
                y: screen.1.round() as i32,
            };
            // SAFETY: только читают, какое окно в точке и чьё оно.
            let top = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
            if let Some(w) = self.wins.iter().find(|w| w.window.hwnd() == top) {
                return (w.id != except).then_some(w.id);
            }
            // Автотесты: тестовая копия лежит под чужими окнами — тогда по прямоугольнику.
            if !crate::tabs::webview::test_mode() {
                return None;
            }
        }
        self.wins
            .iter()
            .rev()
            .find(|w| w.id != except && w.covers(screen))
            .map(|w| w.id)
    }

    /// Интерфейс окна, куда отпустили вкладку, сказал её место в полосе и группу
    /// этого окна, между вкладками которой её отпустили.
    pub(super) fn adopt_tab(&mut self, id: TabId, to: usize, group: Option<GroupId>) {
        if self.tabs.get(id).is_none() {
            return;
        }
        let win = self.cur;
        self.move_tab(id, win, Some(to));
        if group.is_some() && self.tabs.win_of(id) == Some(win) {
            self.tabs.move_to_group(id, to, group);
            self.push_state();
        }
        self.raise_window();
    }

    // ---------- переезд вкладки ----------

    /// Переносит вкладку в окно `win` (место `at` в его полосе, `None` — в конец) вместе
    /// со страницей: webview переезжает в другое окно, а не открывается заново. Окно,
    /// откуда она ушла последней, закрывается.
    pub(super) fn move_tab(&mut self, id: TabId, win: WinId, at: Option<usize>) {
        let Some(from) = self.tabs.win_of(id) else {
            return;
        };
        let Some(to) = self.win_by(win) else {
            return;
        };
        // Страница инкогнито живёт в своём окружении движка: в обычное окно она не
        // переезжает, и наоборот.
        if to.private != self.tabs.is_private(id) {
            return;
        }
        if from == win {
            if let Some(at) = at {
                self.tabs.move_to(id, at);
            }
            self.enter(win);
            self.activate(id);
            return;
        }
        let was_active = self.tabs.is_active(id);
        // Вторая половина разделённого вида уезжает: пара распадается, оставшаяся —
        // на всю область.
        let was_side = !was_active && self.tabs.is_shown(id);
        let index = self.tabs.index_of(id).unwrap_or(0);
        // Что вкладка держала в прежнем окне: остров с видео, полный экран, вырез под
        // окошком масштаба, окошко разрешения, заглушку пробуждения.
        if self.mini.as_ref().is_some_and(|s| s.id == id) {
            self.mini_finish(id);
        }
        self.enter(from);
        #[cfg(windows)]
        self.close_extension_popup();
        if self.win().fullscreen.page == Some(Owner::Tab(id)) {
            self.leave_fullscreen();
        }
        self.end_waking(id);
        self.clear_holes(id);
        self.hide_permission_ask_of(id);
        self.close_app_link_of(id);
        self.tabs.move_to_window(id, win, at);
        let target = self.wins.iter().position(|w| w.id == win);
        if let (Some(target), Some(tab)) = (target, self.tabs.get_mut(id))
            && let Some(webview) = &tab.webview
        {
            let _ = webview.set_visible(false);
            if let Err(err) = tab_webview::reparent(webview, &self.wins[target].window) {
                // Не вышло — страница откроется в новом окне заново по адресу.
                eprintln!("страница не переехала в другое окно и откроется заново: {err:#}");
                tab.webview = None;
            }
        }
        // Прежнее окно: на место ушедшей — соседняя (в опустевшем пространстве — новая
        // вкладка), опустевшее окно закрывается.
        if self.tabs.count(from) == 0 {
            self.close_window_now(from, false);
        } else if was_active {
            self.fill_space(from, index);
        } else if was_side {
            self.enter(from);
            self.apply_layout();
            self.sync_holes();
        }
        self.enter(win);
        self.activate(id);
        self.session_dirty = true;
        self.push_state();
    }

    // ---------- закрыть ----------

    /// Кнопка × окна или Alt+F4: последнее окно закрывает Axiom (`Flow::Exit`,
    /// `shutdown` сохранит его вкладки), остальные закрываются с вкладками, которые
    /// можно вернуть по Ctrl+Shift+T.
    pub(super) fn close_window(&mut self, win: WinId) -> Flow {
        if !self.confirm_tabs(self.tabs.count(win)) {
            return Flow::Continue;
        }
        if self.wins.len() < 2 {
            return Flow::Exit;
        }
        self.close_window_now(win, true);
        Flow::Continue
    }

    /// Закрывает окно `win` вместе с его вкладками (`remember` — для Ctrl+Shift+T).
    /// Последнее окно не закрывает: это выход из Axiom.
    pub(super) fn close_window_now(&mut self, win: WinId, remember: bool) {
        if self.wins.len() < 2 {
            self.quit = true;
            return;
        }
        let Some(index) = self.wins.iter().position(|w| w.id == win) else {
            return;
        };
        // Закрывают последнее обычное окно, а окна инкогнито ещё открыты: сессия
        // запоминает его, как при выходе из Axiom, — окна инкогнито её уже не меняют.
        if !self.wins[index].private && self.wins.iter().filter(|w| !w.private).count() == 1 {
            self.save_session();
        }
        self.enter(win);
        if let Some(show) = self.mini.as_ref().map(|s| s.id)
            && self.tabs.win_of(show) == Some(win)
        {
            self.mini_finish(show);
        }
        if self.win().fullscreen.is_on() {
            self.leave_fullscreen();
        }
        // Справа налево: Ctrl+Shift+T вернёт их по одной слева направо.
        let ids: Vec<TabId> = self.tabs.in_window(win).map(|t| t.id).collect();
        for id in ids.into_iter().rev() {
            self.permissions_tab_gone(id);
            self.passwords_tab_gone(id);
            crate::adblock::forget(id);
            self.clear_holes(id);
            self.park_if_busy(id);
            let closed = self.tabs.remove(id, remember);
            self.ai_tab_closed(closed.as_ref().and_then(|t| t.ai_query.as_deref()));
        }
        self.tabs.forget_window(win);
        // Общее из закрытого окна — лучше в обычное окно, чем в окно инкогнито.
        let next = self
            .wins
            .iter()
            .filter(|w| w.id != win)
            .min_by_key(|w| w.private)
            .map_or(FIRST_WIN, |w| w.id);
        self.adopt_children(win, next);
        // Сначала интерфейс, потом окно (порядок полей `Win`).
        drop(self.wins.remove(index));
        self.enter(next);
        if self.last_win == win {
            self.last_win = next;
        }
        if !self.wins.iter().any(|w| w.private) {
            self.end_incognito();
        }
        self.session_dirty = true;
        self.push_state();
    }

    /// Закрылось последнее окно инкогнито: его cookies и данные сайтов пропадают
    /// вместе с окружением, закрытые вкладки больше не вернуть, загрузки и решения
    /// о разрешениях и масштабе — забыты (файлы загрузок остаются).
    fn end_incognito(&mut self) {
        let Some(incognito) = self.incognito.take() else {
            return;
        };
        drop(incognito);
        self.incognito_win = 0;
        self.tabs.forget_private_closed();
        self.forget_private_permissions();
        self.zoom.forget_private();
        if self.downloads.forget_private() {
            self.push_downloads();
        }
    }

    /// Окно `from` закрывается: общее, что жило в нём, переезжает в окно `to` — панель
    /// ИИ, служебный webview расширений, спрятанные webview идущих загрузок, окна сайтов.
    fn adopt_children(&mut self, from: WinId, to: WinId) {
        #[cfg(windows)]
        if self.extension_popup_win == from {
            self.close_extension_popup();
        }
        let Some(target) = self.wins.iter().position(|w| w.id == to) else {
            return;
        };
        let window = &self.wins[target].window;
        if self.ai_win == from {
            if self.ai.open {
                self.ai.hide();
            }
            if let Some(webview) = &self.ai.webview
                && tab_webview::reparent(webview, window).is_err()
            {
                self.ai.webview = None;
            }
            self.ai_win = to;
        }
        for (_, webview) in &self.parked {
            let _ = tab_webview::reparent(webview, window);
        }
        if self.incognito_win == from
            && let Some(incognito) = &self.incognito
        {
            // Окно инкогнито ещё открыто, если `to` не последнее: туда и окружение.
            let target = self
                .wins
                .iter()
                .find(|w| w.private && w.id != from)
                .unwrap_or(&self.wins[target]);
            incognito.reparent(&target.window);
            self.incognito_win = target.id;
        }
        #[cfg(windows)]
        if self.host_win == from {
            if let Some(host) = &self.extension_host {
                let _ = tab_webview::reparent(host, window);
            }
            crate::tabs::popups::set_parent(window);
            self.host_win = to;
        }
    }

    // ---------- сессия ----------

    /// Окна для сессии: окно, где человек сейчас, — последним, чтобы при запуске
    /// оно открылось поверх остальных.
    /// Окна инкогнито в сессию не попадают.
    pub(super) fn session_windows(&self) -> Vec<(&Win, Vec<&crate::tabs::Tab>)> {
        let front = self.front();
        let normal = || self.wins.iter().filter(|w| !w.private);
        let mut order: Vec<&Win> = normal().filter(|w| w.id != front).collect();
        order.extend(normal().filter(|w| w.id == front));
        order
            .into_iter()
            .map(|w| (w, self.tabs.in_window(w.id).collect::<Vec<_>>()))
            .filter(|(_, tabs)| !tabs.is_empty())
            .collect()
    }

    /// Сообщение интерфейсу окна `win`.
    pub(super) fn send_to(&self, win: WinId, message: &ToUi<'_>) {
        if let Some(w) = self.win_by(win) {
            send_ui(&w.ui, message);
        }
    }
}

/// Монитор: левый верхний угол и размер (физические px).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Screen {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// Место для окна. Верх окна (за что его берут мышью) виден на мониторе — как есть;
/// нет (монитор отключили, вкладку отпустили за краем экрана) — окно целиком на
/// ближайшем мониторе. `None` — мониторов не знаем или место негодное: окно поставит
/// система.
pub(super) fn fit_on_screen(place: Place, screens: &[Screen]) -> Option<Place> {
    if place.w < 200 || place.h < 150 {
        return None;
    }
    let grip = (
        i64::from(place.x) + i64::from(place.w.min(400)) / 2,
        i64::from(place.y) + 16,
    );
    // Сколько от точки до монитора (0 — точка на нём).
    let away = |s: &Screen| {
        let (x0, y0) = (i64::from(s.x), i64::from(s.y));
        let (x1, y1) = (x0 + i64::from(s.w), y0 + i64::from(s.h));
        let dx = (x0 - grip.0).max(grip.0 - (x1 - 1)).max(0);
        let dy = (y0 - grip.1).max(grip.1 - (y1 - 1)).max(0);
        dx * dx + dy * dy
    };
    let screen = screens.iter().min_by_key(|s| away(s))?;
    if away(screen) == 0 {
        return Some(place);
    }
    let (w, h) = (place.w.min(screen.w), place.h.min(screen.h));
    let fit = |at: i32, start: i32, room: u32, size: u32| {
        let last = i64::from(start) + i64::from(room) - i64::from(size);
        i64::from(at).clamp(i64::from(start), last.max(i64::from(start))) as i32
    };
    Some(Place {
        x: fit(place.x, screen.x, screen.w, w),
        y: fit(place.y, screen.y, screen.h, h),
        w,
        h,
    })
}

/// Точка (логические px окна) внутри прямоугольника webview.
fn rect_contains(rect: Rect, scale: f64, x: f64, y: f64) -> bool {
    let at = rect.position.to_logical::<f64>(scale);
    let size = rect.size.to_logical::<f64>(scale);
    x >= at.x && y >= at.y && x < at.x + size.width && y < at.y + size.height
}

/// Сообщение интерфейсу одного окна.
pub(super) fn send_ui(ui: &WebView, message: &ToUi<'_>) {
    match serde_json::to_string(message) {
        Ok(json) => {
            let js = format!("window.axiom&&window.axiom.recv({json})");
            if let Err(err) = ui.evaluate_script(&js) {
                eprintln!("интерфейс недоступен: {err}");
            }
        }
        Err(err) => eprintln!("не удалось сериализовать сообщение: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Screen = Screen {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };
    /// Второй монитор слева, повёрнутый.
    const SIDE: Screen = Screen {
        x: -1080,
        y: -394,
        w: 1080,
        h: 1920,
    };

    fn place(x: i32, y: i32) -> Place {
        Place {
            x,
            y,
            w: 1280,
            h: 820,
        }
    }

    #[test]
    fn window_on_a_screen_stays_where_it_was() {
        assert_eq!(
            fit_on_screen(place(980, 65), &[MAIN, SIDE]),
            Some(place(980, 65))
        );
        // Свисает за правый и нижний край — верх виден, так и оставляем.
        assert_eq!(
            fit_on_screen(place(1500, 900), &[MAIN, SIDE]),
            Some(place(1500, 900))
        );
        assert_eq!(
            fit_on_screen(place(-900, 100), &[MAIN, SIDE]),
            Some(place(-900, 100))
        );
    }

    #[test]
    fn window_off_screen_comes_back_whole() {
        // Отпустили ниже экрана — окно целиком на нижнем краю того же монитора.
        assert_eq!(
            fit_on_screen(place(166, 1091), &[MAIN, SIDE]),
            Some(place(166, 260))
        );
        // Монитор, где окно было, отключили.
        assert_eq!(
            fit_on_screen(place(3000, 200), &[MAIN]),
            Some(place(640, 200))
        );
        // Окно больше монитора — по его размеру.
        let big = Place {
            x: 5000,
            y: 5000,
            w: 4000,
            h: 3000,
        };
        assert_eq!(
            fit_on_screen(big, &[MAIN]),
            Some(Place {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080
            })
        );
    }

    #[test]
    fn no_screens_or_odd_size_leave_it_to_the_system() {
        assert_eq!(fit_on_screen(place(10, 10), &[]), None);
        let tiny = Place {
            x: 10,
            y: 10,
            w: 50,
            h: 50,
        };
        assert_eq!(fit_on_screen(tiny, &[MAIN]), None);
    }
}
