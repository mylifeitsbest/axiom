//! `chrome.history` для страниц расширений — история самого Axiom.
//!
//! `chrome.history` у WebView2 свой — по истории движка: в ней нет перенесённого из
//! других браузеров, а удалённое через него остаётся в истории Axiom
//! (`storage::history`: подсказки адресной строки, плитки и `axiom://history`).
//! Страницам расширения, объявившего разрешение `history`, скрипт `history_shim.js`
//! подменяет `chrome.history`: вызовы приходят сюда через `chrome.webview.postMessage`,
//! ответы и события (`onVisited`, `onVisitRemoved`) уходят обратно через
//! `PostWebMessageAsJson`. Вызов принимаем только от главного документа самого
//! расширения (его адрес `chrome-extension://<id>/…` сообщает WebView2, страница его
//! не подделает), когда расширение включено и объявило `history`. Отвечаем, только если
//! в webview всё ещё страница этого расширения: вкладка могла уйти на сайт.
//!
//! Фоновая часть расширения (service worker) этого моста не получает: у неё нет
//! webview, через который можно ответить, и там остаётся `chrome.history` движка.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Value, json};
use tao::event_loop::EventLoopProxy;
use url::Url;
use webview2_com::{WebMessageReceivedEventHandler, take_pwstr};
use windows_core::{HSTRING, PWSTR};
use wry::{WebView, WebViewExtWindows};

use super::{Entry, Event};
use crate::{
    app::{App, history_page::is_web},
    events::UserEvent,
    storage::{history::Entry as Visit, now_secs},
    tabs::TabId,
};

/// Подменяет `chrome.history` на страницах расширений: во вкладке и в окне расширения.
pub(crate) const SHIM: &str = include_str!("history_shim.js");

/// Метка сообщений моста: остальные сообщения страницы не наши.
const TAG: &str = "axiomHistory";
/// Вызов `chrome.history` короче: адрес и пара чисел.
const MAX_MESSAGE: usize = 64 * 1024;
/// Сколько вызовов ждёт списка расширений (первые секунды после запуска).
const MAX_WAITING: usize = 256;
/// `search` без `startTime` — за последние сутки, как в Chrome.
const DAY: u64 = 24 * 60 * 60;
/// `search` без `maxResults` — сто записей, как в Chrome.
const DEFAULT_RESULTS: usize = 100;

/// Куда отвечать: вкладка или окно расширения (по его номеру).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Tab(TabId),
    Popup(u64),
}

#[derive(Debug)]
pub(crate) struct Call {
    target: Target,
    extension: String,
    id: u64,
    method: Method,
}

