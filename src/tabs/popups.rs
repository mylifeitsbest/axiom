//! Всплывающие окна сайтов открываются вкладками — но только по действию пользователя.
//!
//! WebView2 сам не блокирует `window.open` без клика: решать должно приложение
//! по флагу `IsUserInitiated`. wry этот флаг в свой колбэк не передаёт, поэтому
//! рядом с его обработчиком `NewWindowRequested` ставим свой. Наш вызывается
//! сразу после обработчика wry, а тот откладывает колбэк приложения до следующего
//! витка цикла сообщений, так что к моменту решения флаг уже записан.
//!
//! WebKitGTK окна без жеста блокирует сам (`javascript-can-open-windows-automatically`
//! выключен по умолчанию), там проверять нечего.
//!
//! Окошко с размером или местом на экране (`window.open(url, name, "width=500,…")`)
//! — вход через Google, Apple, Microsoft и т.п. Оно отдаёт ответ открывшей его
//! странице (`window.opener`) и закрывается само. Обычная новая вкладка этой связи
//! не имеет, и окно входа висело на «Запрос обрабатывается…». На Windows такое окно
//! — тоже вкладка, но webview для неё создаём под этот запрос (`open_linked`,
//! WebView2 `SetNewWindow`): связь остаётся, а `window.close()` закрывает вкладку.
//!
//! Так же на Windows открываются и обычные новые вкладки от сайтов (`target=_blank`,
//! `window.open(url)`): исходный запрос отправляет сам WebView2, как Chrome. Вкладка,
//! открытая нами по одному адресу, теряла тело формы: `<form target=_blank
//! method=post>` уходил простым GET, и сайт не знал, что делать (obsproject.com
//! показывал «Спасибо за загрузку», а файл не качался). Ещё так сохраняются Referer
//! и `window.opener`. По адресу открываем, только если в нём метки слежки
//! (`tracking`): запрос из движка ушёл бы с ними.

use wry::WebView;

/// Можно ли открыть вкладку по запросу сайта.
///
/// Только http(s) и blob: `data:` в новой вкладке — готовая фишинговая страница
/// под чужим адресом, а `file:` открывал бы сайту локальные файлы.
pub fn allowed(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "blob") && user_initiated(url)
}

/// Запрос сайта на новое окно, как его увидел наш обработчик.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
struct Asked {
    url: String,
    /// По клику ли (`IsUserInitiated`).
    user: bool,
    /// Адрес фрейма, который просит окно, если движок его сообщил.
    frame: Option<String>,
}

