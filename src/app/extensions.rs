mod background;
mod crx;
mod firefox;
pub(crate) mod history;
mod pages;
pub(crate) mod popup;
pub(crate) mod store;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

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
    tabs::{
        TabId,
        webview::{self, Look},
    },
};

/// Сколько после потери фокуса окном расширения щелчок по его же значку значит «закрыть».
const BLUR_TOGGLE: std::time::Duration = std::time::Duration::from_millis(600);

#[derive(Debug)]
pub(crate) enum Event {
    Listed(Result<Vec<Entry>>),
    Opened {
        result: Result<Destination>,
        request: Option<popup::Request>,
    },
    Popup(popup::Change),
    Changed(Result<()>),
    StorePrepared(Result<store::Package>),
    Loaded {
        result: Result<(String, PathBuf)>,
        store: bool,
    },
    /// Вызов `chrome.history` со страницы расширения.
    History(history::Call),
}

#[derive(Debug)]
pub(crate) struct Destination {
    url: String,
    name: String,
    popup: bool,
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct Entry {
    id: String,
    name: String,
    enabled: bool,
    can_open: bool,
    icon: Option<String>,
    /// Ctrl+H открывает страницу этого расширения вместо истории Axiom.
    replaces_history: bool,
    /// Своя страница истории (`chrome_url_overrides.history`).
    #[serde(skip)]
    history_page: Option<String>,
    #[serde(skip)]
    newtab_page: Option<String>,
    /// Объявило разрешение `history`.
    #[serde(skip)]
    history_api: bool,
    /// Когда установлено: из нескольких страниц истории, как в Chrome, — последнего.
    #[serde(skip)]
    installed: u64,
}

pub(super) enum Action {
    List,
    Open(String, Option<popup::Request>),
    /// Папка расширения, ожидаемый ID (установка из магазина) и начало сообщения,
    /// если WebView2 расширение не загрузит.
    Load(PathBuf, Option<String>, &'static str),
    Enable(String, bool),
    Remove(String),
    /// Выключить и включить снова — так движок заново регистрирует service worker.
    Restart(Vec<String>),
}

/// Прослойки Axiom в расширениях из магазинов — нынешние (до запуска движка вкладок).
/// Возвращает ID расширений, которые после запуска нужно перезапустить (`Action::Restart`).
pub(super) fn refresh_installed(root: &std::path::Path) -> Vec<String> {
    background::refresh(&root.join("extension-store"))
}

pub(super) fn build_host(window: &Window, context: &mut WebContext, look: Look) -> Result<WebView> {
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_browser_extensions_enabled(true)
        .with_visible(false);
    webview::build_child(webview::styled(builder, look), window)
        .context("не удалось открыть профиль вкладок")
}

impl super::App {
    pub(super) fn install_store_extension(&mut self, expected: String) {
        if self.extensions_busy {
            self.send(&ToUi::Toast {
                text: "Дождитесь завершения операции с расширениями",
            });
            return;
        }
        let id = self
            .active_tab()
            .and_then(|tab| store::extension_id(&tab.url));
        let Some(id) = id.filter(|id| id == &expected) else {
            return;
        };
        let Some(chromium) = crate::tabs::identity::chromium_major() else {
            self.send(&ToUi::Toast {
                text: "Не удалось определить версию WebView2",
            });
            return;
        };

        let root = self.paths.root.clone();
        let events = self.events.clone();
        self.extensions_busy = true;
        self.send(&ToUi::ExtensionInstallState { busy: true });
        if let Err(error) = std::thread::Builder::new()
            .name("axiom-chrome-web-store".into())
            .spawn(move || {
                let result = store::prepare(&root, id, chromium);
                let _ = events.send_event(UserEvent::Extensions(Event::StorePrepared(result)));
            })
        {
            self.finish_store_install(Err(error.into()));
        }
    }

    /// «Установить в Axiom» на странице расширения в магазине Firefox.
    pub(super) fn install_firefox_addon(&mut self, expected: String) {
        if self.extensions_busy {
            self.send(&ToUi::Toast {
                text: "Дождитесь завершения операции с расширениями",
            });
            return;
        }
        let slug = self
            .active_tab()
            .and_then(|tab| firefox::addon_slug(&tab.url));
        let Some(slug) = slug.filter(|slug| slug == &expected) else {
            return;
        };
        let root = self.paths.root.clone();
        let events = self.events.clone();
        self.extensions_busy = true;
        self.send(&ToUi::ExtensionInstallState { busy: true });
        if let Err(error) = std::thread::Builder::new()
            .name("axiom-firefox-addons".into())
            .spawn(move || {
                let result = firefox::prepare(&root, slug);
                let _ = events.send_event(UserEvent::Extensions(Event::StorePrepared(result)));
            })
        {
            self.finish_store_install(Err(error.into()));
        }
    }

