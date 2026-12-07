pub(crate) mod store;

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use tao::{event_loop::EventLoopProxy, window::Window};
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_13, ICoreWebView2BrowserExtension, ICoreWebView2BrowserExtensionList,
        ICoreWebView2Profile7,
    },
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    take_pwstr,
};
use windows_core::{BOOL, HSTRING, Interface, PWSTR};
use wry::{WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

use crate::{
    events::UserEvent,
    ipc::ToUi,
    tabs::webview::{self, Look},
};

#[derive(Debug)]
pub(crate) enum Event {
    Listed(Result<Vec<Entry>>),
    Changed(Result<()>),
    StorePrepared(Result<store::Package>),
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct Entry {
    id: String,
    name: String,
    enabled: bool,
}

pub(super) enum Action {
    List,
    Load(PathBuf, Option<store::Package>),
    Enable(String, bool),
    Remove(String),
}

pub(super) fn build_host(window: &Window, context: &mut WebContext, look: Look) -> Result<WebView> {
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_browser_extensions_enabled(true)
        .with_visible(false);
    webview::build_child(webview::styled(builder, look), window)
        .context("не удалось открыть профиль вкладок")
}

impl super::App {
    pub(super) fn install_store_extension(&mut self, id: String) {
        if self.extensions_busy {
            return;
        }
        let root = self.paths.root.clone();
        let events = self.events.clone();
        match std::thread::Builder::new()
            .name("axiom-extension-store".into())
            .spawn(move || {
                let result = store::prepare(&root, &id);
                let _ = events.send_event(UserEvent::Extensions(Event::StorePrepared(result)));
            }) {
            Ok(_) => self.extensions_busy = true,
            Err(error) => self.on_extensions(Event::Changed(Err(error.into()))),
        }
    }

    pub(super) fn run_extensions(&mut self, action: Action) {
        if self.extensions_busy {
            return;
        }
        let profile = self.extension_host.webview().cast::<ICoreWebView2_13>();
        // SAFETY: all profile calls and completions run on the WebView2 UI thread.
        let result = unsafe {
            profile
                .and_then(|view| view.Profile()?.cast::<ICoreWebView2Profile7>())
                .context("Обновите WebView2 Runtime для работы с расширениями")
                .and_then(|profile| start(&profile, action, self.events.clone()))
        };
        match result {
            Ok(()) => self.extensions_busy = true,
            Err(error) => self.on_extensions(Event::Listed(Err(error))),
        }
    }

    pub(super) fn on_extensions(&mut self, event: Event) {
        self.extensions_busy = false;
        match event {
            Event::StorePrepared(Ok(package)) => {
                self.run_extensions(Action::Load(package.folder.clone(), Some(package)));
            }
            Event::Changed(Ok(())) => self.run_extensions(Action::List),
            Event::Listed(Ok(items)) => self.send(&ToUi::Extensions {
                items: &items,
                catalog: &store::catalog(&self.paths.root, &items),
                error: None,
            }),
            Event::Changed(Err(error))
            | Event::Listed(Err(error))
            | Event::StorePrepared(Err(error)) => {
                self.send(&ToUi::Extensions {
                    items: &[],
                    catalog: &[],
                    error: Some(&format!("{error:#}")),
                });
            }
        }
    }
}

fn start(
    profile: &ICoreWebView2Profile7,
    action: Action,
    events: EventLoopProxy<UserEvent>,
) -> Result<()> {
    let notify = move |event| {
        let _ = events.send_event(UserEvent::Extensions(event));
    };
    if let Action::Load(path, package) = action {
        ensure!(
            path.is_absolute() && path.join("manifest.json").is_file(),
            "Укажите полный путь к папке с manifest.json"
        );
        let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
            move |result, extension| {
                let result = result
                    .context("WebView2 не загрузил расширение")
                    .and_then(|()| {
                        if let Some(package) = package {
                            let extension = extension.context("WebView2 не вернул расширение")?;
                            package.registered(&id(&extension)?)?;
                        }
                        Ok(())
                    });
                notify(Event::Changed(result));
                Ok(())
            },
        ));
        // SAFETY: the profile and path are valid for the duration of this call.
        unsafe { profile.AddBrowserExtension(&HSTRING::from(path.as_path()), &done)? };
        return Ok(());
    }

    let done =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |result, list| {
            let list = result
                .context("WebView2 не вернул список расширений")
                .and_then(|()| list.context("Список расширений недоступен"));
            if matches!(action, Action::List) {
                notify(Event::Listed(list.and_then(|list| entries(&list))));
            } else if let Err(error) = list.and_then(|list| change(&list, action, &notify)) {
                notify(Event::Changed(Err(error)));
            }
            Ok(())
        }));
    // SAFETY: the profile belongs to this UI thread and WebView2 retains the handler.
    unsafe { profile.GetBrowserExtensions(&done)? };
    Ok(())
}