#[cfg(windows)]
thread_local! {
    /// Запросы в порядке поступления.
    static GESTURES: std::cell::RefCell<std::collections::VecDeque<Asked>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

#[cfg(windows)]
const MAX_PENDING: usize = 32;

/// Наш обработчик `NewWindowRequested` встал.
#[cfg(windows)]
static HOOKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Запрос с этим адресом из очереди. Более старые записи — запросы, до которых
/// колбэк wry уже не дойдёт: их выбрасываем.
#[cfg_attr(not(windows), allow(dead_code))]
fn take(queue: &mut std::collections::VecDeque<Asked>, url: &str) -> Option<Asked> {
    let i = queue.iter().position(|a| a.url == url)?;
    queue.drain(..=i).next_back()
}

/// По клику ли. Записи нет: если наш обработчик встал, запрос он пропустил
/// (очередь переполнена окнами без клика) — не открываем. Не встал вовсе —
/// судить не по чему, и обычные ссылки с `target=_blank` не ломаем.
#[cfg_attr(not(windows), allow(dead_code))]
fn by_click(found: Option<&Asked>, hooked: bool) -> bool {
    found.map_or(!hooked, |a| a.user)
}

/// Просил ли сайт окно по клику и из какого фрейма (ссылки на приложения
/// с `target=_blank` тоже идут сюда).
#[cfg(windows)]
pub fn request(url: &str) -> (bool, Option<String>) {
    let found = GESTURES.with(|q| take(&mut q.borrow_mut(), url));
    let hooked = HOOKED.load(std::sync::atomic::Ordering::Relaxed);
    (
        by_click(found.as_ref(), hooked),
        found.and_then(|a| a.frame),
    )
}

#[cfg(not(windows))]
pub fn request(_url: &str) -> (bool, Option<String>) {
    (true, None)
}

/// Просил ли сайт окно по клику.
pub fn user_initiated(url: &str) -> bool {
    request(url).0
}

/// Запоминает, по клику ли сайт просит новое окно. Вызывать после сборки webview.
#[cfg(windows)]
pub fn install(webview: &WebView) {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::ICoreWebView2NewWindowRequestedEventArgs3,
        NewWindowRequestedEventHandler, take_pwstr,
    };
    use windows_core::{BOOL, Interface, PWSTR};
    use wry::WebViewExtWindows;

    let handler = NewWindowRequestedEventHandler::create(Box::new(|_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut raw = PWSTR::null();
        let mut user = BOOL::default();
        // SAFETY: args — живой COM-объект события, указатели на локальные переменные.
        unsafe {
            args.Uri(&mut raw)?;
            args.IsUserInitiated(&mut user)?;
        }
        let url = take_pwstr(raw);
        // Фрейм, который просит окно (WebView2 1.0.2088+).
        let frame = args
            .cast::<ICoreWebView2NewWindowRequestedEventArgs3>()
            .ok()
            // SAFETY: живой COM-объект события, поток интерфейса.
            .and_then(|args| unsafe { args.OriginalSourceFrameInfo() }.ok())
            .and_then(|info| {
                let mut raw = PWSTR::null();
                // SAFETY: живой объект фрейма, указатель на локальную переменную.
                unsafe { info.Source(&mut raw) }.ok()?;
                Some(take_pwstr(raw))
            })
            .filter(|source| !source.is_empty());
        GESTURES.with(|q| {
            let mut q = q.borrow_mut();
            if q.len() >= MAX_PENDING {
                q.pop_front();
            }
            q.push_back(Asked {
                url,
                user: user.as_bool(),
                frame,
            });
        });
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: ядро webview живёт столько же, сколько сам webview.
    let result = unsafe {
        webview
            .webview()
            .add_NewWindowRequested(&handler, &mut token)
    };
    match result {
        Ok(()) => HOOKED.store(true, std::sync::atomic::Ordering::Relaxed),
        Err(err) => eprintln!("проверка всплывающих окон недоступна: {err}"),
    }
}

#[cfg(not(windows))]
pub fn install(_webview: &WebView) {}

/// Сайт просит окошко, а не вкладку: с размером или местом на экране.
#[cfg_attr(not(windows), allow(dead_code))]
fn wants_opener(features: &wry::NewWindowFeatures) -> bool {
    features.size.is_some() || features.position.is_some()
}

/// Окно откроет сам WebView2 (`open_linked`), с исходным запросом. Иначе — мы,
/// по чистому адресу: в нём метки слежки, а убрать их из запроса движка нельзя.
/// Окошку входа нужна связь с открывшей страницей, его открывает движок всегда.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn engine_opens(url: &str, features: &wry::NewWindowFeatures) -> bool {
    wants_opener(features) || !(super::tracking::enabled() && super::tracking::clean(url).is_some())
}

#[cfg(windows)]
pub use linked::{open_linked, set_look, set_parent, take_linked};

/// Вкладки под окна сайтов (Windows).
#[cfg(windows)]
mod linked {
    use std::{
        cell::{Cell, RefCell},
        num::NonZeroIsize,
        sync::atomic::{AtomicU64, Ordering},
    };

    use tao::event_loop::EventLoopProxy;
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::ICoreWebView2, WindowCloseRequestedEventHandler,
    };
    use wry::{
        NewWindowFeatures, WebView, WebViewExtWindows,
        raw_window_handle::{
            HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
        },
    };

    use crate::{
        events::UserEvent,
        tabs::{
            TabId,
            webview::{Look, TabSpec},
        },
    };

    thread_local! {
        /// Окно браузера: вкладки — его дочерние окна.
        static PARENT: Cell<isize> = const { Cell::new(0) };
        /// Тема могла измениться после создания вкладки, открывающей окно.
        static LOOK: Cell<Option<Look>> = const { Cell::new(None) };
        /// Созданные webview, которые приложение ещё не забрало во вкладки
        /// (и из окна ли инкогнито их открыли).
        static READY: RefCell<Vec<(TabId, WebView, bool)>> = const { RefCell::new(Vec::new()) };
    }

    /// Id таких вкладок — далеко от обычных (`TabStore::add` считает с 1).
    static NEXT: AtomicU64 = AtomicU64::new(1 << 40);

    struct Parent(NonZeroIsize);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
            // SAFETY: окно браузера живёт, пока идёт цикл событий, а в нём и колбэк wry.
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    /// Окно браузера. Звать один раз, когда оно создано.
    pub fn set_parent(window: &tao::window::Window) {
        use tao::platform::windows::WindowExtWindows;
        PARENT.with(|p| p.set(window.hwnd()));
    }

    pub fn set_look(look: Look) {
        LOOK.set(Some(look));
    }

    /// Вкладка под окно сайта: webview для `NewWindowResponse::Create`. Вкладку
    /// приложение заберёт по событию `PopupTab`. `None` — не вышло: тогда окно
    /// откроется обычной вкладкой по адресу, как раньше. Окно страницы инкогнито
    /// (`private`) — тоже инкогнито: в своём окружении, а не в обычном.
    pub fn open_linked(
        url: &str,
        from: TabId,
        ai: bool,
        private: bool,
        features: NewWindowFeatures,
        events: &EventLoopProxy<UserEvent>,
    ) -> Option<ICoreWebView2> {
        // Окошко входа — всегда впереди. Обычной вкладке ответит страница:
        // средний клик и Ctrl+клик открывают её в фоне.
        let background = super::wants_opener(&features).then_some(false);
        let opener = features.opener;
        let parent = NonZeroIsize::new(PARENT.with(Cell::get))?;
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let spec = TabSpec {
            id,
            url,
            bounds: wry::Rect::default(),
            visible: false,
            focus: false,
            look: LOOK.get()?,
            ai,
            muted: false,
            zoom: 1.0,
            private,
        };
        let webview = match crate::tabs::webview::build_popup(
            &Parent(parent),
            opener.environment,
            events,
            spec,
        ) {
            Ok(webview) => webview,
            Err(err) => {
                eprintln!("окно сайта откроется обычной вкладкой: {err:#}");
                return None;
            }
        };
        watch_close(&webview, id, events.clone());
        let core = webview.webview();
        READY.with(|r| r.borrow_mut().push((id, webview, private)));
        let _ = events.send_event(UserEvent::PopupTab {
            id,
            url: url.to_string(),
            from,
            ai,
            background,
        });
        Some(core)
    }

    /// Webview для вкладки `id`, созданный [`open_linked`], и из окна ли инкогнито он.
    pub fn take_linked(id: TabId) -> Option<(WebView, bool)> {
        READY.with(|r| {
            let mut ready = r.borrow_mut();
            let i = ready.iter().position(|(t, _, _)| *t == id)?;
            let (_, webview, private) = ready.remove(i);
            Some((webview, private))
        })
    }

    /// Окно сайта закрылось само (`window.close()`) — закрыть и вкладку.
    fn watch_close(webview: &WebView, id: TabId, events: EventLoopProxy<UserEvent>) {
        let handler = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
            let _ = events.send_event(UserEvent::PopupClosed(id));
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: ядро webview живёт столько же, сколько сам webview.
        let result = unsafe {
            webview
                .webview()
                .add_WindowCloseRequested(&handler, &mut token)
        };
        if let Err(err) = result {
            eprintln!("окно сайта не закроется само: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_schemes() {
        assert!(allowed("https://example.com/"));
        assert!(allowed("HTTP://example.com/"));
        assert!(allowed("blob:https://example.com/1"));
        assert!(!allowed("data:text/html,<b>x</b>"));
        assert!(!allowed("file:///C:/Users/"));
        assert!(!allowed("about:blank"));
        assert!(!allowed("javascript:alert(1)"));
    }

    fn asked(url: &str, user: bool) -> Asked {
        Asked {
            url: url.into(),
            user,
            frame: (url == "https://b/").then(|| "https://site.example/page".into()),
        }
    }

    #[test]
    fn gesture_queue() {
        let mut q: std::collections::VecDeque<Asked> = [
            asked("https://a/", false),
            asked("https://b/", true),
            asked("https://c/", false),
        ]
        .into();
        // Совпадение по адресу, старые записи выбрасываются.
        let b = take(&mut q, "https://b/");
        assert_eq!(b, Some(asked("https://b/", true)));
        assert_eq!(
            b.and_then(|a| a.frame).as_deref(),
            Some("https://site.example/page")
        );
        assert_eq!(q.len(), 1);
        let c = take(&mut q, "https://c/");
        assert!(!by_click(c.as_ref(), true));
        assert!(take(&mut q, "https://d/").is_none());
        assert!(q.is_empty());
    }

    #[test]
    fn missing_record_fails_closed() {
        let clicked = asked("https://a/", true);
        assert!(by_click(Some(&clicked), true));
        assert!(by_click(Some(&clicked), false));
        // Обработчик встал, а записи нет — без клика.
        assert!(!by_click(None, true));
        // Обработчик не встал — судить не по чему, обычные ссылки не ломаем.
        assert!(by_click(None, false));
    }
}
