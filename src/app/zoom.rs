//! Масштаб страниц: ступени по клавишам и кнопкам окошка, Ctrl+колёсико,
//! масштаб по сайтам и вырез в странице под окошком (см. `tabs::zoom`).

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use super::App;
use crate::{
    ipc::{self, ToUi},
    storage::{Paths, zoom::SiteZoom},
    tabs::{
        TabId, WinId,
        zoom::{self, Area, Event, Zoom},
    },
};

/// WebView2 сбрасывает масштаб от Ctrl+колёсика при переходе на новую страницу —
/// к последнему масштабу, заданному нами, и сообщает об этом сразу после
/// `ContentLoading`. Столько после начала страницы такое событие считаем сбросом.
const RESET_WINDOW: Duration = Duration::from_secs(1);

pub(super) struct State {
    sites: SiteZoom,
    /// Масштаб сайтов, заданный в окнах инкогнито: только в памяти, до закрытия
    /// последнего из них. Чего тут нет — как в обычных окнах.
    private: HashMap<String, f64>,
    /// Масштаб сайтов поменялся, а файл ещё не записан.
    dirty: bool,
    /// Окошко масштаба на экране: где оно (логические px окна) и радиус его углов.
    bubble: Option<(Area, f64)>,
    /// Окно, где окошко масштаба.
    bubble_win: WinId,
    /// Вкладки, в webview которых прорезаны вырезы (см. `App::sync_holes`).
    holed: Vec<TabId>,
    /// Вырезы прорезаны и в панели ИИ.
    ai_holed: bool,
    /// Когда во вкладках началась новая страница (см. [`RESET_WINDOW`]).
    started: Vec<(TabId, Instant)>,
}

impl State {
    pub(super) fn load(paths: &Paths) -> Self {
        Self {
            sites: SiteZoom::load(paths),
            private: HashMap::new(),
            dirty: false,
            bubble: None,
            bubble_win: 0,
            holed: Vec::new(),
            ai_holed: false,
            started: Vec::new(),
        }
    }

    /// Вкладка только что начала новую страницу.
    fn just_started(&self, id: TabId) -> bool {
        self.started
            .iter()
            .any(|&(tab, at)| tab == id && at.elapsed() < RESET_WINDOW)
    }

    pub(super) fn save_if_dirty(&mut self, paths: &Paths) {
        if !self.dirty {
            return;
        }
        match self.sites.save(paths) {
            Ok(()) => self.dirty = false,
            Err(err) => eprintln!("масштаб сайтов не сохранён: {err:#}"),
        }
    }

    /// Масштаб для страницы по адресу: запомненный для её сайта (незнакомый — 100 %),
    /// во вкладке инкогнито (`private`) — сначала заданный в инкогнито.
    /// `None` — у адреса нет сайта, остаётся масштаб вкладки.
    pub(super) fn for_tab(&self, url: &str, private: bool) -> Option<f64> {
        let site = zoom::site(url)?;
        Some(match self.private.get(&site) {
            Some(&level) if private => level,
            _ => self.sites.get(&site),
        })
    }

    /// Закрылось последнее окно инкогнито.
    pub(super) fn forget_private(&mut self) {
        self.private.clear();
    }
}

impl App {
    /// Ступень масштаба: Ctrl+=, Ctrl+−, Ctrl+0, кнопки окошка, Ctrl+колёсико на Linux.
    pub(super) fn zoom_tab(&mut self, id: TabId, step: Zoom) {
        let Some(tab) = self.tabs.get(id).filter(|t| t.webview.is_some()) else {
            return;
        };
        let level = zoom::next(tab.zoom, step);
        self.user_zoom(id, level);
    }