#[derive(Debug, PartialEq)]
enum Method {
    Search(Query),
    GetVisits(Details),
    AddUrl(Details),
    DeleteUrl(Details),
    DeleteRange(Range),
    DeleteAll,
    /// Неизвестный метод или аргументы не те.
    Invalid,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Query {
    text: String,
    start_time: Option<f64>,
    end_time: Option<f64>,
    max_results: Option<f64>,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Details {
    url: String,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Range {
    start_time: f64,
    end_time: f64,
}

#[derive(Deserialize)]
struct Message {
    #[serde(rename = "axiomHistory")]
    tag: u8,
    id: u64,
    method: String,
    #[serde(default)]
    args: Value,
}

/// Кто заменил страницу истории и кому можно `chrome.history`.
#[derive(Debug, Default)]
pub(crate) struct State {
    /// Список расширений уже прочитан: до этого вызовы ждут в `waiting`.
    listed: bool,
    /// Страница истории расширения, которое её заменило, и его имя.
    page: Option<(String, String)>,
    /// Включённые расширения с разрешением `history`.
    api: HashSet<String>,
    waiting: Vec<Call>,
}

impl State {
    /// Свежий список расширений. Как в Chrome, из нескольких страниц истории —
    /// расширения, установленного последним; его и отмечаем для интерфейса.
    pub(super) fn update(&mut self, items: &mut [Entry]) {
        let winner = items
            .iter_mut()
            .filter(|item| item.enabled && item.history_page.is_some())
            .max_by_key(|item| item.installed);
        self.page = winner.and_then(|item| {
            item.replaces_history = true;
            Some((item.history_page.clone()?, item.name.clone()))
        });
        self.api = items
            .iter()
            .filter(|item| item.enabled && item.history_api)
            .map(|item| item.id.clone())
            .collect();
    }
}

/// Расширение, которому принадлежит адрес `chrome-extension://<id>/…`.
fn extension_of(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let id = url.host_str()?;
    (url.scheme() == "chrome-extension"
        && id.len() == 32
        && id.bytes().all(|c| (b'a'..=b'p').contains(&c)))
    .then(|| id.to_owned())
}

/// Сообщение страницы `source` — вызов `chrome.history`? Чужие сообщения — `None`.
pub(super) fn parse(source: &str, body: &str, target: Target) -> Option<Call> {
    if body.len() > MAX_MESSAGE || !body.contains(TAG) {
        return None;
    }
    let extension = extension_of(source)?;
    let message: Message = serde_json::from_str(body).ok()?;
    if message.tag != 1 {
        return None;
    }
    let args = message.args;
    let method = match message.method.as_str() {
        "search" => serde_json::from_value(args).map(Method::Search),
        "getVisits" => serde_json::from_value(args).map(Method::GetVisits),
        "addUrl" => serde_json::from_value(args).map(Method::AddUrl),
        "deleteUrl" => serde_json::from_value(args).map(Method::DeleteUrl),
        "deleteRange" => serde_json::from_value(args).map(Method::DeleteRange),
        "deleteAll" => Ok(Method::DeleteAll),
        _ => Ok(Method::Invalid),
    }
    .unwrap_or(Method::Invalid);
    Some(Call {
        target,
        extension,
        id: message.id,
        method,
    })
}

/// Вкладка, открытая со страницей расширения (`url`): её вызовы `chrome.history`.
/// Скрипт `SHIM` ей ставит `tabs::webview`.
pub(crate) fn listen(webview: &WebView, tab: TabId, url: &str, events: &EventLoopProxy<UserEvent>) {
    if extension_of(url).is_none() {
        return;
    }
    let events = events.clone();
    let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let (mut source, mut body) = (PWSTR::null(), PWSTR::null());
        // SAFETY: WebView2 пишет в указатели свои строки, `take_pwstr` их освобождает.
        // Сообщение не строкой (объект) — не наше: строку не получить.
        let read = unsafe {
            args.Source(&mut source)
                .and_then(|()| args.TryGetWebMessageAsString(&mut body))
        };
        let (source, body) = (take_pwstr(source), take_pwstr(body));
        if read.is_ok()
            && let Some(call) = parse(&source, &body, Target::Tab(tab))
        {
            let _ = events.send_event(UserEvent::Extensions(Event::History(call)));
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: webview живой, вызов в потоке интерфейса; обработчик COM держит сам.
    if let Err(error) = unsafe {
        webview
            .webview()
            .add_WebMessageReceived(&handler, &mut token)
    } {
        eprintln!("история для расширения недоступна: {error}");
    }
}

/// Ответ или событие — в webview, только пока в нём страница расширения `extension`.
fn post(webview: &WebView, extension: &str, json: &str) {
    if !webview
        .url()
        .is_ok_and(|url| extension_of(&url).as_deref() == Some(extension))
    {
        return;
    }
    // SAFETY: webview живой, вызов в потоке интерфейса.
    let _ = unsafe { webview.webview().PostWebMessageAsJson(&HSTRING::from(json)) };
}

/// Миллисекунды `chrome.history` — в секунды истории. Секунды записей целые, поэтому
/// «не раньше `ms`» и «раньше `ms`» для них — сравнение с `ms`, округлённым вверх.
fn secs(ms: f64) -> u64 {
    if ms.is_finite() && ms > 0.0 {
        (ms / 1000.0).ceil().min(u64::MAX as f64) as u64
    } else {
        0
    }
}

/// Постоянный номер записи (`HistoryItem.id`): по адресу, целое без потерь в JS.
fn item_id(url: &str) -> String {
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    (hash & ((1 << 53) - 1)).to_string()
}

fn history_item(entry: &Visit) -> Value {
    json!({
        "id": item_id(&entry.url),
        "url": entry.url,
        "title": entry.title,
        "lastVisitTime": entry.last as f64 * 1000.0,
        "visitCount": entry.visits,
        "typedCount": 0,
    })
}

/// Посещения адреса. Время у записи одно — последнее посещение.
fn visit_item(entry: &Visit) -> Value {
    let id = item_id(&entry.url);
    json!({
        "id": id,
        "visitId": id,
        "visitTime": entry.last as f64 * 1000.0,
        "referringVisitId": "0",
        "transition": "link",
        "isLocal": true,
    })
}

impl App {
    /// Страница расширения, заменившего историю: вкладка с ней уже есть — переходим на
    /// неё (из другого окна она переезжает сюда, как история Axiom), нет — открываем
    /// рядом с активной. `false` — историю никто не заменял.
    pub(in crate::app) fn open_extension_history(&mut self) -> bool {
        let Some((url, name)) = self.extension_history.page.clone() else {
            return false;
        };
        let bare = |url: &str| url.split('#').next().unwrap_or_default().to_owned();
        let page = bare(&url);
        let existing = self
            .tabs
            .iter()
            .find(|tab| bare(&tab.url) == page)
            .map(|tab| tab.id);
        if let Some(id) = existing {
            self.bring_tab(id);
            return true;
        }
        let from = self.active();
        let id = self.tabs.add(self.cur, url, name, false, None);
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.opener = from;
        }
        self.activate(id);
        true
    }

    pub(super) fn on_history_call(&mut self, call: Call) {
        if !self.extension_history.listed {
            if self.extension_history.waiting.len() < MAX_WAITING {
                self.extension_history.waiting.push(call);
            }
            return;
        }
        let reply = if self.extension_history.api.contains(&call.extension) {
            self.run_history_call(call.method)
        } else {
            Err("Расширению не разрешён доступ к истории")
        };
        let message = match reply {
            Ok(result) => json!({ TAG: 1, "id": call.id, "result": result }),
            Err(error) => json!({ TAG: 1, "id": call.id, "error": error }),
        };
        let webview = match call.target {
            Target::Tab(id) => self.tabs.get(id).and_then(|tab| tab.webview.as_ref()),
            Target::Popup(token) => self
                .extension_popup
                .as_ref()
                .filter(|popup| popup.request.token == token)
                .map(|popup| popup.webview()),
        };
        if let Some(webview) = webview {
            post(webview, &call.extension, &message.to_string());
        }
    }

    /// Список расширений прочитан: вызовы, пришедшие раньше него, — по порядку.
    pub(super) fn history_calls_ready(&mut self) {
        self.extension_history.listed = true;
        for call in std::mem::take(&mut self.extension_history.waiting) {
            self.on_history_call(call);
        }
    }

    fn run_history_call(&mut self, method: Method) -> Result<Value, &'static str> {
        match method {
            Method::Search(query) => {
                let start = query
                    .start_time
                    .map_or_else(|| now_secs().saturating_sub(DAY), secs);
                let end = query.end_time.map_or(u64::MAX, secs);
                // 0 — без ограничения, как в Chrome.
                let limit = query
                    .max_results
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .map_or(DEFAULT_RESULTS, |n| n.min(1e7) as usize);
                let found = self.history.visited(&query.text, start, end, limit);
                Ok(found.into_iter().map(history_item).collect())
            }
            Method::GetVisits(details) => Ok(self
                .history
                .get(&details.url)
                .map(visit_item)
                .into_iter()
                .collect()),
            Method::AddUrl(details) => {
                Url::parse(&details.url).map_err(|_| "Invalid URL.")?;
                // Как в Chrome, адреса, которых в истории не бывает, молча пропускаем.
                if is_web(&details.url) {
                    let title = details.title.as_deref().unwrap_or_default();
                    self.history.record(&details.url, title);
                    if let Some(entry) = self.history.get(&details.url) {
                        self.broadcast_history("visited", history_item(entry));
                    }
                }
                Ok(Value::Null)
            }
            Method::DeleteUrl(details) => {
                Url::parse(&details.url).map_err(|_| "Invalid URL.")?;
                self.history_delete(&details.url);
                Ok(Value::Null)
            }
            Method::DeleteRange(range) => {
                let removed =
                    self.history_remove_range(secs(range.start_time), Some(secs(range.end_time)));
                self.extension_history_removed(false, &removed);
                Ok(Value::Null)
            }
            Method::DeleteAll => {
                self.history_clear(0);
                Ok(Value::Null)
            }
            Method::Invalid => Err("Неизвестный вызов chrome.history"),
        }
    }

    /// Вкладка показала страницу, и она записана в историю: `chrome.history.onVisited`.
    pub(in crate::app) fn extension_history_visited(&self, tab: TabId) {
        if self.extension_history.api.is_empty() {
            return;
        }
        let entry = self
            .tabs
            .get(tab)
            .and_then(|tab| self.history.get(&tab.url));
        if let Some(entry) = entry {
            self.broadcast_history("visited", history_item(entry));
        }
    }

    /// Из истории удалены адреса `urls` (`all` — вся история): `onVisitRemoved`.
    pub(in crate::app) fn extension_history_removed(&self, all: bool, urls: &[String]) {
        if all || !urls.is_empty() {
            let urls = if all { &[] } else { urls };
            self.broadcast_history("removed", json!({ "allHistory": all, "urls": urls }));
        }
    }

    /// Событие — всем открытым страницам расширений с доступом к истории.
    fn broadcast_history(&self, event: &str, data: Value) {
        let api = &self.extension_history.api;
        if api.is_empty() {
            return;
        }
        let message = json!({ TAG: 1, "event": event, "data": data }).to_string();
        let popup = self.extension_popup.as_ref().map(|popup| popup.webview());
        let webviews = self
            .tabs
            .iter()
            .filter_map(|tab| tab.webview.as_ref())
            .chain(popup);
        for webview in webviews {
            let owner = webview.url().ok().and_then(|url| extension_of(&url));
            if let Some(extension) = owner.filter(|id| api.contains(id)) {
                post(webview, &extension, &message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "egehpkpgpgooebopjihjmnpejnjafefi";

    fn page() -> String {
        format!("chrome-extension://{ID}/history/index.html#/search")
    }

    #[test]
    fn accepts_calls_only_from_extension_pages() {
        let body = r#"{"axiomHistory":1,"id":7,"method":"search","args":{"text":"wry","startTime":0,"maxResults":0}}"#;
        let Some(call) = parse(&page(), body, Target::Tab(3)) else {
            panic!("вызов со страницы расширения не принят");
        };
        assert_eq!(call.extension, ID);
        assert_eq!(call.id, 7);
        assert_eq!(call.target, Target::Tab(3));
        assert_eq!(
            call.method,
            Method::Search(Query {
                text: "wry".into(),
                start_time: Some(0.0),
                end_time: None,
                max_results: Some(0.0),
            })
        );
        // Сайты, другие схемы и чужие сообщения — мимо.
        for source in [
            "https://example.com/",
            "chrome://history/",
            "chrome-extension://short/index.html",
            "chrome-extension://EGEHPKPGPGOOEBOPJIHJMNPEJNJAFEFZ/x",
        ] {
            assert!(parse(source, body, Target::Tab(3)).is_none(), "{source}");
        }
        assert!(parse(&page(), "[540,320]", Target::Tab(3)).is_none());
        assert!(
            parse(
                &page(),
                r#"{"axiomHistory":2,"id":1,"method":"deleteAll"}"#,
                Target::Tab(3)
            )
            .is_none()
        );
        let huge = format!(
            r#"{{"axiomHistory":1,"id":1,"method":"deleteUrl","args":{{"url":"https://a/{}"}}}}"#,
            "a".repeat(MAX_MESSAGE)
        );
        assert!(parse(&page(), &huge, Target::Tab(3)).is_none());
    }

    #[test]
    fn reads_every_method_and_rejects_bad_arguments() {
        let method = |body: &str| parse(&page(), body, Target::Popup(1)).map(|call| call.method);
        assert_eq!(
            method(r#"{"axiomHistory":1,"id":1,"method":"deleteAll"}"#),
            Some(Method::DeleteAll)
        );
        assert_eq!(
            method(
                r#"{"axiomHistory":1,"id":1,"method":"deleteRange","args":{"startTime":1000,"endTime":2000.5}}"#
            ),
            Some(Method::DeleteRange(Range {
                start_time: 1000.0,
                end_time: 2000.5
            }))
        );
        assert_eq!(
            method(
                r#"{"axiomHistory":1,"id":1,"method":"addUrl","args":{"url":"https://a.example/","title":"A"}}"#
            ),
            Some(Method::AddUrl(Details {
                url: "https://a.example/".into(),
                title: Some("A".into())
            }))
        );
        for body in [
            r#"{"axiomHistory":1,"id":1,"method":"deleteUrl"}"#,
            r#"{"axiomHistory":1,"id":1,"method":"search","args":{"text":5}}"#,
            r#"{"axiomHistory":1,"id":1,"method":"deleteRange","args":{"startTime":1}}"#,
            r#"{"axiomHistory":1,"id":1,"method":"eval","args":{}}"#,
        ] {
            assert_eq!(method(body), Some(Method::Invalid), "{body}");
        }
    }

    #[test]
    fn times_and_ids_match_chrome() {
        // Секунды записи целые: «не раньше 1500 мс» — с 2-й секунды, «раньше 2000 мс» — до 2-й.
        assert_eq!(secs(1500.0), 2);
        assert_eq!(secs(2000.0), 2);
        assert_eq!(secs(0.0), 0);
        assert_eq!(secs(-5.0), 0);
        assert_eq!(secs(f64::NAN), 0);
        assert_eq!(secs(f64::INFINITY), 0);
        let id = item_id("https://a.example/");
        assert_eq!(id, item_id("https://a.example/"));
        assert_ne!(id, item_id("https://b.example/"));
        assert!(id.parse::<u64>().is_ok_and(|n| n < 1 << 53));
        let entry = Visit {
            url: "https://a.example/".into(),
            title: "A".into(),
            visits: 3,
            last: 1_700_000_000,
        };
        let item = history_item(&entry);
        assert_eq!(item["lastVisitTime"], 1_700_000_000_000.0);
        assert_eq!(item["visitCount"], 3);
        assert_eq!(visit_item(&entry)["visitTime"], 1_700_000_000_000.0);
    }

    #[test]
    fn newest_install_replaces_history() {
        let entry = |id: &str, enabled, page: bool, api, installed| Entry {
            id: id.into(),
            name: id.into(),
            enabled,
            can_open: true,
            icon: None,
            replaces_history: false,
            history_page: page.then(|| format!("chrome-extension://{id}/h.html")),
            newtab_page: None,
            history_api: api,
            installed,
        };
        let mut items = [
            entry("old", true, true, true, 10),
            entry("new", true, true, false, 20),
            entry("off", false, true, true, 30),
            entry("plain", true, false, true, 40),
        ];
        let mut state = State::default();
        state.update(&mut items);
        assert_eq!(
            state.page,
            Some(("chrome-extension://new/h.html".into(), "new".into()))
        );
        assert!(items[1].replaces_history && !items[0].replaces_history);
        assert_eq!(
            state.api,
            HashSet::from(["old".to_string(), "plain".to_string()])
        );
        // Выключили — страница истории снова своя.
        items[1].enabled = false;
        items[1].replaces_history = false;
        state.update(&mut items);
        assert_eq!(
            state.page.as_ref().map(|(_, name)| name.as_str()),
            Some("old")
        );
        for item in &mut items {
            item.enabled = false;
        }
        state.update(&mut items);
        assert!(state.page.is_none() && state.api.is_empty());
    }
}