fn extensions(
    list: &ICoreWebView2BrowserExtensionList,
) -> Result<Vec<ICoreWebView2BrowserExtension>> {
    let mut count = 0;
    // SAFETY: the list is valid in this callback and count points to writable storage.
    unsafe {
        list.Count(&mut count)?;
        (0..count)
            .map(|index| list.GetValueAtIndex(index).map_err(Into::into))
            .collect()
    }
}

fn id(extension: &ICoreWebView2BrowserExtension) -> Result<String> {
    let mut id = PWSTR::null();
    // SAFETY: WebView2 writes an owned COM string to the output parameter.
    unsafe { extension.Id(&mut id)? };
    Ok(take_pwstr(id))
}

// WebView2 also returns browser components in the profile's extension list.
fn browser_component(id: &str) -> bool {
    matches!(
        id,
        "dgiklkfkllikcanfonkcabmbdfmgleag" | "mhjfbmdgcfjbbpaeojofohoefgiehjai"
    )
}

fn entries(list: &ICoreWebView2BrowserExtensionList) -> Result<Vec<Entry>> {
    extensions(list)?
        .into_iter()
        .filter_map(|extension| {
            let id = match id(&extension) {
                Ok(id) if browser_component(&id) => return None,
                Ok(id) => id,
                Err(error) => return Some(Err(error)),
            };
            Some(read_entry(&extension, id))
        })
        .collect()
}

fn read_entry(extension: &ICoreWebView2BrowserExtension, id: String) -> Result<Entry> {
    let mut name = PWSTR::null();
    let mut enabled = BOOL::default();
    // SAFETY: both output pointers refer to writable storage.
    unsafe { extension.Name(&mut name)? };
    let name = take_pwstr(name);
    unsafe { extension.IsEnabled(&mut enabled)? };
    Ok(Entry {
        id,
        name,
        enabled: enabled.as_bool(),
    })
}

fn change(
    list: &ICoreWebView2BrowserExtensionList,
    action: Action,
    notify: &(impl Fn(Event) + Clone + 'static),
) -> Result<()> {
    let wanted = match &action {
        Action::Enable(id, _) | Action::Remove(id) => id,
        _ => return Ok(()),
    };
    ensure!(!browser_component(wanted), "Компонент WebView2");
    let extension = extensions(list)?
        .into_iter()
        .find(|extension| id(extension).is_ok_and(|id| id == *wanted))
        .context("Расширение уже отсутствует в профиле")?;
    let notify = notify.clone();
    let done = move |result: windows_core::Result<()>| {
        notify(Event::Changed(
            result.context("WebView2 не изменил состояние расширения"),
        ));
        Ok(())
    };
    // SAFETY: the selected extension belongs to the current profile on this thread.
    unsafe {
        match action {
            Action::Enable(_, on) => extension.Enable(
                on,
                &BrowserExtensionEnableCompletedHandler::create(Box::new(done)),
            )?,
            Action::Remove(_) => extension.Remove(
                &BrowserExtensionRemoveCompletedHandler::create(Box::new(done)),
            )?,
            _ => {}
        }
    }
    Ok(())
}
