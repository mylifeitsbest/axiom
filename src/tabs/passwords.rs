//! Односторонний захват форм входа и явное автозаполнение главного фрейма.
//!
//! У страницы нет команд менеджера: она может только сообщить логин и пароль из
//! отправленной формы. Список записей и секреты через этот транспорт не передаются.

use serde::Deserialize;
use tao::event_loop::EventLoopProxy;
use wry::WebView;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::TabId;
use crate::{events::UserEvent, storage::passwords::normalize_origin};

pub const PAGE_SCRIPT: &str = include_str!("password.js");
const FILL_SCRIPT: &str = include_str!("password_fill.js");
const MAX_MESSAGE: usize = 16 * 1024;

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
}

fn parse(source: &str, body: &str, tab: TabId) -> Option<Submission> {
    if source.len() > 2048 || body.len() > MAX_MESSAGE || !body.contains("axiomPassword") {
        return None;
    }
    let origin = normalize_origin(source).ok()?;
    let message: Message = serde_json::from_str(body).ok()?;
    if message.tag != 1
        || message.password.is_empty()
        || message.password.len() > 4096
        || message.username.len() > 1024
    {
        return None;
    }
    Some(Submission {
        tab,
        origin,
        username: message.username.clone(),
        password: message.password.clone(),
    })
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

fn page_event(source: &str, body: &str, tab: TabId) -> Option<UserEvent> {
    #[derive(Deserialize)]
    struct Field {
        #[serde(rename = "axiomPasswordField")]
        clicked: bool,
        x: f64,
        y: f64,
    }
    if body.len() < 160
        && body.contains("axiomPasswordField")
        && let Ok(field) = serde_json::from_str::<Field>(body)
        && field.clicked
        && (0.0..=1.0).contains(&field.x)
        && (0.0..=1.0).contains(&field.y)
    {
        return Some(UserEvent::PasswordField {
            tab,
            origin: normalize_origin(source).ok()?,
            x: field.x,
            y: field.y,
        });
    }
    parse(source, body, tab).map(UserEvent::PasswordSubmit)
}

#[cfg(windows)]
pub fn install(webview: &WebView, tab: TabId, events: &EventLoopProxy<UserEvent>) {
    use webview2_com::{WebMessageReceivedEventHandler, take_pwstr};
    use windows_core::PWSTR;
    use wry::WebViewExtWindows;

    let events = events.clone();
    let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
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
        let event = read
            .is_ok()
            .then(|| page_event(&source, &body, tab))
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

#[cfg(target_os = "linux")]
pub fn install(webview: &WebView, tab: TabId, events: &EventLoopProxy<UserEvent>) {
    use gtk::prelude::ObjectExt;
    use javascriptcore::ValueExt;
    use webkit2gtk::{UserContentManagerExt, WebViewExt};
    use wry::WebViewExtUnix;

    let view = webview.webview();
    let Some(manager) = view.user_content_manager() else {
        return;
    };
    // Обработчик ставится до первой загрузки вкладки. Если менеджер уже занят,
    // второй канал не создаём: дубликаты сообщений привели бы к двум предложениям.
    if !manager.register_script_message_handler("axiomPassword") {
        return;
    }
    let weak = view.downgrade();
    let events = events.clone();
    manager.connect_script_message_received(Some("axiomPassword"), move |_, result| {
        let Some(view) = weak.upgrade() else {
            return;
        };
        let source = view.uri().map_or_else(String::new, |url| url.to_string());
        let Some(value) = result.js_value() else {
            return;
        };
        let mut body = value.to_str().to_string();
        let event = page_event(&source, &body, tab);
        body.zeroize();
        if let Some(event) = event {
            let _ = events.send_event(event);
        }
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn install(_webview: &WebView, _tab: TabId, _events: &EventLoopProxy<UserEvent>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_bounded_http_submissions() {
        let body = r#"{"axiomPassword":1,"username":"alice","password":"secret"}"#;
        let parsed = parse("https://example.com/login", body, 7);
        assert!(parsed.is_some_and(|message| {
            message.tab == 7
                && message.origin == "https://example.com"
                && message.username == "alice"
                && message.password == "secret"
        }));
        assert!(parse("https://sub.example.com", body, 7).is_some());
        assert!(parse("file:///tmp/login", body, 7).is_none());
        assert!(parse("https://example.com", "{}", 7).is_none());
        assert!(parse("https://example.com", &body.replace("secret", ""), 7).is_none());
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
}
