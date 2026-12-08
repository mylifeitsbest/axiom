//! Шапка Google над ответом в панели ИИ: значки (история, новый разговор,
//! настройки, приложения Google, «Войти») и вкладки «Режим ИИ / Все / Картинки…».
//!
//! В узкой панели шапка занимает ~120 px, а «Все» и «Картинки» всё равно
//! открываются в обычной вкладке (см. `pages`). Поэтому по умолчанию она спрятана,
//! а переключатель в настройках (`ai_google_header`) её возвращает — например,
//! чтобы войти в аккаунт Google.
//!
//! Прячет её стиль: шапка AI Mode — блок `#cnt > div` с панелью Google `#gb`
//! (в нём и значки, и вкладки, а сам разговор — в соседнем блоке). Google сменит
//! разметку — правило перестанет совпадать, и шапка просто снова будет видна.
//!
//! Стиль ставит скрипт, который движок запускает в каждой новой странице панели
//! раньше скриптов самой страницы, так что шапка не мелькает. Переключили
//! в настройках — скрипт ставится или снимается для следующих страниц, а открытой
//! странице стиль добавляется или убирается сразу.

use wry::WebView;

/// Скрипт новой страницы панели: стиль, который прячет шапку. Только в главном
/// фрейме: окошки входа и прочие фреймы Google не трогаем. Документ ещё пуст —
/// стиль встаёт, как только появится корневой элемент.
pub const HIDE: &str = r"(() => {
  if (window !== window.top) return;
  const put = () => {
    if (document.getElementById('axiom-ai-header')) return;
    const style = document.createElement('style');
    style.id = 'axiom-ai-header';
    style.textContent = '#cnt > div:has(#gb) { display: none !important; }';
    (document.head || document.documentElement).appendChild(style);
  };
  if (document.documentElement) put();
  else new MutationObserver((_, seen) => {
    if (document.documentElement) { seen.disconnect(); put(); }
  }).observe(document, { childList: true });
})();";

/// Открытой странице: вернуть шапку.
pub const SHOW: &str = "document.getElementById('axiom-ai-header')?.remove();";

/// Наш скрипт новых страниц в webview панели.
pub struct Script(platform::Handle);

/// Новый webview панели: прячет шапку, если она не нужна (`show == false`).
/// Ставить до первого адреса, чтобы скрипт достался и первой странице.
pub fn install(webview: &WebView, show: bool) -> Option<Script> {
    (!show)
        .then(|| platform::add(webview, HIDE))
        .flatten()
        .map(Script)
}

/// Переключили в настройках: скрипт следующих страниц и открытая страница.
/// `script` — то, что вернул [`install`] (или прошлый вызов) этому webview.
pub fn switch(webview: &WebView, script: &mut Option<Script>, show: bool) {
    if show {
        if let Some(Script(handle)) = script.take() {
            platform::remove(webview, handle);
        }
        let _ = webview.evaluate_script(SHOW);
    } else {
        if script.is_none() {
            *script = platform::add(webview, HIDE).map(Script);
        }
        let _ = webview.evaluate_script(HIDE);
    }
}

#[cfg(windows)]
mod platform {
    use std::{cell::RefCell, rc::Rc};

    use webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler;
    use windows_core::HSTRING;
    use wry::{WebView, WebViewExtWindows};

    /// Id скрипта у WebView2: по нему скрипт снимается.
    pub struct Handle(HSTRING);

    pub fn add(webview: &WebView, js: &str) -> Option<Handle> {
        let core = webview.webview();
        let id: Rc<RefCell<Option<String>>> = Rc::default();
        let out = id.clone();
        let js = HSTRING::from(js);
        // Ждём id, как wry со своими скриптами: без него скрипт потом не снять,
        // а страница, открытая сразу после, должна получить его наверняка.
        let result = AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                // SAFETY: ядро живого webview, строка живёт до конца вызова.
                unsafe { core.AddScriptToExecuteOnDocumentCreated(&js, &handler) }
                    .map_err(Into::into)
            }),
            Box::new(move |result, script| {
                result?;
                *out.borrow_mut() = Some(script);
                Ok(())
            }),
        );
        if let Err(err) = result {
            eprintln!("панель ИИ: стиль шапки не встал: {err}");
        }
        id.take().map(|id| Handle(HSTRING::from(id)))
    }

    pub fn remove(webview: &WebView, handle: Handle) {
        // SAFETY: ядро живого webview, id — от него же.
        let _ = unsafe {
            webview
                .webview()
                .RemoveScriptToExecuteOnDocumentCreated(&handle.0)
        };
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use webkit2gtk::{
        UserContentInjectedFrames, UserContentManagerExt, UserScript, UserScriptInjectionTime,
        WebViewExt,
    };
    use wry::{WebView, WebViewExtUnix};

    pub struct Handle(UserScript);

    pub fn add(webview: &WebView, js: &str) -> Option<Handle> {
        let manager = webview.webview().user_content_manager()?;
        let script = UserScript::new(
            js,
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            &[],
            &[],
        );
        manager.add_script(&script);
        Some(Handle(script))
    }

    pub fn remove(webview: &WebView, handle: Handle) {
        if let Some(manager) = webview.webview().user_content_manager() {
            manager.remove_script(&handle.0);
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use wry::WebView;

    pub struct Handle;

    pub fn add(_webview: &WebView, _js: &str) -> Option<Handle> {
        None
    }

    pub fn remove(_webview: &WebView, _handle: Handle) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_targets_google_header_block() {
        // Блок шапки AI Mode — прямой потомок #cnt, в котором панель Google #gb.
        assert!(HIDE.contains("#cnt > div:has(#gb) { display: none !important; }"));
        // Только главный фрейм и один стиль на страницу, сколько ни вызывай.
        assert!(HIDE.contains("window !== window.top"));
        assert!(HIDE.contains("getElementById('axiom-ai-header')"));
        assert!(SHOW.contains("getElementById('axiom-ai-header')"));
    }
}
