use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use tao::{
    dpi::{LogicalPosition, LogicalSize},
    event_loop::EventLoopProxy,
    window::Window,
};
use url::Url;
use webview2_com::{FocusChangedEventHandler, WindowCloseRequestedEventHandler};
use wry::{
    NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

use crate::{
    events::UserEvent,
    ipc,
    tabs::{
        local_net, popups,
        webview::{self, Look},
    },
};

use super::{Event, history::Target};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Request {
    pub(super) anchor: ipc::Rect,
    pub(super) token: u64,
}

#[derive(Debug)]
pub(crate) enum Change {
    Resize(u64, f64, f64),
    Close(u64),
    /// Окно потеряло фокус — щелчок мимо него, в том числе по его же значку на панели.
    Blur(u64),
    /// Системный диалог окна закрылся: клавиатура — снова окну.
    DialogClosed(u64),
}

/// Через сколько после потери фокуса решать, закрывать ли окно.
const BLUR_SETTLE: Duration = Duration::from_millis(80);

/// Окно расширения открыло системный диалог (выбор файла, «Сохранить как»):
/// фокус ушёл в него, но щелчка мимо окна не было, и закрывать его нельзя —
/// иначе диалог пропадает вместе с ним, и выбранный файл расширение не получит.
/// WebView2 показывает такие диалоги модальными к главному окну: оно выключено,
/// а у диалога на переднем плане оно владелец.
pub(crate) fn dialog_open(main: isize) -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsWindowEnabled(hwnd: isize) -> i32;
        fn GetForegroundWindow() -> isize;
        fn GetWindow(hwnd: isize, cmd: u32) -> isize;
    }
    const GW_OWNER: u32 = 4;
    // SAFETY: только чтение состояния окон; main — живое окно tao.
    unsafe {
        if IsWindowEnabled(main) == 0 {
            return true;
        }
        let front = GetForegroundWindow();
        front != 0 && front != main && GetWindow(front, GW_OWNER) == main
    }
}

pub(crate) struct Popup {
    pub(super) id: String,
    pub(super) request: Request,
    webview: WebView,
    ready_at: Rc<Cell<Option<Instant>>>,
}

// Popup documents normally size their body for an extension action, not an entire tab.
// Measure their content in CSS pixels and keep the result within our native bounds.
// Ширину, как Chrome, задаёт только содержимое в потоке: слои с `position: absolute/fixed`
// (свечение, снег, всплывающие подсказки) окно не расширяют. Их `scrollWidth` считает и то,
// что они сами обрезают (`overflow: hidden`), и окно вырастало вдвое шире своего `body`.
const SIZING: &str = r#"
addEventListener('keydown', (event) => {
  if (event.key === 'Escape') window.ipc.postMessage('close');
}, true);
addEventListener('DOMContentLoaded', () => {
  let timer = 0;
  let previous = '';
  const update = () => {
    timer = 0;
    const body = document.body;
    if (!body) return;
    const box = body.getBoundingClientRect();
    let right = box.right;
    let bottom = 0;
    let inFlow = false;
    for (const child of body.children) {
      const bounds = child.getBoundingClientRect();
      if (bounds.width && bounds.height) {
        bottom = Math.max(bottom, bounds.bottom);
        const position = getComputedStyle(child).position;
        if (position !== 'absolute' && position !== 'fixed') {
          inFlow = true;
          right = Math.max(right, bounds.right, bounds.left + child.scrollWidth);
        }
      }
    }
    // Текст прямо в body без обёрток мерить больше нечем; в остальных случаях
    // body.scrollWidth добавил бы те же выступающие слои.
    if (!inFlow) right = Math.max(right, body.scrollWidth + box.left);
    const width = Math.ceil(right + Math.max(0, box.left));
    // scrollHeight не включает рамку body: без неё окно ниже на её толщину и
    // появляются полосы прокрутки (у Dark Reader рамка 2 px).
    const style = getComputedStyle(body);
    const frame = (parseFloat(style.borderTopWidth) || 0) + (parseFloat(style.borderBottomWidth) || 0);
    const height = Math.ceil(Math.max(bottom, box.top + body.scrollHeight + frame) + Math.max(0, box.top));
    const message = JSON.stringify([width, height]);
    if (previous !== message) {
      previous = message;
      window.ipc.postMessage(message);
    }
  };
  const schedule = () => { if (!timer) timer = setTimeout(update, 75); };
  const observer = new ResizeObserver(schedule);
  observer.observe(document.body);
  new MutationObserver(schedule).observe(document.body, {subtree: true, childList: true, attributes: true});
  addEventListener('load', schedule);
  schedule();
});
"#;

