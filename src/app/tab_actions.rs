//! Действия с вкладкой: меню вкладки, звук и громкость, исходный код, печать, масштаб,
//! инструменты разработчика и ссылки, открытые в фоне.

use std::time::{Duration, Instant};

use wry::{
    Rect,
    dpi::{LogicalPosition, LogicalSize},
};

use super::{App, display_title};
use crate::{
    events::UserEvent,
    ipc::ToUi,
    tabs::{
        Tab, TabId, links, media, mini, omnibox, script,
        sound::{self, Heard},
        tools, volume, webview as tab_webview,
        zoom::Zoom,
    },
    ui::hotkeys::Hotkey,
};

impl App {
    /// Сочетания для страницы активной вкладки (Ctrl+U, Ctrl+P, Ctrl+M, F12, масштаб…).
    pub(super) fn page_hotkey(&mut self, hotkey: Hotkey) {
        let Some(id) = self.active() else {
            return;
        };
        match hotkey {
            Hotkey::ViewSource => return self.view_source(id),
            Hotkey::Mute => return self.toggle_mute(id),
            Hotkey::HardReload => return self.reload_tab_with(id, true),
            Hotkey::ZoomIn => return self.zoom_tab(id, Zoom::In),
            Hotkey::ZoomOut => return self.zoom_tab(id, Zoom::Out),
            Hotkey::ZoomReset => return self.zoom_tab(id, Zoom::Reset),
            _ => {}
        }
        let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) else {
            return;
        };
        match hotkey {
            Hotkey::DevTools => webview.open_devtools(),
            Hotkey::Print => {
                // Окно печати — внутри страницы: Esc и Enter должны попасть туда.
                let _ = webview.focus();
                tools::print(webview);
            }
            _ => {}
        }
    }

    // ---------- меню вкладки ----------

    pub(super) fn reload_tab(&mut self, id: TabId) {
        self.reload_tab_with(id, false);
    }

    /// Перезагрузка; `hard` — без кэша. Спящая вкладка просто просыпается.
    pub(super) fn reload_tab_with(&mut self, id: TabId, hard: bool) {
        let Some(tab) = self.tabs.get(id) else {
            return;
        };
        match &tab.webview {
            Some(webview) if hard => tools::reload_ignoring_cache(webview),
            Some(webview) => {
                let _ = webview.reload();
            }
            None if !tab.is_newtab() => {
                if let Err(err) = self.wake(id) {
                    eprintln!("не удалось разбудить вкладку: {err:#}");
                }
                // Её только что попросили обновить: по лимиту живых уснёт не она,
                // а та, что открывали давнее всех.
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.last_active = std::time::Instant::now();
                }
                self.limit_live_tabs();
                self.push_state();
            }
            None => {}
        }
    }

    /// Копия вкладки сразу за ней, как в Chrome.
    pub(super) fn duplicate_tab(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get(id) else {
            return;
        };
        // Вкладки истории, диспетчера задач и загрузок всегда одни: «Дублировать»
        // просто переходит на них.
        if tab.is_history() || tab.is_tasks() || tab.is_downloads() {
            return self.activate(id);
        }
        let (url, title, ai, win) = (tab.url.clone(), tab.title.clone(), tab.ai, tab.win);
        let (volume, zoom) = (tab.volume, tab.zoom);
        let end = self.settings.tab_choice("tabDuplicate") == "end";
        let anchor = self.tabs.active(win).unwrap_or(id);
        let space = self.tabs.space_of(anchor).unwrap_or(tab.space);
        let pinned = tab.pinned && self.tabs.get(anchor).is_some_and(|t| t.pinned);
        let at = if end {
            Some(usize::MAX)
        } else {
            self.tabs.index_of(anchor).map(|i| i + 1)
        };
        let group = if end {
            None
        } else {
            self.tabs.group_of(anchor)
        };
        // Группа остаётся непрерывной, даже если дублировали фоновую вкладку.
        let copy = self.tabs.add_in_group(win, url, title, ai, at, group);
        self.tabs.join_space(copy, space);
        // Копия той же страницы звучит и выглядит так же.
        if let Some(tab) = self.tabs.get_mut(copy) {
            tab.volume = volume;
            tab.zoom = zoom;
            tab.opener = Some(id);
        }
        // Копия закреплённой — тоже закреплённая, сразу за ней, как в Chrome.
        if pinned
            && !end
            && let Some(at) = at
        {
            self.tabs.set_pinned(copy, true);
            self.tabs.move_to(copy, at);
        }
        self.activate(copy);
    }

    /// «Закрепить вкладку» и «Открепить вкладку».
    pub(super) fn pin_tab(&mut self, id: TabId, pinned: bool) {
        if self.tabs.get(id).is_none_or(|t| t.pinned == pinned) {
            return;
        }
        self.tabs.set_pinned(id, pinned);
        self.session_dirty = true;
        self.push_state();
    }

    /// Значок динамика на вкладке, Ctrl+M и пункт меню.
    pub(super) fn toggle_mute(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get_mut(id).filter(|t| !t.is_newtab()) else {
            return;
        };
        tab.muted = !tab.muted;
        if let Some(webview) = &tab.webview {
            tools::set_muted(webview, tab.engine_muted());
        }
        self.push_state();
    }

    /// Ползунок в меню вкладки и колесо над значком динамика. Звук не включает и не
    /// выключает: это по-прежнему клик по значку и Ctrl+M.
    pub(super) fn set_volume(&mut self, id: TabId, volume: u8) {
        let Some(tab) = self.tabs.get_mut(id).filter(|t| !t.is_internal()) else {
            return;
        };
        let volume = volume::clamp(volume);
        if tab.volume == volume {
            return;
        }
        let was_muted = tab.engine_muted();
        tab.volume = volume;
        if let Some(webview) = &tab.webview {
            script::run(webview, &volume::apply(volume));
            // Через ноль: сначала скрипт, потом звук движка (см. `volume::ZERO_IS_MUTE`).
            if tab.engine_muted() != was_muted {
                tools::set_muted(webview, tab.engine_muted());
            }
        }
        self.session_dirty = true;
        self.push_state();
    }

    /// Громкость вкладки — её странице. Новая страница начинает с полной, поэтому
    /// полную не шлём. Без жеста пользователя (см. `tabs::script`).
    pub(super) fn apply_volume(tab: &Tab) {
        if !volume::SUPPORTED || volume::page_volume(tab.volume) == volume::FULL {
            return;
        }
        if let Some(webview) = &tab.webview {
            script::run(webview, &volume::apply(tab.volume));
        }
    }

    /// Закрывает все вкладки, кроме этой и закреплённых; она становится активной.
    /// Справа налево: тогда Ctrl+Shift+T возвращает их по одной на свои места.
    pub(super) fn close_other_tabs(&mut self, id: TabId) {
        let Some(win) = self.tabs.win_of(id) else {
            return;
        };
        if !self.tabs.is_active(id) {
            self.activate(id);
        }
        // Только в окне и пространстве этой вкладки; закреплённые остаются, как в Chrome
        // и Firefox.
        let space = self.tabs.space_of(id);
        let others: Vec<TabId> = self
            .tabs
            .in_window(win)
            .filter(|t| t.id != id && !t.pinned && self.same_space(t, space))
            .map(|t| t.id)
            .collect();
        if !self.confirm_tabs(others.len()) {
            return;
        }
        for other in others.into_iter().rev() {
            self.close_tab(other);
        }
    }

    /// Закрывает вкладки правее этой, кроме закреплённых. Если активная была среди
    /// них — активной станет эта.
    pub(super) fn close_tabs_right(&mut self, id: TabId) {
        let (Some(index), Some(win)) = (self.tabs.index_of(id), self.tabs.win_of(id)) else {
            return;
        };
        let space = self.tabs.space_of(id);
        let right: Vec<TabId> = self
            .tabs
            .in_window(win)
            .skip(index + 1)
            .filter(|t| !t.pinned && self.same_space(t, space))
            .map(|t| t.id)
            .collect();
        if !self.confirm_tabs(right.len()) {
            return;
        }
        if self.tabs.active(win).is_some_and(|a| right.contains(&a)) {
            self.activate(id);
        }
        for other in right.into_iter().rev() {
            self.close_tab(other);
        }
    }

    /// Вкладка в пространстве `space` (с выключенными пространствами — любая): меню
    /// вкладки трогает только вкладки, которые видно рядом с ней.
    fn same_space(&self, tab: &Tab, space: Option<crate::tabs::SpaceId>) -> bool {
        !self.tabs.spaces_enabled() || Some(tab.space) == space
    }

    // ---------- исходный код ----------

    /// Ctrl+U: исходный код страницы в новой вкладке рядом.
    fn view_source(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get(id) else {
            return;
        };
        let Some(url) = tools::source_url(&tab.url) else {
            return;
        };
        if !tools::CAN_VIEW_SOURCE {
            self.send(&ToUi::Toast {
                text: "Исходный код страницы пока открывается только в Windows",
            });
            return;
        }
        let (ai, win, group) = (tab.ai, tab.win, tab.group);
        let at = self.tabs.index_of(id).map(|i| i + 1);
        let source = self
            .tabs
            .add_in_group(win, url.clone(), display_title(&url), ai, at, group);
        self.activate(source);
    }

    // ---------- звук ----------

    pub(super) fn on_tab_audio(&mut self, id: TabId, playing: bool) {
        // Событие от уже выгруженной или припаркованной страницы.
        let Some(tab) = self.tabs.get_mut(id).filter(|t| t.webview.is_some()) else {
            return;
        };
        match tab.sound.heard(playing, Instant::now()) {
            Heard::Lit => {
                self.sync_memory_level(id);
                self.push_state();
            }
            // Значок гаснет, только если тишина продлится (паузы в видео, см. `tabs::sound`).
            Heard::Quiet => {
                let events = self.events.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(sound::HOLD);
                    let _ = events.send_event(UserEvent::TabQuiet(id));
                });
            }
            Heard::Same => {}
        }
        // Звук выводит процесс WebView2: в микшере Windows он должен зваться Axiom.
        #[cfg(windows)]
        if playing {
            crate::system::mixer::label_soon();
        }
    }

    /// Выдержка после тишины прошла (см. `on_tab_audio`): гасим значок, если вкладка
    /// так и молчит.
    pub(super) fn on_tab_quiet(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.sound.settle(Instant::now()) {
            self.sync_memory_level(id);
            self.push_state();
        }
    }

    /// Вкладка не на экране отдаёт память (экономный режим WebView2, см.
    /// `tab_webview::set_background`), на экране — снова обычный. Звучащая — тоже
    /// обычный: память экономной вкладки система может выгрузить на диск, и музыка
    /// или стрим в фоне заикались бы.
    pub(super) fn sync_memory_level(&self, id: TabId) {
        let Some(tab) = self.tabs.get(id) else {
            return;
        };
        let Some(webview) = &tab.webview else {
            return;
        };
        // На экране: активная или вторая половина её пары в развёрнутом окне, видео в
        // островке.
        let minimized = self
            .tabs
            .win_of(id)
            .and_then(|win| self.wins.iter().find(|w| w.id == win))
            .is_some_and(|w| w.minimized);
        let shown = (self.tabs.is_shown(id) && !minimized)
            || self.mini.as_ref().is_some_and(|s| s.id == id);
        tab_webview::set_background(webview, !shown && !tab.sound.on());
    }

    /// Окно свернули или развернули (событие размера, см. `on_window_event`). Свёрнутое
    /// окно не видно целиком: его страницы на экране, интерфейс и панель ИИ отдают
    /// память, как фоновые вкладки, — например, пока поверх идёт игра. Развернули —
    /// снова обычный режим. Страница со звуком остаётся в обычном (`sync_memory_level`).
    pub(super) fn sync_minimized(&mut self) {
        let minimized = self.win().window.is_minimized();
        if self.win().minimized == minimized {
            return;
        }
        self.win_mut().minimized = minimized;
        let win = self.win().id;
        tab_webview::set_background(&self.win().ui, minimized);
        // Панель ИИ — если она открыта: спрятанная и в развёрнутом окне не на экране.
        if self.ai_win == win
            && let Some(ai) = &self.ai.webview
        {
            tab_webview::set_background(ai, minimized || !self.ai.open);
        }
        let active = self.tabs.active(win);
        let side = active.and_then(|a| self.tabs.partner(a));
        for id in active.into_iter().chain(side) {
            self.sync_memory_level(id);
        }
    }

    // ---------- островок: что играет и кнопки (tabs::media) ----------

    /// Спросить страницу, что играет, и, если надо, нажать кнопку. Ответ уходит в
    /// интерфейс (`ToUi::Media`). Только живая страница: спящую не будим.
    pub(super) fn media(&mut self, id: TabId, action: Option<media::Action>) {
        match action {
            Some(media::Action::Peek) => {
                self.mini_open(id);
                return;
            }
            Some(media::Action::Unpeek) => {
                if let Some(show) = self.mini.as_ref().filter(|s| s.id == id) {
                    show.stop();
                }
                return;
            }
            // Видео в окошко: из островка сразу (без анимации), потом окошко — по клику.
            Some(media::Action::Pip) => {
                if self.mini.as_ref().is_some_and(|s| s.id == id) {
                    self.mini_finish(id);
                }
                if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
                    script::run_as_click(webview, &media::action(media::Action::Pip));
                }
                self.ask_media(id);
                return;
            }
            _ => {}
        }
        let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) else {
            return;
        };
        if let Some(a) = action {
            script::run(webview, &media::action(a));
        }
        self.ask_media(id);
    }

    fn ask_media(&self, id: TabId) {
        let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) else {
            return;
        };
        let events = self.events.clone();
        script::ask(webview, media::QUERY, move |raw| {
            let _ = events.send_event(UserEvent::TabMedia { id, raw });
        });
    }

    // ---------- видео внутри островка (tabs::mini) ----------

    /// Навели мышь на чёлку: страница готовит видео (`MiniReady`), потом вкладка выезжает
    /// из чёлки. Только вкладка в фоне: на своей вкладке видео и так видно. Остров ещё
    /// уезжает — разворачивается обратно с того места, где он сейчас.
    fn mini_open(&mut self, id: TabId) {
        if let Some(show) = &self.mini {
            if show.id != id {
                // Показано другое видео: интерфейс снова «без видео».
                self.send(&ToUi::Peek {
                    id,
                    on: false,
                    height: 0.0,
                });
            } else if show.closing {
                self.mini_reopen(id);
            } else if show.anim.is_some() {
                // Уже выехал, а интерфейс об этом не знает — напомнить.
                let height = self.mini_height();
                self.send(&ToUi::Peek {
                    id,
                    on: true,
                    height,
                });
            }
            return;
        }
        let webview = self.tabs.get(id).and_then(|t| t.webview.as_ref());
        // Видео в островке — Windows и Linux (см. `tabs::mini`).
        let (Some(webview), Some(_), false, true) = (
            webview,
            self.win().island_dock,
            // Вкладка на экране (и вторая половина разделённого вида) — не в островок.
            self.tabs.is_shown(id),
            cfg!(any(windows, target_os = "linux")),
        ) else {
            self.send(&ToUi::Peek {
                id,
                on: false,
                height: 0.0,
            });
            return;
        };
        let events = self.events.clone();
        let asked = script::ask(webview, &media::action(media::Action::Peek), move |raw| {
            let _ = events.send_event(UserEvent::MiniReady { id, raw });
        });
        if asked {
            self.mini = Some(mini::Show::new(id));
        } else {
            self.send(&ToUi::Peek {
                id,
                on: false,
                height: 0.0,
            });
        }
    }

    /// Страница знает размер видео: вкладка встаёт под чёлку (остров пока нулевой высоты),
    /// страница выводит видео поверх себя, и, когда она его нарисует, остров выезжает
    /// (`MiniShown`). Сразу нельзя: спрятанная вкладка на первом кадре показала бы себя,
    /// какой её видели в последний раз (шапку сайта вместо видео).
    pub(super) fn mini_ready(&mut self, id: TabId, raw: &str) {
        let size = mini::video_size(raw);
        let wanted = self.mini.as_ref().is_some_and(|s| s.id == id && !s.closing);
        let (Some(size), true) = (size, wanted) else {
            // Показывать нечего или уже не нужно: страницу — как была.
            if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
                script::run(webview, &media::action(media::Action::Unpeek));
            }
            if self.mini.as_ref().is_some_and(|s| s.id == id) {
                self.mini = None;
            }
            self.send(&ToUi::Peek {
                id,
                on: false,
                height: 0.0,
            });
            return;
        };
        let shared = match self.mini.as_mut() {
            Some(show) => {
                show.video = Some(size);
                show.shared.clone()
            }
            None => return,
        };
        self.place_mini();
        if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
            tab_webview::set_background(webview, false);
            let _ = webview.set_visible(true);
            tab_webview::raise(webview);
        }
        // Linux: спрятанному webview GTK места не даёт (`gtk_place`), а окна GDK для формы
        // у него может ещё не быть — ставим остров ещё раз, уже показанному. Кадр
        // нарисуется после, так что вкладка целиком не мелькнёт.
        if cfg!(target_os = "linux") {
            self.place_mini();
        }
        self.sync_mini_areas();
        // Мышь следим уже сейчас: ушла с чёлки или показ сняли (адресная строка, окно
        // свернули), пока страница готовит видео, — остров так и не выезжает.
        let events = self.events.clone();
        mini::watch(shared, move || {
            let _ = events.send_event(UserEvent::MiniEnded(id));
        });
        let serial = self.mini.as_ref().map_or(0, |s| s.serial);
        let events = self.events.clone();
        let asked = self
            .tabs
            .get(id)
            .and_then(|t| t.webview.as_ref())
            .is_some_and(|webview| {
                script::ask_after(webview, media::MINI_PAINTED, move |raw| {
                    mini::log_for_tests(&format!("painted {raw}"));
                    // WebKitGTK возвращает само обещание, WebView2 — его результат.
                    let ready = !cfg!(windows) || raw == "true";
                    let _ = events.send_event(UserEvent::MiniShown { id, serial, ready });
                })
            });
        if !asked {
            self.mini_shown(id, serial, !cfg!(windows));
            return;
        }
        // Страница не ответила и за свой предел (`media` — 500 мс): на Windows возвращаем
        // вкладку на место — в вырезе был бы сайт. Первый ответ решает, второй не ждут.
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(mini::PAINT_WAIT);
            let ready = !cfg!(windows);
            let _ = events.send_event(UserEvent::MiniShown { id, serial, ready });
        });
    }

    /// Видео нарисовано: остров выезжает, чёлка в тот же миг раздаётся до его ширины.
    pub(super) fn mini_shown(&mut self, id: TabId, serial: u32, ready: bool) {
        if self.mini.as_ref().is_some_and(|s| {
            s.id == id && s.serial == serial && !s.closing && s.anim.is_none() && s.video.is_some()
        }) {
            if ready {
                self.mini_animate(true);
            } else {
                self.mini_finish(id);
            }
        }
    }

    /// Остров трогается: выезжает (`open`) или уезжает — с той доли, где он сейчас. В тот
    /// же миг интерфейс раздвигает или сужает чёлку (`ToUi::Peek`) с той же длительностью
    /// и кривой, а видео на странице проявляется или гаснет.
    fn mini_animate(&mut self, open: bool) {
        let speed = self.mini_dock().map_or(1.0, |d| d.speed);
        let height = if open { self.mini_height() } else { 0.0 };
        let Some(show) = self.mini.as_mut() else {
            return;
        };
        let now = Instant::now();
        let anim = mini::Anim::new(open, show.k(now), speed, now + mini::UI_LAG);
        show.anim = Some(anim);
        show.run = show.run.wrapping_add(1);
        let (id, run) = (show.id, show.run);
        mini::log_for_tests(&format!("anim open={open} from={:.3}", anim.from));
        self.send(&ToUi::Peek {
            id,
            on: open,
            height,
        });
        // Видео — полной длительностью: обращённый переход страница укоротит сама, как
        // и чёлку; гаснет оно быстрее, чем уезжает остров.
        if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
            let (m, part) = if open {
                (mini::OPEN, 1.0)
            } else {
                (mini::CLOSE, mini::FADE_OUT)
            };
            let ms = m.ms * part * speed.clamp(0.0, 3.0);
            script::run(webview, &media::mini_fade(open, ms, m.curve));
        }
        // Кадры: поток будит главный раз за кадр экрана, пока анимация не кончится. Доля —
        // по часам (`mini::Anim`), так что опоздавший кадр ничего не сбивает.
        let events = self.events.clone();
        let end = anim.end() + Duration::from_millis(20);
        std::thread::spawn(move || {
            loop {
                mini::next_frame();
                if events.send_event(UserEvent::MiniFrame { id, run }).is_err()
                    || Instant::now() >= end
                {
                    return;
                }
            }
        });
        // Последний кадр — и когда экран кадров не выводит (выключен): остров должен
        // встать на место или уехать в любом случае.
        let events = self.events.clone();
        std::thread::spawn(move || {
            std::thread::sleep(end.saturating_duration_since(Instant::now()));
            let _ = events.send_event(UserEvent::MiniFrame { id, run });
        });
    }

    pub(super) fn mini_frame(&mut self, id: TabId, run: u32) {
        let Some(show) = self.mini.as_ref().filter(|s| s.id == id && s.run == run) else {
            return;
        };
        // Уехал целиком — показ кончен.
        if show.closing && show.anim.is_some_and(|a| a.done(Instant::now())) {
            self.mini_finish(id);
        } else {
            self.place_mini();
        }
    }

    /// Мышь ушла с чёлки и острова (или показ остановили): остров уезжает в чёлку.
    pub(super) fn mini_ended(&mut self, id: TabId) {
        let Some(show) = self.mini.as_mut().filter(|s| s.id == id && !s.closing) else {
            return;
        };
        show.closing = true;
        show.stop();
        // Остров ещё не тронулся (страница готовила видео) — уезжать нечему.
        if show.anim.is_none() {
            self.mini_finish(id);
            return;
        }
        self.mini_animate(false);
    }

    /// Мышь вернулась на чёлку, пока остров уезжал: он снова выезжает, с того же места.
    fn mini_reopen(&mut self, id: TabId) {
        let Some(show) = self.mini.as_mut().filter(|s| s.id == id && s.closing) else {
            return;
        };
        // Прежнее слежение за мышью уже кончилось (оно и начало уезд) — нужно новое.
        show.closing = false;
        show.shared = mini::Handle::default();
        let shared = show.shared.clone();
        self.sync_mini_areas();
        let events = self.events.clone();
        mini::watch(shared, move || {
            let _ = events.send_event(UserEvent::MiniEnded(id));
        });
        self.mini_animate(true);
    }

    /// Показ закончен: страница как была, вкладка — снова на своём месте (в фоне — скрыта).
    pub(super) fn mini_finish(&mut self, id: TabId) {
        let Some(show) = self.mini.take_if(|s| s.id == id) else {
            return;
        };
        show.stop();
        let active = self.tabs.is_active(id);
        // Окно островка — окно вкладки.
        let win = self.tabs.win_of(id).and_then(|w| self.win_by(w));
        let (scale, content) = win.map_or((1.0, None), |w| (w.window.scale_factor(), w.content));
        if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
            script::run(webview, &media::action(media::Action::Unpeek));
            mini::round_bottom(webview, None, 0.0, scale);
            if !active {
                let _ = webview.set_visible(false);
            }
            if let Some(rect) = content {
                tab_webview::set_bounds(webview, rect);
            }
        }
        self.sync_memory_level(id);
        let win = self.tabs.win_of(id).unwrap_or(self.cur);
        self.send_to(
            win,
            &ToUi::Peek {
                id,
                on: false,
                height: 0.0,
            },
        );
        self.ask_media(id);
    }

    /// Высота острова с видео (логические px), 0 — показа нет.
    fn mini_height(&self) -> f64 {
        let video = self.mini.as_ref().and_then(|s| s.video);
        match (video, self.mini_dock()) {
            (Some((vw, vh)), Some(dock)) => dock.island(vw, vh).h,
            _ => 0.0,
        }
    }

    /// Остров на месте: под чёлкой, скруглён снизу; видна его часть по доле выезда
    /// (`mini::Show::k`) — от ширины чёлки до всей ширины и от нуля до всей высоты.
    ///
    /// Windows: вкладка остаётся своего размера (сайт не перестраивает страницу), только
    /// встаёт левым верхним углом в угол острова (в боковой панели он левее страницы);
    /// видно лишь вырез острова — `SetWindowRgn` режет и картинку, и мышь.
    ///
    /// Linux: вырез держится на обработчике `draw` и форме окна GDK, а на Wayland
    /// с NVIDIA (WebKitGTK рисует через GL) он не режет: поверх окна и открытых настроек
    /// выезжала вся страница. Поэтому вкладка размером с сам остров — за его край она
    /// не нарисуется никак, а вырез только скругляет низ и ведёт выезд. Сайт при этом
    /// перестраивается под узкое окно, но видео уже вынесено поверх страницы
    /// (`popover`, `position: fixed`) и остаётся в острове; YouTube в узком окне
    /// переставляет плеер, и браузер снимает видео с верхнего слоя — страница
    /// возвращает его туда сама (`tabs::media`).
    ///
    /// Видео страница ставит ровно в остров, с рамкой [`mini::PAD`] — раньше, чем вкладка
    /// сожмётся: иначе плеер успел бы стать меньше, чем «видео для островка».
    fn place_mini(&mut self) {
        let win = self.mini_win();
        let (scale, content) = (win.window.scale_factor(), win.content);
        let (Some(show), Some(dock), Some(content)) = (&self.mini, self.mini_dock(), content)
        else {
            return;
        };
        let Some((vw, vh)) = show.video else {
            return;
        };
        let Some(webview) = self.tabs.get(show.id).and_then(|t| t.webview.as_ref()) else {
            return;
        };
        let island = dock.island(vw, vh);
        let size = if cfg!(target_os = "linux") {
            LogicalSize::new(island.w, island.h)
        } else {
            content.size.to_logical::<f64>(scale)
        };
        let video = (
            mini::PAD,
            mini::PAD,
            island.w - 2.0 * mini::PAD,
            island.h - 2.0 * mini::PAD,
            scale,
        );
        let send_video = show.sent != Some(video);
        if send_video {
            script::ask(
                webview,
                &media::mini_script(video.0, video.1, video.2, video.3, scale),
                |raw| mini::log_for_tests(&format!("mini script: {raw}")),
            );
        }
        // Место вкладки — только когда оно другое: каждый кадр двигать окно незачем.
        let at = (island.x, island.y, size.width, size.height);
        if show.at != Some(at) {
            tab_webview::set_bounds_hanging(
                webview,
                Rect {
                    position: LogicalPosition::new(island.x, island.y).into(),
                    size: size.into(),
                },
            );
        }
        let k = show.k(Instant::now());
        let cut = island.cut(k, dock.from);
        mini::round_bottom(webview, Some(cut), mini::RADIUS, scale);
        mini::log_for_tests(&format!("frame k={k:.3} w={:.1} h={:.1}", cut.w, cut.h));
        #[cfg(target_os = "linux")]
        if cfg!(debug_assertions) {
            mini::log_for_tests(&format!("place {}", tab_webview::geometry(webview)));
        }
        if let Some(show) = self.mini.as_mut() {
            show.at = Some(at);
            if send_video {
                show.sent = Some(video);
            }
        }
    }

    /// Окно островка с видео: окно его вкладки (пока показа нет — текущее).
    fn mini_win(&self) -> &super::Win {
        self.mini
            .as_ref()
            .and_then(|s| self.tabs.win_of(s.id))
            .and_then(|w| self.win_by(w))
            .unwrap_or_else(|| self.win())
    }

    fn mini_dock(&self) -> Option<mini::Dock> {
        let d = self.mini_win().island_dock?;
        Some(mini::Dock {
            cx: d.cx,
            top: d.top,
            width: d.width,
            notch_top: d.notch_top,
            from: d.from,
            speed: d.speed,
        })
    }

    /// Чёлка и остров для слежения за мышью: на Windows в px экрана, на Linux — в
    /// логических px окна (на Wayland окно не знает, где оно на экране).
    fn sync_mini_areas(&self) {
        let Some(show) = &self.mini else {
            return;
        };
        let areas = (|| {
            let (vw, vh) = show.video?;
            let dock = self.mini_dock()?;
            let window = &self.mini_win().window;
            if window.is_minimized() {
                return None;
            }
            if cfg!(target_os = "linux") {
                tab_webview::track_pointer_in(window);
                return Some((dock.notch(), dock.island(vw, vh)));
            }
            let scale = window.scale_factor();
            let origin = window.inner_position().ok()?;
            let screen = |a: mini::Area| mini::Area {
                x: f64::from(origin.x) + a.x * scale,
                y: f64::from(origin.y) + a.y * scale,
                w: a.w * scale,
                h: a.h * scale,
            };
            Some((screen(dock.notch()), screen(dock.island(vw, vh))))
        })();
        if let Ok(mut s) = show.shared.lock() {
            s.areas = areas;
        }
    }

    /// Окно переехало, поменяло размер или чёлка сдвинулась: остров — снова под чёлку.
    pub(super) fn redock_mini(&mut self) {
        // Остров — в другом окне: это окно его не касается.
        if self
            .mini
            .as_ref()
            .is_some_and(|s| self.tabs.win_of(s.id) != Some(self.cur))
        {
            return;
        }
        // На той же доле выезда, что и сейчас: посреди анимации остров не прыгает.
        if self.mini.as_ref().is_some_and(|s| s.video.is_some()) {
            self.place_mini();
        }
        self.sync_mini_areas();
    }

    /// Остров поверх всего (выше только что показанной вкладки).
    pub(super) fn raise_mini(&self) {
        if let Some(show) = &self.mini
            && let Some(webview) = self.tabs.get(show.id).and_then(|t| t.webview.as_ref())
        {
            tab_webview::raise(webview);
        }
    }
}

