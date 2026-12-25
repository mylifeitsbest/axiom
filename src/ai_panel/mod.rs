//! Боковая панель Google AI Mode.
//!
//! Панель отделена от вкладок: у неё свои куки, вход в Google, хранилище сайтов,
//! кэш и service worker'ы. Сайты во вкладках не видят, что спрашивали у ИИ, а AI Mode
//! не видит, где вы были и в какие аккаунты вошли во вкладках. Профиль постоянный,
//! не «инкогнито»: вход в Google в панели и история запросов AI Mode остаются
//! после перезапуска.
//!
//! Windows: отдельный профиль ([`PROFILE`]) в том же окружении WebView2 — без
//! второго набора служебных процессов (~100 МБ), который стоило бы отдельное
//! окружение. Linux: своё окружение WebKitGTK в своей папке
//! ([`crate::storage::Paths::ai_webview_data`]).
//!
//! Общее со вкладками — только прокси (кнопка WARP на панели, см. `net`),
//! запрет на локальную сеть и разрешения сайтов, которые спрашивает Axiom.

pub mod composer;
pub mod follow;
pub mod header;
pub mod pages;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use tao::{event_loop::EventLoopProxy, window::Window};
use wry::{Rect, WebContext, WebView, WebViewBuilder};

use crate::{
    downloads,
    events::UserEvent,
    tabs::{
        omnibox,
        webview::{Look, styled},
    },
    ui::hotkeys,
};

/// Имя профиля WebView2 панели (папка `webview/EBWebView/WV2Profile_ai`).
#[cfg_attr(not(windows), allow(dead_code))]
pub const PROFILE: &str = "ai";

pub struct AiPanel {
    pub open: bool,
    pub webview: Option<WebView>,
    /// Когда панель закрыли: спрятанная панель тоже усыпляется.
    pub hidden_since: Option<Instant>,
    /// Кто открыл панель: от этого зависит, следует ли она за вкладками.
    pub mode: follow::Mode,
    /// Запрос, загруженный в панель (`None` — стартовая страница AI Mode).
    query: Option<String>,
    /// Закрытой панели пока нужен webview для загрузки файла.
    pending_reset: bool,
    /// Показывать шапку Google над ответом (настройка `ai_google_header`).
    google_header: bool,
    /// Скрипт, который прячет шапку в новых страницах webview панели.
    header_script: Option<header::Script>,
    /// Linux: папка окружения панели.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    data: PathBuf,
    /// Linux: отдельное окружение, пока существует страница панели.
    #[cfg(target_os = "linux")]
    context: Option<WebContext>,
}

impl AiPanel {
    /// `data` — папка окружения панели (нужна только на Linux), `google_header` —
    /// показывать ли шапку Google над ответом.
    pub fn new(data: PathBuf, google_header: bool) -> Self {
        Self {
            open: false,
            webview: None,
            hidden_since: None,
            mode: follow::Mode::Closed,
            query: None,
            pending_reset: false,
            google_header,
            header_script: None,
            data,
            #[cfg(target_os = "linux")]
            context: None,
        }
    }

    /// Запрос, ответ на который сейчас в панели. Панель без webview (уснула,
    /// открепилась во вкладку) не показывает ничего.
    pub fn shown_query(&self) -> Option<&str> {
        self.webview.as_ref().and(self.query.as_deref())
    }