// В WebView2 каждое окно для API расширений — свой «window», и окно расширения само себе
// текущее: `chrome.tabs.query({active: true, currentWindow: true})` (так почти все расширения
// узнают открытую страницу) возвращает адрес самого окна расширения. Как в Chrome, отвечаем
// вкладкой, над которой окно открыто: ищем её среди того, что API и так отдаёт расширению, по
// адресу. Адрес расширение видит, только если ему разрешён этот сайт; иначе — прежний ответ.
const CURRENT_TAB: &str = r#"
(() => {
  const page = __AXIOM_PAGE__;
  const api = globalThis.chrome;
  const tabs = api && api.tabs;
  if (!page || !tabs || typeof tabs.query !== 'function') return;
  const query = tabs.query;
  const ask = (info) => new Promise((resolve, reject) => {
    query.call(tabs, info, (list) => {
      const error = api.runtime && api.runtime.lastError;
      if (error) reject(error); else resolve(list || []);
    });
  });
  const bare = (url) => String(url).split('#')[0];
  tabs.query = function (info, callback) {
    const wanted = info && typeof info === 'object' ? info : {};
    const current = wanted.currentWindow === true || wanted.lastFocusedWindow === true
      || wanted.windowId === -2;
    if (!current || (wanted.active !== true && wanted.highlighted !== true)) {
      return query.apply(this, arguments);
    }
    const rest = Object.assign({}, wanted);
    delete rest.currentWindow;
    delete rest.lastFocusedWindow;
    delete rest.windowId;
    const found = ask(rest).then((list) => {
      const tab = list.find((item) => item.url === page)
        || list.find((item) => item.url && bare(item.url) === bare(page));
      return tab ? [tab] : ask(wanted);
    });
    if (typeof callback !== 'function') return found;
    found.then(callback, () => query.call(tabs, wanted, callback));
  };
})();
"#;

fn current_tab_script(page: &str) -> String {
    let page = serde_json::to_string(page).unwrap_or_else(|_| "\"\"".to_owned());
    CURRENT_TAB.replace("__AXIOM_PAGE__", &page)
}