    pub(super) fn confirm_store_extension(&mut self, install: bool) {
        let Some(package) = self.extension_install.take() else {
            return;
        };
        if !install {
            self.extensions_busy = false;
            self.send(&ToUi::ExtensionInstallState { busy: false });
            return;
        }
        let id = package.id.clone();
        let failure = package.failure;
        let result = package
            .commit()
            .and_then(|path| self.start_extension_action(Action::Load(path, Some(id), failure)));
        if let Err(error) = result {
            self.finish_store_install(Err(error));
        }
    }

    pub(super) fn open_extension(&mut self, id: String, anchor: Option<crate::ipc::Rect>) {
        // Щелчок по значку открытого окна: нажатие мыши уводит фокус на панель, окно
        // закрывается раньше, чем сюда приходит щелчок. Это тоже «закрыть», а не
        // «открыть заново» (страница окна перезагрузилась бы и потеряла своё состояние).
        let just_blurred = self
            .extension_popup_blurred
            .take()
            .is_some_and(|(blurred, at)| blurred == id && at.elapsed() < BLUR_TOGGLE);
        let was_open = self
            .extension_popup
            .as_ref()
            .is_some_and(|popup| popup.id == id);
        self.close_extension_popup();
        if was_open || (just_blurred && anchor.is_some()) {
            return;
        }
        // Окно расширения — в окне, где нажали его значок.
        self.extension_popup_win = self.cur;
        let request = anchor.map(|anchor| popup::Request {
            anchor,
            token: self.extension_popup_token,
        });
        self.run_extensions(Action::Open(id, request));
    }

    pub(super) fn close_extension_popup(&mut self) {
        self.extension_popup_token = self.extension_popup_token.wrapping_add(1);
        if self.extension_popup.take().is_some() {
            self.send_to(self.extension_popup_win, &ToUi::ExtensionPopup { id: None });
        }
    }

    fn on_extension_popup(&mut self, change: popup::Change) {
        self.enter(self.extension_popup_win);
        match change {
            popup::Change::Resize(token, width, height) if token == self.extension_popup_token => {
                if let Some(popup) = &self.extension_popup {
                    popup.resize(&self.win().window, width, height);
                }
            }
            popup::Change::Close(token) if token == self.extension_popup_token => {
                self.close_extension_popup()
            }
            popup::Change::Blur(token) if token == self.extension_popup_token => {
                let main = {
                    use tao::platform::windows::WindowExtWindows;
                    self.win().window.hwnd()
                };
                if popup::dialog_open(main) {
                    // Окно остаётся. Диалог закроется — фокус снова у окна, и щелчок
                    // мимо него закроет его, как обычно.
                    let events = self.events.clone();
                    std::thread::spawn(move || {
                        while popup::dialog_open(main) {
                            std::thread::sleep(std::time::Duration::from_millis(150));
                        }
                        let change = popup::Change::DialogClosed(token);
                        let _ = events.send_event(UserEvent::Extensions(Event::Popup(change)));
                    });
                    return;
                }
                self.extension_popup_blurred = self
                    .extension_popup
                    .as_ref()
                    .map(|popup| (popup.id.clone(), std::time::Instant::now()));
                self.close_extension_popup()
            }
            popup::Change::DialogClosed(token) if token == self.extension_popup_token => {
                if let Some(popup) = &self.extension_popup {
                    popup.focus();
                }
            }
            _ => {}
        }
    }

    fn show_extension(
        &mut self,
        destination: Destination,
        request: Option<popup::Request>,
    ) -> Result<()> {
        if let Some(request) = request {
            if request.token != self.extension_popup_token {
                return Ok(());
            }
            if destination.popup {
                self.enter(self.extension_popup_win);
                let look = self.look();
                let page = self
                    .active_tab()
                    .map(|tab| tab.url.clone())
                    .unwrap_or_default();
                let at = self.wins.iter().position(|w| w.id == self.cur).unwrap_or(0);
                self.extension_popup = Some(
                    popup::Popup::build(
                        &self.wins[at].window,
                        &mut self.context,
                        &self.events,
                        look,
                        request,
                        &destination.url,
                        &page,
                    )
                    .context("Не удалось открыть окно расширения")?,
                );
                let id = self.extension_popup.as_ref().map(|popup| popup.id.as_str());
                self.send(&ToUi::ExtensionPopup { id });
                return Ok(());
            }
        }
        let existing = self
            .tabs
            .iter()
            .find(|tab| tab.url == destination.url)
            .map(|tab| tab.id);
        let id = existing.unwrap_or_else(|| {
            self.tabs
                .add(self.cur, destination.url, destination.name, false, None)
        });
        self.activate(id);
        Ok(())
    }