impl App {
    // ---------- ссылки в новой вкладке ----------

    /// Сайт просит новое окно. Сначала спрашиваем страницу, не средний ли это клик
    /// или Ctrl+клик (см. `tabs::links`): тогда вкладка откроется в фоне.
    pub(super) fn open_from_page(&mut self, url: String, ai: bool, from: Option<TabId>) {
        if !omnibox::is_navigable(&url) {
            return;
        }
        let source = from
            .and_then(|id| self.tabs.get(id))
            .and_then(|t| t.webview.as_ref());
        let Some(webview) = source else {
            self.add_page_tab(url, ai, from, false);
            return;
        };
        let events = self.events.clone();
        let target = url.clone();
        // Без жеста (см. `tabs::script`): иначе этот вопрос сам давал бы странице
        // «клик», и после одного настоящего клика она открывала бы окна цепочкой.
        let asked = script::ask(webview, &links::probe(&url), move |raw| {
            let _ = events.send_event(UserEvent::PageTab {
                url: target.clone(),
                ai,
                from,
                background: links::answer(&raw),
            });
        });
        if !asked {
            self.add_page_tab(url, ai, from, false);
        }
    }

    /// Окно сайта — вкладкой рядом с открывшей его: webview уже создан под это
    /// окно и сам грузит адрес (`popups::open_linked`). `background: None` —
    /// сначала спросить страницу, как в [`Self::open_from_page`].
    #[cfg_attr(not(windows), allow(unused_variables))]
    pub(super) fn adopt_popup(
        &mut self,
        id: TabId,
        url: String,
        from: TabId,
        ai: bool,
        background: Option<bool>,
    ) {
        #[cfg(windows)]
        {
            let background = match background {
                Some(background) => background,
                None => {
                    let source = self.tabs.get(from).and_then(|t| t.webview.as_ref());
                    let events = self.events.clone();
                    let target = url.clone();
                    let asked = source.is_some_and(|webview| {
                        script::ask(webview, &links::probe(&url), move |raw| {
                            let _ = events.send_event(UserEvent::PopupTab {
                                id,
                                url: target.clone(),
                                from,
                                ai,
                                background: Some(links::answer(&raw)),
                            });
                        })
                    });
                    if asked {
                        return;
                    }
                    false
                }
            };
            let Some((webview, private)) = crate::tabs::popups::take_linked(id) else {
                return;
            };
            // Окно сайта создано в служебном окне — вкладкой оно встаёт в окно открывшей.
            let win = self.tabs.win_of(from).unwrap_or(self.cur);
            // Открывшую уже закрыли, а окно здесь другого вида: страница инкогнито
            // не встаёт в обычное окно, и наоборот.
            if self.tabs.is_private_window(win) != private {
                return;
            }
            self.enter(win);
            if win != self.host_win
                && let Err(err) = tab_webview::reparent(&webview, &self.win().window)
            {
                eprintln!("окно сайта не переехало в окно вкладки: {err:#}");
            }
            let background =
                (background || self.settings.tab_flag("tabBackground")) && self.active().is_some();
            if background && let Some(rect) = self.win().content {
                tab_webview::set_bounds(&webview, rect);
            }
            // Сразу за открывшей, в её группе и пространстве.
            let (at, group) = self.tab_position(Some(from));
            self.tabs
                .adopt(win, id, url.clone(), display_title(&url), ai, at, group);
            if let Some(space) = self.tabs.space_of(from) {
                self.tabs.join_space(id, space);
            }
            let Some(tab) = self.tabs.get_mut(id) else {
                return;
            };
            tab.opener = Some(from);
            tab.from_page = true;
            tab.webview = Some(webview);
            tab.loading = true;
            tab.loaded = true;
            if background {
                self.limit_live_tabs();
                self.session_dirty = true;
                self.push_state();
            } else {
                self.activate(id);
                // Клавиатура — новой странице, как у вкладки, открытой по адресу.
                self.focus_active_page();
            }
            // Ссылка на файл: загрузка могла начаться, пока страница отвечала
            // про фон, — пустую вкладку тогда закрываем сейчас.
            if self.downloads.is_busy(id) {
                self.close_blank_tab(id);
            }
        }
    }

