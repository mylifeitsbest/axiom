//! Пробуждение вкладки. До первой отрисовки WebView2 показывает только фон,
//! и тяжёлый сайт подолгу стоял бы пустым. Поэтому, пока уснувшая страница
//! грузится, на её месте заглушка интерфейса с иконкой и названием сайта
//! («Просыпается…»), а страница появляется, когда в ней есть что показать
//! (см. `tabs::waking`).

use std::time::{Duration, Instant};

use super::App;
use crate::{
    events::UserEvent,
    tabs::{
        TabId, script,
        waking::{self, Event, LIMIT, STEP},
        webview as tab_webview,
    },
};

impl App {
    /// Webview уснувшей вкладки только что создан спрятанным.
    pub(super) fn begin_waking(&mut self, id: TabId) {
        let covered = self.covered();
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        tab.waking = Some(Instant::now());
        if let Some(webview) = &tab.webview {
            tab_webview::set_behind(webview, true);
            // Фокус — как у открытой страницы: адресная строка не остаётся
            // в фокусе, а клавиши после пробуждения уходят странице.
            if !covered {
                let _ = webview.focus();
            }
        }
        // Под окном интерфейса страница «видима» и грузится как открытая.
        self.apply_layout();
        let first = Instant::now() + Duration::from_millis(80);
        self.next_wake_check = Some(self.next_wake_check.map_or(first, |at| at.min(first)));
    }

    /// Один таймер на все окна. После готовности страницы проверки прекращаются,
    /// даже если прежний восьмисекундный предел ещё далеко.
    pub(super) fn check_waking_tabs(&mut self) {
        let now = Instant::now();
        if self.next_wake_check.is_none_or(|at| at > now) {
            return;
        }
        self.next_wake_check = None;
        for tab in self.tabs.iter().filter(|t| t.is_waking()) {
            self.next_wake_check = Some(now + STEP);
            let _ = self
                .events
                .send_event(UserEvent::Waking(tab.id, Event::Check));
        }
    }

    /// Страница нарисовалась, её сменили или ждать надоело: показываем webview
    /// вместо заглушки.
    pub(super) fn end_waking(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.waking.take().is_none() {
            return;
        }
        if let Some(webview) = &tab.webview {
            tab_webview::set_behind(webview, false);
        }
        if self.tabs.is_active(id) {
            self.apply_layout();
        }
        self.push_state();
    }

    pub(super) fn on_waking(&mut self, id: TabId, event: Event) {
        let Some(tab) = self.tabs.get(id).filter(|t| t.is_waking()) else {
            return;
        };
        match event {
            Event::Check if tab.waking.is_some_and(|at| at.elapsed() >= LIMIT) => {
                self.end_waking(id);
            }
            Event::Check => {
                let Some(webview) = &tab.webview else {
                    return;
                };
                let events = self.events.clone();
                // Каждые 250 мс: с жестом (`evaluate_script`) просыпающаяся страница
                // всё это время считалась бы «кликнутой» (см. `tabs::script`).
                script::ask(webview, waking::PROBE, move |raw| {
                    let ready = waking::parse(&raw);
                    let _ = events.send_event(UserEvent::Waking(id, Event::Probed(ready)));
                });
            }
            Event::Probed(true) => self.end_waking(id),
            Event::Probed(false) => {}
        }
    }
}