    /// Интерфейс загрузился (первый раз или заново, когда его процесс упал): окошка с
    /// вопросом об установке в нём уже нет — установку отменяем, иначе все действия с
    /// расширениями до перезапуска отвечали бы «Дождитесь завершения…».
    pub(super) fn extensions_ui_ready(&mut self) {
        if self.extension_install.take().is_some() {
            self.extensions_busy = false;
        }
        // Обновлённые при запуске прослойки — в силу (за ним список, как всегда).
        let restart = std::mem::take(&mut self.extension_restart);
        if restart.is_empty() {
            self.run_extensions(Action::List);
        } else {
            self.run_extensions(Action::Restart(restart));
        }
    }

    pub(super) fn run_extensions(&mut self, action: Action) {
        if self.extensions_busy {
            const WAIT: &str = "Дождитесь завершения операции с расширениями";
            // Значок на панели ошибок списка не показывает — щелчок не должен пропадать молча.
            if matches!(action, Action::Open(..)) {
                self.send(&ToUi::Toast { text: WAIT });
            } else {
                self.send(&ToUi::Extensions {
                    items: &[],
                    error: Some(WAIT),
                });
            }
            return;
        }
        // Выключили или удалили расширение: WebView2 гасит его страницы, и вкладки с ними
        // (например, его страница истории) остались бы пустыми — закрываем их, как Chrome.
        if let Action::Enable(id, false) | Action::Remove(id) = &action {
            let id = id.clone();
            self.close_extension_tabs(&id);
        }
        match self.start_extension_action(action) {
            Ok(()) => self.extensions_busy = true,
            Err(error) => self.on_extensions(Event::Listed(Err(error))),
        }
    }

    fn close_extension_tabs(&mut self, id: &str) {
        let prefix = format!("chrome-extension://{id}/");
        let pages: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|tab| tab.url.starts_with(&prefix))
            .map(|tab| tab.id)
            .collect();
        for tab in pages {
            // Последнюю вкладку окна не закрываем — она становится новой.
            if self
                .tabs
                .win_of(tab)
                .is_some_and(|win| self.tabs.count(win) > 1)
            {
                self.close_tab_with(tab, false);
            } else if let Err(error) = self.load_in_tab(tab, crate::tabs::omnibox::NEWTAB.into()) {
                eprintln!("не удалось открыть новую вкладку: {error:#}");
            }
        }
    }

    /// Служебный webview профиля вкладок; закрытый (`drop_idle_extension_host`)
    /// создаётся заново в окне `host_win`.
    pub(super) fn extension_host(&mut self) -> Result<&WebView> {
        self.extension_host_used = std::time::Instant::now();
        if self.extension_host.is_none() {
            let look = self.look();
            let at = self
                .wins
                .iter()
                .position(|w| w.id == self.host_win)
                .unwrap_or(0);
            let host = build_host(&self.wins[at].window, &mut self.context, look)?;
            self.extension_host = Some(host);
        }
        self.extension_host
            .as_ref()
            .context("служебный webview расширений не создан")
    }

    /// Расширений нет — служебный webview профиля вкладок закрываем: его пустая
    /// страница держит целый процесс движка (~8 МБ). Только когда он минуту не нужен
    /// и ничего не устанавливается и не открыто.
    pub(super) fn drop_idle_extension_host(&mut self) {
        const IDLE: std::time::Duration = std::time::Duration::from_secs(60);
        if self.extensions_none
            && !self.extensions_busy
            && self.extension_install.is_none()
            && self.extension_popup.is_none()
            && self.extension_host_used.elapsed() >= IDLE
        {
            self.extension_host = None;
        }
    }