    /// Открывает панель; `query` — запрос для AI Mode. Запрос, который панель
    /// уже показывает, не загружается заново: ответ и переписка остаются.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        window: &Window,
        // Окружение вкладок: на Windows панель живёт в нём, но в своём профиле.
        #[cfg_attr(target_os = "linux", allow(unused_variables))] context: &mut WebContext,
        events: &EventLoopProxy<UserEvent>,
        query: Option<&str>,
        bounds: Option<Rect>,
        look: Look,
    ) -> Result<()> {
        self.open = true;
        self.hidden_since = None;
        let reset = std::mem::take(&mut self.pending_reset);
        let query = query.map(str::trim).filter(|q| !q.is_empty());
        match &self.webview {
            Some(webview) => {
                // Спрятанная панель была в экономном режиме памяти (см. `hide`).
                crate::tabs::webview::set_background(webview, false);
                if let Some(q) = query.filter(|&q| self.query.as_deref() != Some(q)) {
                    webview.load_url(&omnibox::ai_url(q))?;
                    self.query = Some(q.to_string());
                } else if reset {
                    webview.load_url(omnibox::AI_HOME)?;
                }
            }
            None => {
                let start = query.map_or_else(|| omnibox::AI_HOME.to_string(), omnibox::ai_url);
                #[cfg(target_os = "linux")]
                let context = self.context.get_or_insert_with(|| {
                    let _ = crate::storage::private_dir(&self.data);
                    WebContext::new(Some(self.data.clone()))
                });
                // Адрес — после сборки: сначала должен встать запрет на локальную сеть.
                let builder = WebViewBuilder::new_with_web_context(context)
                    .with_bounds(bounds.unwrap_or_default())
                    .with_visible(bounds.is_some())
                    // Когда был клик — для переходов, которые панель отдаёт во вкладки.
                    .with_initialization_script(crate::tabs::links::TRACKER)
                    // Поле ввода Google спрятано: в панели одна строка — своя (см. `composer`).
                    .with_initialization_script(composer::HIDE)
                    // В панели — только AI Mode, остальное во вкладках (см. `pages`).
                    .with_navigation_handler({
                        let events = events.clone();
                        move |url| pages::on_navigation(&url, &events)
                    })
                    // Ушла на другую страницу — её запросы разрешений больше не к месту.
                    // Загрузилась — панель берёт её цвета (см. `composer::LOOK`).
                    .with_on_page_load_handler({
                        let events = events.clone();
                        move |event, _| {
                            let _ = events.send_event(match event {
                                wry::PageLoadEvent::Started => {
                                    UserEvent::PermissionPageLeft(crate::tabs::permissions::AI)
                                }
                                wry::PageLoadEvent::Finished => UserEvent::AiLookCheck,
                            });
                        }
                    })
                    .with_new_window_req_handler({
                        let events = events.clone();
                        move |url, _| {
                            if crate::tabs::popups::allowed(&url) {
                                let _ = events.send_event(UserEvent::OpenTab {
                                    url,
                                    ai: true,
                                    from: None,
                                });
                            }
                            wry::NewWindowResponse::Deny
                        }
                    });
                let builder = styled(builder, look);
                // Windows: свой профиль — свои куки, хранилище и кэш.
                #[cfg(windows)]
                let builder = {
                    use wry::WebViewBuilderExtWindows;
                    builder
                        .with_browser_extensions_enabled(true)
                        .with_profile_name(PROFILE)
                };
                let builder = downloads::attach(builder, events, false);
                // Linux: расширение веб-процесса не даёт панели обращаться к локальной сети
                // (как и вкладкам). Окружение своё — папку расширений ставим и ему.
                let builder = crate::tabs::identity::with_extension(builder);
                let webview = crate::tabs::webview::build_child(builder, window)
                    .context("не удалось создать панель ИИ")?;
                // Linux: прокси ставится на окружение, а оно у панели своё.
                // Ставится до первого запроса: адрес грузится ниже.
                #[cfg(target_os = "linux")]
                crate::net::apply_to(&webview);
                crate::tabs::local_net::install(&webview);
                hotkeys::install(&webview, events.clone());
                pages::guard(&webview, events.clone());
                crate::tabs::popups::install(&webview);
                crate::tabs::fullscreen::install(
                    &webview,
                    crate::tabs::fullscreen::Owner::Ai,
                    events.clone(),
                );
                downloads::install(&webview, None, events.clone());
                // Голосовой ввод AI Mode просит микрофон — спрашиваем тем же окошком.
                crate::tabs::permissions::install(
                    &webview,
                    crate::tabs::permissions::AI,
                    events.clone(),
                );
                crate::reports::watch(&webview, crate::reports::Source::Ai);
                crate::tabs::error_page::install(&webview);
                // Шапка Google: скрипт — до первого адреса, чтобы она не мелькнула.
                self.header_script = header::install(&webview, self.google_header);
                webview.load_url(&start)?;
                self.webview = Some(webview);
                self.query = query.map(String::from);
            }
        }
        Ok(())
    }

    /// Вопрос из строки панели — в идущий разговор: вписывается в спрятанное поле
    /// Google и отправляется. `reply(true)` — вписан; `false` — поля на странице нет.
    /// Вернула `false` — разговора в панели нет, ответа не будет.
    pub fn ask(&self, text: &str, reply: impl Fn(bool) + Send + 'static) -> bool {
        let Some(webview) = self
            .webview
            .as_ref()
            .filter(|_| self.open && self.query.is_some())
        else {
            return false;
        };
        crate::tabs::script::ask(webview, &composer::ask_js(text), move |raw| {
            reply(raw.trim() == composer::SENT)
        })
    }

    /// Вопрос с картинкой открывает разговор даже без текста. Пустая строка
    /// не совпадает с запросом двойного поиска и не попадает в URL.
    pub fn begin_image(&mut self) {
        self.query.get_or_insert_with(String::new);
        self.mode = follow::Mode::Manual;
    }

    /// Цвета страницы панели (`composer::LOOK`): `reply` получает их, если они есть.
    pub fn read_look(&self, reply: impl Fn(composer::Look) + Send + 'static) {
        if let Some(webview) = &self.webview {
            crate::tabs::script::ask(webview, composer::LOOK, move |raw| {
                if let Some(look) = composer::look(&raw) {
                    reply(look);
                }
            });
        }
    }

    pub fn discard_after_download(&mut self) {
        self.pending_reset = true;
        self.query = None;
    }

    /// При явном закрытии с новой беседой не грузим Google в фоне.
    pub fn discard(&mut self) {
        self.pending_reset = false;
        self.header_script = None;
        self.webview = None;
        self.query = None;
        self.hidden_since = None;
        #[cfg(target_os = "linux")]
        {
            self.context = None;
        }
    }

    /// Кнопка нового разговора в открытой панели.
    pub fn forget(&mut self) {
        self.query = None;
        if let Some(webview) = &self.webview {
            let _ = webview.load_url(omnibox::AI_HOME);
        }
    }

    /// Переключили шапку Google в настройках: открытая страница меняется сразу.
    pub fn set_google_header(&mut self, show: bool) {
        if self.google_header == show {
            return;
        }
        self.google_header = show;
        match &self.webview {
            Some(webview) => header::switch(webview, &mut self.header_script, show),
            // Новый webview получит скрипт при создании.
            None => self.header_script = None,
        }
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.hidden_since = Some(Instant::now());
        if let Some(webview) = &self.webview {
            let _ = webview.set_visible(false);
            // Пока панель не уснула (`sleep_if_idle`), её страница отдаёт память, как
            // фоновая вкладка: AI Mode — одна из самых тяжёлых страниц.
            crate::tabs::webview::set_background(webview, true);
        }
    }

    /// Применяет геометрию от интерфейса. `None` — панель ещё анимируется.
    pub fn place(&self, bounds: Option<Rect>, overlay: bool) {
        let Some(webview) = &self.webview else { return };
        match bounds {
            Some(rect) if self.open && !overlay => {
                crate::tabs::webview::set_bounds(webview, rect);
                let _ = webview.set_visible(true);
            }
            _ => {
                let _ = webview.set_visible(false);
            }
        }
    }

    pub fn current_url(&self) -> Option<String> {
        self.webview.as_ref().and_then(|w| w.url().ok())
    }

    /// Освобождает память, если панель скрыта дольше `limit` (`None` — никогда).
    pub fn sleep_if_idle(&mut self, limit: Option<Duration>) -> bool {
        if self.open || !(self.pending_reset || limit.is_some_and(|limit| self.hidden_for(limit))) {
            return false;
        }
        self.discard();
        true
    }

    fn hidden_for(&self, limit: Duration) -> bool {
        self.hidden_since.is_some_and(|t| t.elapsed() >= limit)
    }
}
