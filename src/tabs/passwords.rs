//! Односторонний захват форм входа и явное автозаполнение главного фрейма.
//!
//! У страницы нет команд менеджера: она может только сообщить логин и пароль из
//! отправленной формы и щелчок по полю входа. Список записей и секреты через этот
//! транспорт не передаются.
//!
//! Откуда приходят сообщения:
//! - Windows: `CoreWebView2.WebMessageReceived` получает только сообщения документа
//!   главного фрейма. `postMessage` из фреймов WebView2 отдаёт `ICoreWebView2Frame2`
//!   этого фрейма — там их слушает лишь блокировщик рекламы (`adblock::windows`), и
//!   сюда они не попадают никогда. Адрес — `Source` документа-отправителя. Скрипт
//!   живёт в мире страницы, так что сайт может прислать что угодно от своего имени:
//!   предложения и окошко выбора записи ограничены уже в `app::passwords` и
//!   `ui/passwords.js`.
//! - Linux: скрипт и обработчик — в изолированном мире главного фрейма
//!   ([`WORLD`]): ни фреймы, ни сама страница до канала не достают. Адрес — документ,
//!   который вкладка подтвердила (`load-changed` Committed); пока новый переход не
//!   подтверждён, сообщения не принимаются: старый документ ещё работает, а `uri()`
//!   уже показывает новый адрес.
//!
//! В обоих случаях скрипт добавляет `location.origin` своего документа, и он обязан
//! совпасть с адресом, который знает Rust.

use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use tao::event_loop::EventLoopProxy;
use wry::WebView;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::TabId;
use crate::{events::UserEvent, storage::passwords::normalize_origin};

// Профиль один на процесс. Оба движка проверяют переключатель до чтения сообщения.
static ENABLED: AtomicBool = AtomicBool::new(false);
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub const PAGE_SCRIPT: &str = include_str!("password.js");
const FILL_SCRIPT: &str = include_str!("password_fill.js");
const MAX_MESSAGE: usize = 16 * 1024;
/// Щелчок по полю: координаты и адрес документа.
const MAX_FIELD_MESSAGE: usize = 2560;
/// Сколько символов логина видно в окошке «Сохранить пароль?».
const MAX_SHOWN_USERNAME: usize = 64;
/// Изолированный мир скрипта форм в WebKitGTK.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const WORLD: &str = "axiom-passwords";

#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Submission {
    pub tab: TabId,
    pub origin: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Submission {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Submission")
            .field("tab", &self.tab)
            .field("origin", &self.origin)
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .finish()
    }
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
struct Message {
    #[serde(rename = "axiomPassword")]
    tag: u8,
    #[serde(default)]
    username: String,
    password: String,
    /// `location.origin` документа, который прислал форму.
    #[serde(default)]
    origin: String,
}

/// Сайт сообщения: адрес со стороны Rust (`source`) и `location.origin`, который
/// прислал сам документ, — один и тот же http(s)-сайт.
fn same_origin(source: &str, claimed: &str) -> Option<String> {
    let origin = normalize_origin(source).ok()?;
    (normalize_origin(claimed).ok()? == origin).then_some(origin)
}

fn parse(source: &str, body: &str, tab: TabId) -> Option<Submission> {
    if source.len() > 2048 || body.len() > MAX_MESSAGE || !body.contains("axiomPassword") {
        return None;
    }
    let message: Message = serde_json::from_str(body).ok()?;
    if message.tag != 1
        || message.password.is_empty()
        || message.password.len() > 4096
        || message.username.len() > 1024
    {
        return None;
    }
    let origin = same_origin(source, &message.origin)?;
    Some(Submission {
        tab,
        origin,
        username: clean_username(&message.username),
        password: message.password.clone(),
    })
}

/// Логин со страницы — без управляющих символов и символов направления текста:
/// U+202E и подобные переворачивают строку и выдают один логин за другой.
pub fn clean_username(text: &str) -> String {
    text.chars().filter(|&c| !hidden_char(c)).collect()
}

fn hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'
                | '\u{200E}'
                | '\u{200F}'
                // Разделители строк, встраивания и переопределения направления (202A–202E).
                | '\u{2028}'..='\u{202E}'
                // Невидимые операторы и изоляты направления (2066–2069).
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