    fn start_extension_action(&mut self, action: Action) -> Result<()> {
        let view = self
            .extension_host()?
            .webview()
            .cast::<ICoreWebView2_13>()?;
        let mut path = PWSTR::null();
        // SAFETY: the profile belongs to this UI thread; ProfilePath returns owned COM memory.
        let profile = unsafe {
            let profile = view.Profile()?;
            profile.ProfilePath(&mut path)?;
            profile.cast::<ICoreWebView2Profile7>()
        };
        let path = PathBuf::from(take_pwstr(path));
        let profile = profile.context("Обновите WebView2 Runtime для работы с расширениями")?;
        start(
            &profile,
            action,
            path,
            self.paths.root.join("extension-store"),
            self.extension_folders.clone(),
            self.events.clone(),
        )
    }

    fn finish_store_install(&mut self, result: Result<()>) {
        self.extensions_busy = false;
        self.send(&ToUi::ExtensionInstallState { busy: false });
        match result {
            Ok(()) => {
                self.send(&ToUi::Toast {
                    text: "Расширение установлено",
                });
                self.run_extensions(Action::List);
            }
            Err(error) => self.send(&ToUi::Toast {
                text: &format!("{error:#}"),
            }),
        }
    }

    pub(super) fn on_extensions(&mut self, event: Event) {
        match event {
            Event::Popup(change) => self.on_extension_popup(change),
            Event::StorePrepared(Ok(package)) => {
                self.extension_install = Some(package);
                if let Some(package) = &self.extension_install {
                    self.send(&ToUi::ExtensionInstallPrompt {
                        info: &package.info,
                    });
                }
            }
            Event::Loaded { result, store } => {
                let result = result.map(|(id, path)| {
                    self.extension_folders.insert(id, path);
                });
                if store {
                    self.finish_store_install(result);
                } else {
                    self.on_extension_list_event(Event::Changed(result));
                }
            }
            Event::StorePrepared(Err(error)) => self.finish_store_install(Err(error)),
            Event::History(call) => self.on_history_call(call),
            event => self.on_extension_list_event(event),
        }
    }

    fn on_extension_list_event(&mut self, event: Event) {
        self.extensions_busy = false;
        match event {
            Event::Opened { result, request } => {
                if let Err(error) =
                    result.and_then(|destination| self.show_extension(destination, request))
                {
                    self.send(&ToUi::Toast {
                        text: &format!("{error:#}"),
                    });
                }
            }
            Event::Changed(Ok(())) => self.run_extensions(Action::List),
            Event::Listed(Ok(mut items)) => {
                self.extensions_none = items.is_empty();
                self.extension_newtab = items
                    .iter()
                    .filter(|item| item.enabled && item.newtab_page.is_some())
                    .max_by_key(|item| item.installed)
                    .and_then(|item| item.newtab_page.clone());
                self.extension_history.update(&mut items);
                self.send(&ToUi::Extensions {
                    items: &items,
                    error: None,
                });
                self.history_calls_ready();
            }
            Event::Changed(Err(error)) | Event::Listed(Err(error)) => {
                self.extensions_none = false;
                self.send(&ToUi::Extensions {
                    items: &[],
                    error: Some(&format!("{error:#}")),
                });
                // Список не прочитался: ждущие вызовы `chrome.history` получат отказ.
                self.history_calls_ready();
            }
            _ => {}
        }
    }
}

fn start(
    profile: &ICoreWebView2Profile7,
    action: Action,
    profile_path: PathBuf,
    managed: PathBuf,
    folders: std::collections::HashMap<String, PathBuf>,
    events: EventLoopProxy<UserEvent>,
) -> Result<()> {
    let notify = move |event| {
        let _ = events.send_event(UserEvent::Extensions(event));
    };
    if let Action::Load(path, expected_id, failure) = action {
        ensure!(
            path.is_absolute() && path.join("manifest.json").is_file(),
            "Укажите полный путь к папке с manifest.json"
        );
        let load_path = path.clone();
        let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
            move |result, extension| {
                let store = expected_id.is_some();
                let result = result.context(failure).and_then(|()| {
                    let extension = extension.context("WebView2 не вернул расширение")?;
                    let actual = id(&extension)?;
                    ensure!(
                        expected_id.is_none_or(|expected| actual == expected),
                        "WebView2 изменил идентификатор расширения"
                    );
                    Ok((actual, load_path))
                });
                notify(Event::Loaded { result, store });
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
            match action {
                Action::List => {
                    let pages = pages::Pages::read(profile_path, folders);
                    let listed = list.and_then(|list| entries(&list, &pages));
                    // Список верный — заодно убрать файлы удалённых и прежних версий.
                    if let Ok(items) = &listed {
                        let keep = items
                            .iter()
                            .map(|item| (item.id.clone(), pages.folders_of(&item.id)))
                            .collect();
                        std::thread::spawn(move || pages::sweep(&managed, &keep));
                    }
                    notify(Event::Listed(listed));
                }
                Action::Open(id, request) => {
                    let pages = pages::Pages::read(profile_path, folders);
                    let opened = list.and_then(|list| {
                        let extension = entries(&list, &pages)?
                            .into_iter()
                            .find(|entry| entry.id == id && entry.enabled)
                            .context("Расширение выключено или удалено")?;
                        let interface = pages
                            .interface(&id)
                            .context("У расширения нет доступной страницы")?;
                        Ok(Destination {
                            url: interface.page,
                            name: extension.name,
                            popup: interface.popup,
                        })
                    });
                    notify(Event::Opened {
                        result: opened,
                        request,
                    });
                }
                Action::Restart(ids) => {
                    let chosen = list
                        .and_then(|list| extensions(&list))
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|extension| {
                            let mut enabled = BOOL::default();
                            id(extension).is_ok_and(|id| ids.contains(&id))
                                // SAFETY: the output pointer refers to writable storage.
                                && unsafe { extension.IsEnabled(&mut enabled) }.is_ok()
                                && enabled.as_bool()
                        })
                        .collect();
                    // Не вышло — расширение работает, как работало; список — в любом случае.
                    restart(chosen, move || notify(Event::Changed(Ok(()))));
                }
                _ => {
                    if let Err(error) = list.and_then(|list| change(&list, action, &notify)) {
                        notify(Event::Changed(Err(error)));
                    }
                }
            }
            Ok(())
        }));
    // SAFETY: the profile belongs to this UI thread and WebView2 retains the handler.
    unsafe { profile.GetBrowserExtensions(&done)? };
    Ok(())
}