impl Popup {
    /// `page` — адрес вкладки, над которой открывается окно.
    pub(super) fn build(
        window: &Window,
        context: &mut WebContext,
        events: &EventLoopProxy<UserEvent>,
        look: Look,
        request: Request,
        url: &str,
        page: &str,
    ) -> Result<Self> {
        let origin = Url::parse(url)?;
        let id = origin
            .host_str()
            .context("У расширения нет идентификатора")?
            .to_owned();
        let token = request.token;
        let nav_id = id.clone();
        let ipc_id = id.clone();
        let nav_events = events.clone();
        let link_events = events.clone();
        let ipc_events = events.clone();
        let builder = WebViewBuilder::new_with_web_context(context)
            .with_browser_extensions_enabled(true)
            .with_bounds(bounds(window, request.anchor, 380.0, 360.0))
            .with_visible(true)
            .with_focused(false)
            .with_hotkeys_zoom(false)
            .with_initialization_script(SIZING)
            .with_initialization_script(current_tab_script(page))
            // `chrome.history` — история Axiom (см. `history`).
            .with_initialization_script_for_main_only(super::history::SHIM, true)
            .with_navigation_handler(move |url| {
                if same_extension(&url, &nav_id) {
                    return true;
                }
                external_link(&nav_events, token, url);
                false
            })
            .with_new_window_req_handler(move |url, _| {
                if popups::allowed(&url) {
                    external_link(&link_events, token, url);
                }
                NewWindowResponse::Deny
            })
            .with_ipc_handler(move |request| {
                let source = request.uri().to_string();
                if !same_extension(&source, &ipc_id) {
                    return;
                }
                let body = request.into_body();
                if let Some(call) = super::history::parse(&source, &body, Target::Popup(token)) {
                    let _ = ipc_events.send_event(UserEvent::Extensions(Event::History(call)));
                    return;
                }
                let change = if body == "close" {
                    Change::Close(token)
                } else if body.len() <= 80
                    && let Ok([w, h]) = serde_json::from_str::<[f64; 2]>(&body)
                    && w.is_finite()
                    && h.is_finite()
                {
                    Change::Resize(token, w, h)
                } else {
                    return;
                };
                let _ = ipc_events.send_event(UserEvent::Extensions(Event::Popup(change)));
            });
        let webview = webview::build_child(webview::styled(builder, look), window)?;
        local_net::install(&webview);
        popups::install(&webview);

        let ready_at = Rc::new(Cell::new(None::<Instant>));
        let focus_ready = Rc::clone(&ready_at);
        let focus_events = events.clone();
        let lost = FocusChangedEventHandler::create(Box::new(move |_, _| {
            // Moving focus to a newly shown WebView2 can emit LostFocus during startup.
            if focus_ready
                .get()
                .is_some_and(|ready| ready.elapsed() >= Duration::from_millis(200))
            {
                // Чуть позже: к тому времени системный диалог выбора файла, из-за
                // которого окно могло потерять фокус, уже на экране (см. `dialog_open`).
                let events = focus_events.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(BLUR_SETTLE);
                    let _ =
                        events.send_event(UserEvent::Extensions(Event::Popup(Change::Blur(token))));
                });
            }
            Ok(())
        }));
        // `window.close()` в окне расширения (так закрываются многие окна после действия):
        // wry уничтожает своё окно-контейнер, а мы забываем окно и отжимаем значок.
        let close_events = events.clone();
        let closed = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
            let _ =
                close_events.send_event(UserEvent::Extensions(Event::Popup(Change::Close(token))));
            Ok(())
        }));
        let mut handler_token = 0;
        // SAFETY: this controller belongs to this webview on the UI thread.
        unsafe {
            webview
                .controller()
                .add_LostFocus(&lost, &mut handler_token)?;
            webview
                .webview()
                .add_WindowCloseRequested(&closed, &mut handler_token)?;
        };
        webview.load_url(url)?;
        webview::raise(&webview);
        Ok(Self {
            id,
            request,
            webview,
            ready_at,
        })
    }

    pub(super) fn webview(&self) -> &WebView {
        &self.webview
    }

    pub(super) fn focus(&self) {
        if !webview::test_mode() {
            let _ = self.webview.focus();
        }
    }

    pub(super) fn resize(&self, window: &Window, width: f64, height: f64) {
        webview::set_bounds(
            &self.webview,
            bounds(window, self.request.anchor, width, height),
        );
        webview::raise(&self.webview);
        if self.ready_at.get().is_none() {
            self.ready_at.set(Some(Instant::now()));
            if !webview::test_mode() {
                let _ = self.webview.focus();
            }
        }
    }
}

fn same_extension(raw: &str, id: &str) -> bool {
    Url::parse(raw)
        .is_ok_and(|url| url.scheme() == "chrome-extension" && url.host_str() == Some(id))
}

fn external_link(events: &EventLoopProxy<UserEvent>, token: u64, url: String) {
    if Url::parse(&url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
        let _ = events.send_event(UserEvent::Extensions(Event::Popup(Change::Close(token))));
        let _ = events.send_event(UserEvent::OpenTab {
            url,
            ai: false,
            from: None,
        });
    }
}

fn bounds(window: &Window, anchor: ipc::Rect, width: f64, height: f64) -> Rect {
    let area = window.inner_size().to_logical::<f64>(window.scale_factor());
    let top = anchor.y + anchor.h + 6.0;
    let below = (area.height - top - 8.0).max(1.0);
    let above = (anchor.y - 14.0).max(1.0);
    let open_up = below < height && above > below;
    let available_height = if open_up { above } else { below };
    let width = width.clamp(220.0, 800.0).min((area.width - 16.0).max(1.0));
    let height = height.clamp(96.0, 700.0).min(available_height);
    let left = (anchor.x + anchor.w - width).clamp(8.0, (area.width - width - 8.0).max(8.0));
    let y = if open_up {
        (anchor.y - height - 6.0).max(8.0)
    } else {
        top
    };
    Rect {
        position: LogicalPosition::new(left, y).into(),
        size: LogicalSize::new(width, height).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::current_tab_script;

    #[test]
    fn current_tab_script_embeds_the_page_as_a_js_string() {
        let script = current_tab_script("https://a.test/\"';</script>\n");
        assert!(script.contains(r#"const page = "https://a.test/\"';</script>\n";"#));
        assert!(!script.contains("__AXIOM_PAGE__"));
        assert!(current_tab_script("").contains(r#"const page = "";"#));
    }
}