/// Логин для окошка: не длиннее [`MAX_SHOWN_USERNAME`] символов, дальше — многоточие.
pub fn shown_username(username: &str) -> String {
    if username.chars().count() <= MAX_SHOWN_USERNAME {
        return username.to_owned();
    }
    let mut shown: String = username.chars().take(MAX_SHOWN_USERNAME - 1).collect();
    shown.push('…');
    shown
}

/// JavaScript для уже выбранной пользователем записи. Буфер стирается после вызова.
pub fn fill_script(
    origin: &str,
    username: &str,
    password: &str,
) -> Option<zeroize::Zeroizing<String>> {
    let data = zeroize::Zeroizing::new(
        serde_json::to_string(&serde_json::json!({
            "origin": origin, "username": username,
            "password": password,
        }))
        .ok()?,
    );
    Some(zeroize::Zeroizing::new(format!(
        "({FILL_SCRIPT})({})",
        data.as_str()
    )))
}

/// Сообщение документа вкладки. `private` — вкладка инкогнито: формы там не
/// сохраняются вовсе, их пароль дальше обработчика не уходит.
fn page_event(source: &str, body: &str, tab: TabId, private: bool) -> Option<UserEvent> {
    #[derive(Deserialize)]
    struct Field {
        #[serde(rename = "axiomPasswordField")]
        clicked: bool,
        x: f64,
        y: f64,
        #[serde(default)]
        origin: String,
    }
    if body.len() <= MAX_FIELD_MESSAGE
        && body.contains("axiomPasswordField")
        && let Ok(field) = serde_json::from_str::<Field>(body)
        && field.clicked
        && (0.0..=1.0).contains(&field.x)
        && (0.0..=1.0).contains(&field.y)
    {
        return Some(UserEvent::PasswordField {
            tab,
            origin: same_origin(source, &field.origin)?,
            x: field.x,
            y: field.y,
        });
    }
    if private {
        return None;
    }
    parse(source, body, tab).map(UserEvent::PasswordSubmit)
}

#[cfg(windows)]
fn notify(core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2, enabled: bool) {
    let message = if enabled {
        r#"{"axiomCapture":true}"#
    } else {
        r#"{"axiomCapture":false}"#
    };
    // SAFETY: живой webview, строка существует на протяжении вызова.
    let _ = unsafe { core.PostWebMessageAsJson(&windows_core::HSTRING::from(message)) };
}

#[cfg(target_os = "linux")]
#[allow(deprecated)] // WebKitGTK 2.38
fn notify(view: &webkit2gtk::WebView, enabled: bool) {
    use webkit2gtk::WebViewExt;
    let js = if enabled {
        "window.__axiomPasswordSet?.(true)"
    } else {
        "window.__axiomPasswordSet?.(false)"
    };
    view.run_javascript_in_world(js, WORLD, gtk::gio::Cancellable::NONE, |_| {});
}