/// Выключает и снова включает расширения; `done` — когда закончено со всеми.
fn restart(chosen: Vec<ICoreWebView2BrowserExtension>, done: impl FnOnce() + 'static) {
    if chosen.is_empty() {
        done();
        return;
    }
    let left = Rc::new(Cell::new(chosen.len()));
    let done = RefCell::new(Some(done));
    let finish: Rc<dyn Fn()> = Rc::new(move || {
        left.set(left.get() - 1);
        if left.get() == 0
            && let Some(done) = done.borrow_mut().take()
        {
            done();
        }
    });
    for extension in chosen {
        let (finished, again) = (Rc::clone(&finish), extension.clone());
        let off = BrowserExtensionEnableCompletedHandler::create(Box::new(move |_| {
            let on_finished = Rc::clone(&finished);
            let on = BrowserExtensionEnableCompletedHandler::create(Box::new(move |_| {
                on_finished();
                Ok(())
            }));
            // SAFETY: the extension belongs to the current profile on this UI thread.
            if unsafe { again.Enable(true, &on) }.is_err() {
                finished();
            }
            Ok(())
        }));
        // SAFETY: the extension belongs to the current profile on this UI thread.
        if unsafe { extension.Enable(false, &off) }.is_err() {
            finish();
        }
    }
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

fn entries(list: &ICoreWebView2BrowserExtensionList, pages: &pages::Pages) -> Result<Vec<Entry>> {
    extensions(list)?
        .into_iter()
        .filter_map(|extension| {
            let id = match id(&extension) {
                Ok(id) if browser_component(&id) => return None,
                Ok(id) => id,
                Err(error) => return Some(Err(error)),
            };
            Some(read_entry(&extension, id, pages))
        })
        .collect()
}

fn read_entry(
    extension: &ICoreWebView2BrowserExtension,
    id: String,
    pages: &pages::Pages,
) -> Result<Entry> {
    let mut name = PWSTR::null();
    let mut enabled = BOOL::default();
    // SAFETY: both output pointers refer to writable storage.
    unsafe { extension.Name(&mut name)? };
    let name = take_pwstr(name);
    unsafe { extension.IsEnabled(&mut enabled)? };
    let interface = pages.interface(&id);
    let (history_page, history_api) = pages.history(&id);
    Ok(Entry {
        can_open: interface.is_some(),
        icon: interface.and_then(|interface| interface.icon),
        installed: pages.installed_at(&id),
        newtab_page: pages.newtab(&id),
        id,
        name,
        enabled: enabled.as_bool(),
        replaces_history: false,
        history_page,
        history_api,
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