    /// Окно сайта закрылось само (`window.close()`): закрыть его вкладку и
    /// вернуться на открывшую. Ещё не вкладка (страница не ответила про фон) —
    /// просто выбросить webview.
    pub(super) fn popup_closed(&mut self, id: TabId) {
        if self.tabs.get(id).is_none() {
            #[cfg(windows)]
            drop(crate::tabs::popups::take_linked(id));
            return;
        }
        let back = self.tabs.get(id).and_then(|t| t.opener);
        self.close_tab_then(id, false, back);
    }

    /// Новая вкладка со страницы: сразу за вкладкой-источником и её прежними «детьми».
    /// В фоне страница грузится сразу, как в Chrome; лишние фоновые уснут по лимиту.
    pub(super) fn add_page_tab(
        &mut self,
        url: String,
        ai: bool,
        from: Option<TabId>,
        background: bool,
    ) {
        if !omnibox::is_navigable(&url) {
            return;
        }
        let win = from.and_then(|f| self.tabs.win_of(f)).unwrap_or(self.cur);
        self.enter(win);
        let (at, group) = self.tab_position(from);
        let background = background || (from.is_some() && self.settings.tab_flag("tabBackground"));
        let id = self
            .tabs
            .add_in_group(win, url.clone(), display_title(&url), ai, at, group);
        // И в пространство открывшей, даже если сейчас открыто другое.
        if let Some(space) = from.and_then(|f| self.tabs.space_of(f)) {
            self.tabs.join_space(id, space);
        }
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.opener = from;
            tab.from_page = from.is_some();
        }
        if !background || self.active().is_none() {
            self.activate(id);
            return;
        }
        if let Err(err) = self.wake(id) {
            eprintln!("не удалось открыть вкладку в фоне: {err:#}");
        }
        self.limit_live_tabs();
        self.session_dirty = true;
        self.push_state();
    }
}