pub fn sync(webview: &WebView, enabled: bool) {
    #[cfg(windows)]
    {
        use wry::WebViewExtWindows;
        notify(&webview.webview(), enabled);
    }
    #[cfg(target_os = "linux")]
    {
        use wry::WebViewExtUnix;
        notify(&webview.webview(), enabled);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = (webview, enabled);
}

#[cfg(windows)]
pub fn install(webview: &WebView, tab: TabId, private: bool, events: &EventLoopProxy<UserEvent>) {
    use webview2_com::{WebMessageReceivedEventHandler, take_pwstr};
    use windows_core::PWSTR;
    use wry::WebViewExtWindows;

    let events = events.clone();
    // Только документ главного фрейма: сообщения фреймов WebView2 сюда не отдаёт
    // (см. описание модуля), поэтому iframe рекламы не может выдать себя за сайт.
    let handler = WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
        if !ENABLED.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(args) = args else {
            return Ok(());
        };
        let (mut source, mut body) = (PWSTR::null(), PWSTR::null());
        // SAFETY: WebView2 выделяет строки, `take_pwstr` забирает и освобождает их.
        let read = unsafe {
            args.Source(&mut source)
                .and_then(|()| args.TryGetWebMessageAsString(&mut body))
        };
        let (source, mut body) = (take_pwstr(source), take_pwstr(body));
        if read.is_ok() && body == "axiomCaptureReady" {
            if let Some(core) = sender {
                notify(&core, true);
            }
            return Ok(());
        }
        let event = read
            .is_ok()
            .then(|| page_event(&source, &body, tab, private))
            .flatten();
        body.zeroize();
        if let Some(event) = event {
            let _ = events.send_event(event);
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: webview живой, обработчик COM удерживается движком.
    if let Err(error) = unsafe {
        webview
            .webview()
            .add_WebMessageReceived(&handler, &mut token)
    } {
        eprintln!("менеджер паролей: сообщения форм недоступны: {error}");
    }
}

/// Документ вкладки WebKitGTK для сообщений формы (см. описание модуля).
#[cfg(target_os = "linux")]
#[derive(Default)]
struct Committed {
    /// Сайт подтверждённого документа; `None` — не http(s) или ещё ничего нет.
    origin: Option<String>,
    /// Начался переход, который ещё не подтверждён: старый документ работает, а
    /// адрес вкладки уже новый — сообщения не принимаем.
    pending: bool,
}

#[cfg(target_os = "linux")]
pub fn install(webview: &WebView, tab: TabId, private: bool, events: &EventLoopProxy<UserEvent>) {
    use std::{cell::RefCell, rc::Rc};

    use javascriptcore::ValueExt;
    use webkit2gtk::{
        LoadEvent, UserContentInjectedFrames, UserContentManagerExt, UserScript,
        UserScriptInjectionTime, WebViewExt,
    };
    use wry::WebViewExtUnix;

    let view = webview.webview();
    let Some(manager) = view.user_content_manager() else {
        return;
    };
    // Обработчик ставится до первой загрузки вкладки. Если менеджер уже занят,
    // второй канал не создаём: дубликаты сообщений привели бы к двум предложениям.
    if !manager.register_script_message_handler_in_world("axiomPassword", WORLD) {
        return;
    }
    // Тот же мир, что у обработчика: страница и её фреймы скрипта не видят.
    manager.add_script(&UserScript::for_world(
        PAGE_SCRIPT,
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
        WORLD,
        &[],
        &[],
    ));

    let page: Rc<RefCell<Committed>> = Rc::default();
    let state = Rc::clone(&page);
    view.connect_load_changed(move |view, event| {
        let mut state = state.borrow_mut();
        match event {
            LoadEvent::Started => state.pending = true,
            LoadEvent::Committed => {
                state.pending = false;
                state.origin = view
                    .uri()
                    .and_then(|uri| normalize_origin(uri.as_str()).ok());
            }
            // Переход не состоялся (ошибка, загрузка файла): остался прежний документ.
            LoadEvent::Finished => state.pending = false,
            _ => {}
        }
    });
    let events = events.clone();
    use gtk::prelude::ObjectExt;
    let weak_view = view.downgrade();
    manager.connect_script_message_received(Some("axiomPassword"), move |_, result| {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let Some(value) = result.js_value() else {
            return;
        };
        let mut body = value.to_str().to_string();
        if body == "axiomCaptureReady" {
            if let Some(view) = weak_view.upgrade() {
                notify(&view, true);
            }
            return;
        }
        // Начальная проверка переключателя возможна ещё до Committed.
        // Для самих сообщений формы по-прежнему нужен подтверждённый адрес.
        let event = {
            let page = page.borrow();
            page.origin
                .as_deref()
                .filter(|_| !page.pending)
                .and_then(|source| page_event(source, &body, tab, private))
        };
        body.zeroize();
        if let Some(event) = event {
            let _ = events.send_event(event);
        }
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn install(
    _webview: &WebView,
    _tab: TabId,
    _private: bool,
    _events: &EventLoopProxy<UserEvent>,
) {
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORM: &str = r#"{"axiomPassword":1,"username":"alice","password":"secret","origin":"https://example.com"}"#;

    #[test]
    fn accepts_only_bounded_http_submissions() {
        let parsed = parse("https://example.com/login", FORM, 7);
        assert!(parsed.is_some_and(|message| {
            message.tab == 7
                && message.origin == "https://example.com"
                && message.username == "alice"
                && message.password == "secret"
        }));
        assert!(parse("file:///tmp/login", FORM, 7).is_none());
        assert!(parse("https://example.com", "{}", 7).is_none());
        assert!(parse("https://example.com", &FORM.replace("secret", ""), 7).is_none());
    }

    #[test]
    fn document_origin_must_match_the_tab() {
        // Документ другого сайта (фрейм, старый документ во время перехода) не годится.
        assert!(parse("https://sub.example.com/", FORM, 7).is_none());
        assert!(parse("https://evil.test/", FORM, 7).is_none());
        // Без своего адреса — тоже.
        let bare = r#"{"axiomPassword":1,"username":"alice","password":"secret"}"#;
        assert!(parse("https://example.com/", bare, 7).is_none());
        // Порт по умолчанию и путь не мешают.
        assert!(parse("https://example.com:443/a/b?c", FORM, 7).is_some());
        let field =
            r#"{"axiomPasswordField":true,"x":0.5,"y":0.25,"origin":"https://example.com"}"#;
        assert!(matches!(
            page_event("https://example.com/login", field, 3, false),
            Some(UserEvent::PasswordField { tab: 3, ref origin, .. }) if origin == "https://example.com"
        ));
        assert!(page_event("https://other.example/", field, 3, false).is_none());
        let outside = field.replace("0.5", "1.5");
        assert!(page_event("https://example.com/", &outside, 3, false).is_none());
    }

    #[test]
    fn private_tabs_never_offer_to_save() {
        assert!(matches!(
            page_event("https://example.com/", FORM, 1, false),
            Some(UserEvent::PasswordSubmit(_))
        ));
        assert!(page_event("https://example.com/", FORM, 1, true).is_none());
        // Выбор записи для заполнения в инкогнито остаётся.
        let field = r#"{"axiomPasswordField":true,"x":0,"y":1,"origin":"https://example.com"}"#;
        assert!(page_event("https://example.com/", field, 1, true).is_some());
    }

    #[test]
    fn usernames_lose_controls_and_bidi_overrides() {
        assert_eq!(
            clean_username("ali\u{202E}moc.evil\u{202C}ce"),
            "alimoc.evilce"
        );
        assert_eq!(
            clean_username("\u{2066}a\u{2069}\u{200E}b\u{200F}\u{061C}\u{FEFF}c\u{200B}"),
            "abc"
        );
        assert_eq!(clean_username("a\nb\tc\u{0}\u{7F}\u{85}"), "abc");
        // Обычный текст, эмодзи со склейкой и пробелы — как есть.
        assert_eq!(
            clean_username("Иван Петров 👩\u{200D}💻"),
            "Иван Петров 👩\u{200D}💻"
        );
        let body = FORM.replace("alice", "al\\u202eice");
        let parsed = parse("https://example.com/", &body, 7);
        assert!(parsed.is_some_and(|message| message.username == "alice"));
    }

    #[test]
    fn long_usernames_are_shortened_for_display() {
        assert_eq!(shown_username("alice"), "alice");
        let exact = "я".repeat(MAX_SHOWN_USERNAME);
        assert_eq!(shown_username(&exact), exact);
        let shown = shown_username(&"я".repeat(500));
        assert_eq!(shown.chars().count(), MAX_SHOWN_USERNAME);
        assert!(shown.ends_with('…'));
    }

    #[test]
    fn fill_data_is_json_escaped() {
        let script = fill_script("https://example.com", "a\"b\\c", "p'\n${alert(1)}");
        assert!(script.is_some());
        let script = script.unwrap_or_default();
        assert!(script.contains("a\\\"b\\\\c"));
        assert!(script.contains("p'\\n${alert(1)}"));
        assert!(!script.contains("p'\n"));
    }

    #[test]
    fn page_script_leaves_frames_before_listening() {
        let bail = PAGE_SCRIPT.find("window !== window.top");
        let listen = PAGE_SCRIPT.find("addEventListener");
        assert!(bail.is_some() && listen.is_some() && bail < listen);
        assert!(PAGE_SCRIPT.contains("location.origin"));
    }
}