    /// Кнопки окошка масштаба. Щелчок по окошку увёл фокус в интерфейс — отдаём его
    /// обратно странице: окошко не должно забирать клавиатуру у страницы.
    pub(super) fn zoom_from_bubble(&mut self, step: Zoom) {
        let Some(id) = self.active() else {
            return;
        };
        self.zoom_tab(id, step);
        if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
            let _ = webview.focus();
        }
    }

    /// Человек поменял масштаб вкладки: запоминаем его для сайта, как в Chrome сразу
    /// меняем и другие вкладки этого сайта и показываем окошко масштаба.
    fn user_zoom(&mut self, id: TabId, level: f64) {
        let level = level.clamp(zoom::MIN, zoom::MAX);
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let changed = !zoom::same(tab.zoom, level);
        let private = tab.private;
        tab.zoom = level;
        // WebView2: заданный нами масштаб — масштаб вкладки, его не сбросит переход
        // на другую страницу (масштаб от Ctrl+колёсика сбросил бы). Поэтому задаём
        // и тот, что движок только что выставил сам.
        if let Some(webview) = &tab.webview {
            zoom::set(webview, level);
        }
        if let Some(site) = zoom::site(&tab.url) {
            // Масштаб из окна инкогнито в профиль не пишется.
            if private {
                self.zoom.private.insert(site.clone(), level);
            } else if self.zoom.sites.set(&site, level) {
                self.zoom.dirty = true;
            }
            for other in self
                .tabs
                .iter_mut()
                .filter(|t| t.id != id && t.private == private)
            {
                if zoom::same(other.zoom, level) || zoom::site(&other.url).as_ref() != Some(&site) {
                    continue;
                }
                other.zoom = level;
                if let Some(webview) = &other.webview {
                    zoom::set(webview, level);
                }
            }
        }
        // Окошко — раньше состояния вкладок: значок в адресной строке при возврате
        // к 100 % тогда не пропадает на миг перед тем, как окошко его покажет.
        if self.tabs.is_active(id) && (changed || !zoom::same(level, 1.0)) {
            self.send(&ToUi::Zoom {
                id,
                zoom: zoom::percent(level),
            });
        }
        self.push_state();
    }

    /// Движок сообщил о масштабе (WebView2) или Ctrl+колёсико над страницей (Linux).
    pub(super) fn on_tab_zoom(&mut self, id: TabId, event: Event) {
        match event {
            Event::Step(step) => self.zoom_tab(id, step),
            Event::Changed => {
                let Some(tab) = self.tabs.get(id) else {
                    return;
                };
                let Some(level) = tab.webview.as_ref().and_then(zoom::current) else {
                    return;
                };
                // Отклик на наш же вызов: у движка уже масштаб вкладки. Сравниваем с тем,
                // что у движка сейчас, а не с числом из события: после двух быстрых
                // Ctrl+= первое событие пришло бы с уже устаревшим масштабом.
                if zoom::same(level, tab.zoom) {
                    return;
                }
                // Сброс при переходе (см. `RESET_WINDOW`) — это не человек: возвращаем
                // масштаб вкладки. Обычно до этого не доходит: масштаб от колёсика
                // мы сразу задаём сами, и сбрасывать WebView2 становится не к чему.
                if self.zoom.just_started(id) {
                    if let Some(webview) = &tab.webview {
                        zoom::set(webview, tab.zoom);
                    }
                    return;
                }
                self.user_zoom(id, level);
            }
        }
    }

    /// Во вкладке открылась страница (`started`) или догрузилась: масштаб её сайта.
    /// Сверяемся и с движком: WebView2 мог сам вернуть масштаб при переходе.
    pub(super) fn sync_page_zoom(&mut self, id: TabId, started: bool) {
        if started {
            self.zoom
                .started
                .retain(|&(tab, at)| tab != id && at.elapsed() < RESET_WINDOW);
            self.zoom.started.push((id, Instant::now()));
        }
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let level = self.zoom.for_tab(&tab.url, tab.private).unwrap_or(tab.zoom);
        let engine = tab.webview.as_ref().and_then(zoom::current);
        if zoom::same(tab.zoom, level) && engine.is_none_or(|e| zoom::same(e, level)) {
            return;
        }
        tab.zoom = level;
        if let Some(webview) = &tab.webview {
            zoom::set(webview, level);
        }
    }

    /// Окошко масштаба показалось или спряталось.
    pub(super) fn set_zoom_bubble(&mut self, rect: Option<ipc::Rect>, radius: f64) {
        self.zoom.bubble = rect.map(|r| {
            let area = Area {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            };
            (area, radius)
        });
        self.zoom.bubble_win = self.cur;
        self.sync_holes();
    }

    /// Подсказки адресной строки или меню открылись, сменили место или закрылись
    /// (пустой список). Страница под ними не прячется — в ней прорезаются вырезы.
    pub(super) fn set_popup_holes(&mut self, holes: Vec<ipc::PopupHole>) {
        let popups: Vec<(Area, f64)> = holes
            .into_iter()
            .map(|p| {
                let area = Area {
                    x: p.x,
                    y: p.y,
                    w: p.w,
                    h: p.h,
                };
                (area, p.radius)
            })
            .collect();
        // Окно расширения — отдельное окно поверх всего: под меню ему не место.
        #[cfg(windows)]
        if !popups.is_empty() && self.win().popups.is_empty() {
            self.close_extension_popup();
        }
        self.win_mut().popups = popups;
        self.sync_holes();
    }

    /// Вырезы в нативных webview под окнами интерфейса: под окошком масштаба (щита,
    /// WARP) — в окне, где оно открыто, и под подсказками и меню (`Win::popups`) — в
    /// каждом окне. Режутся страница активной вкладки (в разделённом виде — обе
    /// половины) и панель ИИ, если окно на неё заходит. Во весь экран страница
    /// закрывает и окна интерфейса — вырезов нет.
    pub(super) fn sync_holes(&mut self) {
        let mut pages: Vec<(TabId, Vec<zoom::Hole>)> = Vec::new();
        let mut ai: Vec<zoom::Hole> = Vec::new();
        for w in &self.wins {
            if w.fullscreen.is_on() {
                continue;
            }
            let mut cuts = w.popups.clone();
            if w.id == self.zoom.bubble_win
                && let Some(bubble) = self.zoom.bubble
            {
                cuts.push(bubble);
            }
            if cuts.is_empty() {
                continue;
            }
            // WebView2 режет окно в физических пикселях, GTK — в логических.
            let scale = if cfg!(windows) {
                w.window.scale_factor()
            } else {
                1.0
            };
            let cut = |area: Area| -> Vec<zoom::Hole> {
                cuts.iter()
                    .filter_map(|&(rect, radius)| zoom::hole(rect, radius, area, scale))
                    .collect()
            };
            // Страница активной вкладки, в разделённом виде — обе половины, каждая
            // со своего места.
            let places = w
                .content
                .map(|rect| self.page_places(w, rect, true))
                .unwrap_or_default();
            for (id, place) in places {
                if self.tabs.get(id).is_some_and(|t| t.webview.is_some()) {
                    let holes = cut(logical_area(place, w));
                    if !holes.is_empty() {
                        pages.push((id, holes));
                    }
                }
            }
            if self.ai_win == w.id
                && self.ai.open
                && let Some(area) = w.ai_rect.map(|r| logical_area(r, w))
            {
                ai = cut(area);
            }
        }
        for old in std::mem::take(&mut self.zoom.holed) {
            if !pages.iter().any(|(id, _)| *id == old)
                && let Some(webview) = self.tabs.get(old).and_then(|t| t.webview.as_ref())
            {
                zoom::set_holes(webview, &[]);
            }
        }
        for (id, holes) in pages {
            if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
                zoom::set_holes(webview, &holes);
                self.zoom.holed.push(id);
            }
        }
        if (self.zoom.ai_holed || !ai.is_empty())
            && let Some(webview) = &self.ai.webview
        {
            zoom::set_holes(webview, &ai);
        }
        self.zoom.ai_holed = !ai.is_empty();
    }

    /// Вкладка уходит в другое окно или закрывается: вырезы в ней — прочь.
    pub(super) fn clear_holes(&mut self, id: TabId) {
        if let Some(at) = self.zoom.holed.iter().position(|&t| t == id) {
            self.zoom.holed.remove(at);
            if let Some(webview) = self.tabs.get(id).and_then(|t| t.webview.as_ref()) {
                zoom::set_holes(webview, &[]);
            }
        }
    }
}

/// Область окна в логических px.
fn logical_area(rect: wry::Rect, win: &super::Win) -> Area {
    let scale = win.window.scale_factor();
    let at = rect.position.to_logical::<f64>(scale);
    let size = rect.size.to_logical::<f64>(scale);
    Area {
        x: at.x,
        y: at.y,
        w: size.width,
        h: size.height,
    }
}
