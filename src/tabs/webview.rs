//! Создание webview для вкладок и панели ИИ.
//!
//! У этих webview нет IPC: сайты не могут отправлять команды браузеру.
//! Заголовок, адрес и новые окна приходят через нативные колбэки WebView2.

use anyhow::{Context, Result};
use tao::{event_loop::EventLoopProxy, window::Window};
use wry::{
    NewWindowResponse, PageLoadEvent, RGBA, Rect, Theme, WebContext, WebView, WebViewBuilder,
};

use super::{TabId, omnibox};
use crate::{downloads, events::UserEvent, ui::hotkeys};

/// Внешний вид webview: фон до загрузки страницы и тема для сайтов.
#[derive(Debug, Clone, Copy)]
pub struct Look {
    pub background: RGBA,
    /// Что сайты видят в `prefers-color-scheme`.
    pub theme: Theme,
    /// Принудительное затемнение сайтов (фиксируется при запуске процесса). Только WebView2.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub force_dark: bool,
}

/// Общие настройки для всех webview: фон, тема и аргументы запуска WebView2.
///
/// Аргументы обязаны совпадать у всех webview с одной папкой данных, поэтому
/// задаём их явно и одинаково для интерфейса, вкладок и панели ИИ. Прокси у них
/// тоже общий — релей `net` (на Linux его ставит `net::apply_to` на окружение).
pub fn styled(builder: WebViewBuilder<'_>, look: Look) -> WebViewBuilder<'_> {
    let builder = builder.with_background_color(look.background);
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder
            .with_theme(look.theme)
            .with_additional_browser_args(browser_args(look.force_dark))
    };
    builder
}

/// Аргументы WebView2: умолчания wry, плюс тёмные сайты и прокси при необходимости.
///
/// Кэш «назад-вперёд» и запасной процесс отрисовки не выключаем: без них каждый
/// переход на другой сайт ждёт запуска нового процесса, а «Назад» грузит страницу
/// заново — заметно медленнее, чем в Chrome.
///
/// `msWebOOUI`, в отличие от wry, не выключаем: без него WebView2 отказывает сайтам
/// в полном экране (`requestFullscreen` → «not granted»), и видео не разворачивается.
///
/// `AudioServiceOutOfProcess` выключен, чтобы звук страниц выводил сам браузерный процесс
/// WebView2, прямой потомок axiom.exe. Иначе звук идёт из служебного процесса под ним,
/// то есть из «внука» axiom.exe. Discord, когда показывают окно Axiom, берёт звук
/// процесса, которому принадлежит окно, через process loopback Windows
/// (`PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`), а оно на деле ловит только сам
/// процесс и его прямых потомков. Поэтому звук внука зрители не слышали. Звук внутри
/// браузерного процесса — обычный режим Chromium на Android. Если упадёт звуковой
/// драйвер, теперь упадёт весь браузерный процесс, а не только служебный, но после
/// такого сбоя Axiom сам открывается снова с вкладками (`reports::engine_lost`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn browser_args(force_dark: bool) -> String {
    // Chromium берёт только последний `--enable-features` и `--disable-features`:
    // каждый список — одним аргументом.
    // `msWindowsTaskManager` не выключаем: собрать процессы движка в строку «Axiom»
    // диспетчера задач Windows 11 он не мешает — у программы без пакета MSIX WebView2
    // всё равно показывает их отдельно, — а без него строки теряют значок и подпись Axiom
    // и выглядят чужими («Обработчик», «Процесс графического процессора»). Проверено
    // в #145 вживую восемью вариантами флагов, профилей и AppUserModelID.
    let mut disable = vec![
        "msPdfOOUI".to_owned(),
        "msSmartScreenProtection".to_owned(),
        "AudioServiceOutOfProcess".to_owned(),
    ];
    let mut enable: Vec<String> = Vec::new();
    // Страницы одного сайта — в одном процессе движка: вкладки одного сайта и интерфейсы
    // всех окон (все — `axiom.localhost`) не держат по своему процессу. Каждое лишнее
    // окно стоило ~20 МБ, каждая лишняя вкладка того же сайта — 10–20 МБ. Сайты друг от
    // друга по-прежнему в разных процессах, а профили (вкладки, интерфейс, ИИ,
    // инкогнито) процессов не делят никогда.
    let mut args: Vec<String> = vec!["--process-per-site".to_owned()];
    // Отладка: тестовая копия стоит внизу стопки окон, под другими, и для Chromium она
    // «не видна» — страницы не рисуют кадров и не грузят видео. Пусть живёт как видимая
    // (только debug-сборка с DevTools-протоколом).
    #[cfg(debug_assertions)]
    if std::env::var("AXIOM_CDP_PORT").is_ok_and(|p| p.parse::<u16>().is_ok()) {
        disable.push("CalculateNativeWinOcclusion".to_owned());
        args.push("--disable-backgrounding-occluded-windows".to_owned());
    }
    if force_dark {
        enable.push("WebContentsForceDark".to_owned());
    }
    // Отладка: DevTools-протокол для автотестов интерфейса (только debug-сборка).
    #[cfg(debug_assertions)]
    if let Ok(port) = std::env::var("AXIOM_CDP_PORT")
        && port.parse::<u16>().is_ok()
    {
        args.push(format!("--remote-debugging-port={port}"));
    }
    // Отладка: поддельные микрофон и камера, чтобы автотест разрешений не включал настоящие.
    #[cfg(debug_assertions)]
    if std::env::var_os("AXIOM_FAKE_MEDIA").is_some() {
        args.push("--use-fake-device-for-media-stream".to_owned());
    }
    if let Some(proxy) = crate::net::browser_args() {
        args.push(proxy);
    }
    // Отладка: свои возможности и аргументы движка для замеров памяти без пересборки.
    #[cfg(debug_assertions)]
    {
        let list = |name| {
            std::env::var(name)
                .map(|v| {
                    v.split(',')
                        .map(str::trim)
                        .filter(|f| !f.is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        enable.extend(list("AXIOM_EXTRA_ENABLE"));
        disable.extend(list("AXIOM_EXTRA_DISABLE"));
        if let Ok(extra) = std::env::var("AXIOM_EXTRA_ARGS") {
            args.push(extra);
        }
    }
    let mut out = format!("--disable-features={}", disable.join(","));
    if !enable.is_empty() {
        out.push_str(&format!(" --enable-features={}", enable.join(",")));
    }
    for arg in args {
        out.push(' ');
        out.push_str(&arg);
    }
    out
}

/// Режим автотестов (`AXIOM_CDP_PORT` в debug-сборке): открыт DevTools-порт, а окно
/// никогда не забирает фокус, чтобы тестовая копия не перехватывала ввод пользователя.
pub fn test_mode() -> bool {
    cfg!(debug_assertions) && std::env::var_os("AXIOM_CDP_PORT").is_some()
}

/// Меняет тему сайтов на лету (WebView2 хранит её в профиле, поэтому
/// достаточно вызвать для любого webview профиля).
#[cfg(windows)]
pub fn set_theme(webview: &WebView, theme: Theme) {
    use wry::WebViewExtWindows;
    let _ = webview.set_theme(theme);
}

/// WebKitGTK берёт `prefers-color-scheme` из настройки GTK.
#[cfg(target_os = "linux")]
pub fn apply_theme_globally(theme: Theme) {
    use gtk::prelude::*;
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_application_prefer_dark_theme(matches!(theme, Theme::Dark));
    }
}

#[derive(Clone)]
pub struct TabSpec<'a> {
    pub id: TabId,
    pub url: &'a str,
    pub bounds: Rect,
    pub visible: bool,
    /// Клавиатуру — новой странице. Вторая половина разделённого вида появляется на
    /// экране без неё: активной остаётся та, где человек.
    pub focus: bool,
    pub look: Look,
    pub ai: bool,
    /// Звук вкладки выключен (после пробуждения — снова): кнопкой или громкостью 0 %.
    pub muted: bool,
    /// Масштаб страницы (1.0 — 100 %).
    pub zoom: f64,
    /// Вкладка окна инкогнито: страница — в окружении без записи на диск (см. [`Incognito`]).
    pub private: bool,
}

pub fn build_tab(
    window: &Window,
    context: &mut WebContext,
    events: &EventLoopProxy<UserEvent>,
    spec: TabSpec<'_>,
) -> Result<WebView> {
    // С подменой Referer страница грузится после `identity::install`: иначе первый
    // документ ушёл бы без неё. User-Agent wry ставит ещё до первого запроса.
    // На Windows запрет на локальную сеть ставится на готовый webview.
    let defer = cfg!(windows) || super::identity::defer_load();

    let builder = WebViewBuilder::new_with_web_context(context);
    #[cfg(windows)]
    let builder = wry::WebViewBuilderExtWindows::with_browser_extensions_enabled(builder, true);
    let builder = if spec.private {
        incognito_tab(builder)?
    } else {
        builder
    };
    let builder = if defer {
        builder
    } else {
        builder.with_url(spec.url)
    };
    let builder = tab_builder(builder, events, &spec);
    let webview = build_child(builder, window).context("не удалось создать webview вкладки")?;
    finish_tab(&webview, events, spec.clone());
    if defer {
        webview
            .load_url(spec.url)
            .context("не удалось открыть страницу вкладки")?;
    }
    Ok(webview)
}

/// Вкладка под окно, которое открывает сайт (`popups::open_linked`): webview в том
/// же окружении WebView2, что и у открывшей страницы, и без адреса — окно поведёт
/// сам WebView2 после `SetNewWindow` (до этого webview никуда переходить не должен).
#[cfg(windows)]
pub fn build_popup(
    parent: &impl wry::raw_window_handle::HasWindowHandle,
    environment: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment,
    events: &EventLoopProxy<UserEvent>,
    spec: TabSpec<'_>,
) -> Result<WebView> {
    use wry::WebViewBuilderExtWindows;
    let builder = WebViewBuilder::new()
        .with_environment(environment)
        .with_incognito(spec.private);
    let builder = tab_builder(builder, events, &spec);
    let webview = builder
        .build_as_child(parent)
        .context("не удалось создать вкладку для окна сайта")?;
    finish_tab(&webview, events, spec);
    Ok(webview)
}

/// Общее для всех вкладок: строка браузера, скрипты, обработчики переходов и окон.
fn tab_builder<'a>(
    builder: WebViewBuilder<'a>,
    events: &EventLoopProxy<UserEvent>,
    spec: &TabSpec<'_>,
) -> WebViewBuilder<'a> {
    let id = spec.id;
    let ai = spec.ai;
    #[cfg(windows)]
    let private = spec.private;
    // Исходный код (Ctrl+U) открывается только во вкладке, созданной для него браузером:
    // сайты сами на `view-source:` перейти не могут.
    let source = super::tools::is_source(spec.url);
    let extension = url::Url::parse(spec.url)
        .ok()
        .filter(|url| url.scheme() == "chrome-extension");
    let (title_tx, load_tx, open_tx) = (events.clone(), events.clone(), events.clone());
    let nav_tx = events.clone();
    // Для окон, которые откроет страница этой вкладки.
    #[cfg(windows)]
    let look = spec.look;
    let builder = match super::identity::agent() {
        Some(ua) => builder.with_user_agent(ua),
        None => builder,
    };
    // Linux: Referer меняет расширение веб-процесса — процесс вкладки грузит его сразу.
    let builder = super::identity::with_extension(builder);
    // Страница расширения: `chrome.history` — история Axiom (см. `extensions::history`).
    #[cfg(windows)]
    let builder = match &extension {
        Some(_) => builder
            .with_initialization_script_for_main_only(crate::app::extensions::history::SHIM, true),
        None => builder,
    };
    // Затемнение сайтов не перекрашивает уже тёмные страницы и видеоплееры (во всех фреймах).
    #[cfg(windows)]
    let builder = if spec.look.force_dark {
        builder.with_initialization_script_for_main_only(super::dark::PAGE_SCRIPT, false)
    } else {
        builder
    };
    let builder = builder
        .with_bounds(spec.bounds)
        .with_visible(spec.visible)
        .with_focused(spec.visible && spec.focus)
        .with_devtools(true)
        .with_hotkeys_zoom(true)
        .with_initialization_script(super::sleep::DRAFT_TRACKER)
        .with_initialization_script(super::links::TRACKER)
        // Громкость вкладки — во всех фреймах: звук часто играет во встроенном плеере.
        // (WebView2 и так ставит скрипты во фреймы.) На Linux скрипт пустой, см. `PAGE_SCRIPT`.
        .with_initialization_script_for_main_only(super::volume::PAGE_SCRIPT, false)
        // Что играет и кнопки для островка — только главный фрейм (см. `media`).
        .with_initialization_script_for_main_only(super::media::PAGE_SCRIPT, true)
        // Скрытие рекламы — во всех фреймах (Windows; на Linux скрипт пустой).
        .with_initialization_script_for_main_only(crate::adblock::PAGE_SCRIPT, false)
        .with_navigation_handler(move |url| {
            // `data:` — только набранный человеком; не страница вовсе — ссылка
            // на приложение (`mailto:`, `tg:`…): решает external.
            omnibox::is_navigable(&url)
                || omnibox::take_typed(id, &url)
                || (source && super::tools::is_source(&url))
                || extension.as_ref().is_some_and(|origin| {
                    url::Url::parse(&url).is_ok_and(|target| {
                        target.scheme() == "chrome-extension"
                            && target.host_str() == origin.host_str()
                    })
                })
                || (!omnibox::is_page(&url) && super::external::on_navigation(id, &url, &nav_tx))
        })
        .with_document_title_changed_handler(move |title| {
            let _ = title_tx.send_event(UserEvent::TabTitle(id, title));
        })
        .with_on_page_load_handler(move |event, url| {
            let started = matches!(event, PageLoadEvent::Started);
            let _ = load_tx.send_event(UserEvent::TabLoad { id, started, url });
        })
        .with_new_window_req_handler(move |url, features| {
            // Вместо всплывающего окна — новая вкладка рядом, если сайт просил по клику.
            if super::popups::allowed(&url) {
                // Вкладку под окно создаёт WebView2 и сам шлёт исходный запрос:
                // форма уходит с телом, окошко входа — со связью с этой страницей.
                #[cfg(windows)]
                if super::popups::engine_opens(&url, &features)
                    && let Some(webview) =
                        super::popups::open_linked(&url, id, ai, private, features, look, &open_tx)
                {
                    return NewWindowResponse::Create { webview };
                }
                #[cfg(not(windows))]
                let _ = features;
                let _ = open_tx.send_event(UserEvent::OpenTab {
                    url,
                    ai,
                    from: Some(id),
                });
            } else if !omnibox::is_page(&url) {
                let (gesture, frame) = super::popups::request(&url);
                super::external::on_new_window(id, url, gesture, frame, &open_tx);
            }
            NewWindowResponse::Deny
        });
    // Отправленная форма входа и щелчок по полю — в одну сторону. WebView2 ставит
    // скрипты во все фреймы, сколько ни проси «только главный»: во фрейме password.js
    // выходит сам, а сообщения фреймов до менеджера паролей и не доходят (см.
    // `passwords`). На Linux скрипт ставит `passwords::install` в изолированный мир.
    #[cfg(windows)]
    let builder =
        builder.with_initialization_script_for_main_only(super::passwords::PAGE_SCRIPT, true);
    let builder = styled(builder, spec.look);
    downloads::attach(builder, events, spec.private)
}

/// Обработчики готового webview вкладки — до первой загрузки.
fn finish_tab(webview: &WebView, events: &EventLoopProxy<UserEvent>, spec: TabSpec<'_>) {
    let id = spec.id;
    super::local_net::install(webview);
    crate::adblock::install(webview, id);
    hotkeys::install_tab(webview, events.clone());
    super::popups::install(webview);
    super::external::install(webview, id, events.clone());
    super::permissions::install(webview, id, events.clone());
    super::page_menu::install(webview, id, events.clone());
    super::passwords::install(webview, id, spec.private, events);
    super::tracking::install(webview, id, events.clone());
    super::fullscreen::install(webview, super::fullscreen::Owner::Tab(id), events.clone());
    downloads::install(webview, Some(id), events.clone());
    super::tools::watch_audio(webview, id, events.clone());
    super::zoom::watch(webview, id, events.clone());
    super::split::watch(webview, id, events.clone());
    crate::reports::watch(webview, crate::reports::Source::Tab);
    super::error_page::install(webview);
    #[cfg(windows)]
    crate::app::extensions::history::listen(webview, id, spec.url, events);
    if spec.muted {
        super::tools::set_muted(webview, true);
    }
    if !super::zoom::same(spec.zoom, 1.0) {
        super::zoom::set(webview, spec.zoom);
    }
    enable_autofill(webview, !spec.private);
    super::identity::install(webview);
    // Последним: видит, какие переходы отменили обработчики выше.
    super::tools::watch_navigation(webview, id, events.clone());
}

/// Обычное автозаполнение адресов оставляем движку, а пароли — только своему
/// зашифрованному менеджеру: иначе появились бы два независимых хранилища. Сохранение
/// паролей WebView2 выключено везде, в том числе во вкладках инкогнито; там же
/// выключено и автозаполнение адресов: в инкогнито ничего не сохраняется.
#[cfg(windows)]
pub fn enable_autofill(webview: &WebView, on: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings4;
    use windows_core::Interface;
    use wry::WebViewExtWindows;
    // SAFETY: настройки принадлежат живому webview, вызовы не передают указателей.
    unsafe {
        if let Ok(settings) = webview.webview().Settings()
            && let Ok(settings) = settings.cast::<ICoreWebView2Settings4>()
        {
            let _ = settings.SetIsPasswordAutosaveEnabled(false);
            let _ = settings.SetIsGeneralAutofillEnabled(on);
        }
    }
}

#[cfg(not(windows))]
pub fn enable_autofill(_webview: &WebView, _on: bool) {}

/// Окружение вкладок инкогнито: cookies, хранилища и кэш сайтов — только в памяти,
/// общие для всех окон инкогнито, и пропадают, когда закрылось последнее из них.
///
/// Держится за спрятанный пустой webview: движок хранит данные такого окружения,
/// пока жив хоть один его webview, а вкладки инкогнито засыпают и закрываются.
/// Windows: окружение WebView2 то же, что у вкладок (общие аргументы и прокси), а
/// контроллеры — InPrivate. Linux: эфемерное окружение WebKitGTK; его создаёт этот
/// webview, а вкладки встают в него как «связанные» с ним (`related_view`).
pub struct Incognito {
    anchor: WebView,
}

#[cfg(target_os = "linux")]
thread_local! {
    /// Webview, с которым связаны вкладки инкогнито (см. [`Incognito`]).
    static RELATED: std::cell::RefCell<Option<webkit2gtk::WebView>> =
        const { std::cell::RefCell::new(None) };
}

impl Incognito {
    /// Открылось первое окно инкогнито.
    pub fn start(
        window: &Window,
        context: &mut WebContext,
        events: &EventLoopProxy<UserEvent>,
        look: Look,
    ) -> Result<Self> {
        let builder = WebViewBuilder::new_with_web_context(context)
            .with_incognito(true)
            .with_visible(false);
        #[cfg(windows)]
        let builder = wry::WebViewBuilderExtWindows::with_browser_extensions_enabled(builder, true);
        // Linux: окружение — его, а с ним и то, что wry ставит на окружение: папку
        // расширения веб-процесса (Referer) и загрузки (они в списке — инкогнито).
        let builder = super::identity::with_extension(builder);
        let builder = downloads::attach(styled(builder, look), events, true);
        let anchor =
            build_child(builder, window).context("не удалось открыть окружение инкогнито")?;
        // Старый WebView2 без InPrivate молча открыл бы обычное окружение: такое окно
        // инкогнито хуже, чем никакого.
        #[cfg(windows)]
        anyhow::ensure!(
            is_in_private(&anchor),
            "WebView2 не умеет InPrivate: обновите среду выполнения WebView2"
        );
        #[cfg(target_os = "linux")]
        {
            use wry::WebViewExtUnix;
            crate::net::apply_to(&anchor);
            super::identity::install(&anchor);
            RELATED.with(|r| *r.borrow_mut() = Some(anchor.webview()));
        }
        Ok(Self { anchor })
    }

    /// Закрылось окно, где лежит спрятанный webview: он переезжает в другое окно.
    pub fn reparent(&self, window: &Window) {
        if let Err(err) = reparent(&self.anchor, window) {
            eprintln!("окружение инкогнито не переехало в другое окно: {err}");
        }
    }
}

impl Drop for Incognito {
    fn drop(&mut self) {
        // WebView2 стирает данные InPrivate, когда закрылся последний его webview, но
        // не сразу: окно инкогнито, открытое тут же, могло бы застать старые cookies.
        // Поэтому стираем и сами.
        #[cfg(windows)]
        clear_private_data(&self.anchor);
        #[cfg(target_os = "linux")]
        RELATED.with(|r| r.borrow_mut().take());
    }
}

/// Профиль webview, если он InPrivate.
#[cfg(windows)]
fn private_profile(
    webview: &WebView,
) -> Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Profile> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_13;
    use windows_core::{BOOL, Interface};
    use wry::WebViewExtWindows;

    let mut on = BOOL::default();
    // SAFETY: ядро webview живое, вызов идёт в потоке интерфейса.
    let profile = unsafe {
        webview
            .webview()
            .cast::<ICoreWebView2_13>()
            .and_then(|core| core.Profile())
            .ok()?
    };
    // SAFETY: как выше.
    unsafe { profile.IsInPrivateModeEnabled(&mut on) }.ok()?;
    on.as_bool().then_some(profile)
}

#[cfg(windows)]
fn is_in_private(webview: &WebView) -> bool {
    private_profile(webview).is_some()
}

/// Стереть все данные сайтов профиля InPrivate. Обычный профиль не трогаем ни при каких
/// условиях: профиль проверен на InPrivate тут же, перед стиранием.
#[cfg(windows)]
fn clear_private_data(webview: &WebView) {
    use webview2_com::{
        ClearBrowsingDataCompletedHandler, Microsoft::Web::WebView2::Win32::ICoreWebView2Profile2,
    };
    use windows_core::Interface;

    let Some(profile) = private_profile(webview) else {
        return;
    };
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(|result| {
        if let Err(err) = result {
            eprintln!("данные инкогнито не стёрты: {err}");
        }
        Ok(())
    }));
    // SAFETY: профиль живой, вызов идёт в потоке интерфейса; обработчик COM держит сам.
    let result = unsafe {
        profile
            .cast::<ICoreWebView2Profile2>()
            .and_then(|profile| profile.ClearBrowsingDataAll(&handler))
    };
    if let Err(err) = result {
        eprintln!("данные инкогнито не стёрты: {err}");
    }
}

/// Вкладка инкогнито. Windows: контроллер InPrivate в общем окружении вкладок.
/// Linux: связанная с webview окружения инкогнито — без него вкладку не создаём, чтобы
/// страница по ошибке не открылась в обычном окружении.
fn incognito_tab(builder: WebViewBuilder<'_>) -> Result<WebViewBuilder<'_>> {
    let builder = builder.with_incognito(true);
    #[cfg(target_os = "linux")]
    let builder = {
        use wry::WebViewBuilderExtUnix;
        let Some(related) = RELATED.with(|r| r.borrow().clone()) else {
            anyhow::bail!("окружение инкогнито закрыто");
        };
        builder.with_related_view(related)
    };
    Ok(builder)
}

/// Дочерний webview поверх окна. На Windows и macOS — нативный child.
#[cfg(not(target_os = "linux"))]
pub fn build_child(builder: WebViewBuilder<'_>, window: &Window) -> wry::Result<WebView> {
    let webview = builder.build_as_child(window)?;
    #[cfg(windows)]
    text_scale_test(&webview);
    Ok(webview)
}

/// Масштаб отрисовки webview — ровно масштаб экрана окна (`scale`), без «Размера
/// текста» из специальных возможностей Windows. WebView2 сам умножает масштаб экрана
/// на размер текста, и при 120 % CSS-пиксель интерфейса становился в 1,2 раза крупнее
/// пикселя окна: страница, панель ИИ и окошко расширения, поставленные по раскладке
/// интерфейса, выходили в 1,2 раза меньше своего места и наезжали на закладки (#166).
/// За масштабом экрана WebView2 после этого не следит — при переезде окна на монитор
/// с другим масштабом его снова задаёт `App::on_resize`.
#[cfg(windows)]
pub fn pin_scale(webview: &WebView, scale: f64) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller3;
    use windows_core::Interface;
    use wry::WebViewExtWindows;
    if !(scale.is_finite() && scale > 0.0) {
        return;
    }
    let Ok(controller) = webview.controller().cast::<ICoreWebView2Controller3>() else {
        return;
    };
    // SAFETY: контроллер принадлежит живому webview, указатели — на локальные переменные.
    unsafe {
        // Иначе размер текста, сменённый при открытом Axiom, вернул бы ошибку.
        let mut detect = windows_core::BOOL(0);
        if controller
            .ShouldDetectMonitorScaleChanges(&mut detect)
            .is_err()
            || detect.as_bool()
        {
            let _ = controller.SetShouldDetectMonitorScaleChanges(false);
        }
        let mut now = 0.0;
        if controller.RasterizationScale(&mut now).is_ok() && now == scale {
            return;
        }
        if let Err(err) = controller.SetRasterizationScale(scale) {
            eprintln!("масштаб отрисовки {scale} не задан: {err}");
        }
    }
}

#[cfg(not(windows))]
pub fn pin_scale(_webview: &WebView, _scale: f64) {}

/// Тест #166 без смены настроек Windows: отладочная сборка с `AXIOM_TEXT_SCALE=1.2`
/// рисует каждый новый webview так, как WebView2 при «Размере текста» 120 % — масштаб
/// отрисовки умножен на 1,2.
#[cfg(windows)]
fn text_scale_test(webview: &WebView) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller3;
    use windows_core::Interface;
    use wry::WebViewExtWindows;
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(text) = std::env::var("AXIOM_TEXT_SCALE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| (0.5..=3.0).contains(v))
    else {
        return;
    };
    let Ok(controller) = webview.controller().cast::<ICoreWebView2Controller3>() else {
        return;
    };
    // SAFETY: контроллер принадлежит живому webview, указатель — на локальную переменную.
    unsafe {
        let mut scale = 0.0;
        if controller.RasterizationScale(&mut scale).is_ok() {
            let _ = controller.SetShouldDetectMonitorScaleChanges(false);
            let _ = controller.SetRasterizationScale(scale * text);
        }
    }
}

/// На Linux все webview окна живут в одном `gtk::Fixed`: так работают и X11, и Wayland.
/// Порядок добавления задаёт порядок слоёв: интерфейс снизу, вкладки и ИИ поверх.
#[cfg(target_os = "linux")]
pub fn build_child(builder: WebViewBuilder<'_>, window: &Window) -> wry::Result<WebView> {
    use wry::WebViewBuilderExtUnix;
    let fixed = gtk_container(window);
    builder.build_gtk(&fixed)
}

/// Переносит webview в другое окно браузера (вкладку вытянули в новое окно): страница
/// живёт дальше, ничего не перезагружается. Место и видимость задаёт вызывающий.
pub fn reparent(webview: &WebView, window: &Window) -> wry::Result<()> {
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        use wry::WebViewExtWindows;
        webview.reparent(window.hwnd())
    }
    #[cfg(target_os = "linux")]
    {
        use wry::WebViewExtUnix;
        webview.reparent(&gtk_container(window))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (webview, window);
        Err(wry::Error::UnsupportedWindowHandle)
    }
}

/// `gtk::Fixed` каждого окна браузера.
#[cfg(target_os = "linux")]
type Containers = Vec<(gtk::glib::WeakRef<gtk::ApplicationWindow>, gtk::Fixed)>;

#[cfg(target_os = "linux")]
type Tracked = Option<gtk::glib::WeakRef<gtk::ApplicationWindow>>;

#[cfg(target_os = "linux")]
thread_local! {
    static FIXED: std::cell::RefCell<Containers> = const { std::cell::RefCell::new(Vec::new()) };
    /// Окно, над которым следим за курсором (островок с видео, см. [`pointer`]).
    static POINTER_WINDOW: std::cell::RefCell<Tracked> = const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "linux")]
fn gtk_container(window: &Window) -> gtk::Fixed {
    use gtk::prelude::*;
    use tao::platform::unix::WindowExtUnix;

    let gtk_window = window.gtk_window();
    FIXED.with(|cell| {
        let mut list = cell.borrow_mut();
        list.retain(|(w, _)| w.upgrade().is_some());
        if let Some((_, fixed)) = list
            .iter()
            .find(|(w, _)| w.upgrade().as_ref() == Some(gtk_window))
        {
            return fixed.clone();
        }
        let fixed = gtk::Fixed::new();
        if let Some(vbox) = window.default_vbox() {
            vbox.pack_start(&fixed, true, true, 0);
        }
        // GtkFixed только что разложил детей по их стартовым размерам — возвращаем
        // каждому webview его место (см. `gtk_place`).
        fixed.connect_size_allocate(gtk_place::relayout);
        fixed.show_all();
        list.push((gtk_window.downgrade(), fixed.clone()));
        fixed
    })
}

/// Курсор для [`pointer`] — над этим окном (окно островка с видео).
#[cfg(target_os = "linux")]
pub fn track_pointer_in(window: &Window) {
    use gtk::prelude::*;
    use tao::platform::unix::WindowExtUnix;
    let weak = window.gtk_window().downgrade();
    POINTER_WINDOW.with(|cell| *cell.borrow_mut() = Some(weak));
}

#[cfg(not(target_os = "linux"))]
pub fn track_pointer_in(_window: &Window) {}

/// Ставит webview на место: прямоугольник в логических пикселях окна.
pub fn set_bounds(webview: &WebView, rect: Rect) {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use wry::WebViewExtUnix;
        let widget = webview.webview().upcast::<gtk::Widget>();
        let scale = f64::from(widget.scale_factor());
        let (x, y) = rect.position.to_logical::<i32>(scale).into();
        let (w, h) = rect.size.to_logical::<i32>(scale).into();
        gtk_place::remember(&widget, gtk_place::Place::At(x, y, w, h));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = webview.set_bounds(rect);
    }
}

/// Как [`set_bounds`], но webview может свисать за правый и нижний край окна (там его
/// просто не видно): островок с видео ставит вкладку её же размера левым верхним углом
/// под чёлку, и сайт не перестраивает страницу. На Linux размер всё равно не больше окна.
pub fn set_bounds_hanging(webview: &WebView, rect: Rect) {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use wry::WebViewExtUnix;
        let widget = webview.webview().upcast::<gtk::Widget>();
        let scale = f64::from(widget.scale_factor());
        let (x, y) = rect.position.to_logical::<i32>(scale).into();
        let (w, h) = rect.size.to_logical::<i32>(scale).into();
        gtk_place::remember(&widget, gtk_place::Place::Hang(x, y, w, h));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = webview.set_bounds(rect);
    }
}

/// Для журнала тестов: где webview на деле — место GTK, окно GDK и видим ли он.
#[cfg(target_os = "linux")]
pub fn geometry(webview: &WebView) -> String {
    use gtk::prelude::*;
    use wry::WebViewExtUnix;
    let widget = webview.webview().upcast::<gtk::Widget>();
    let a = widget.allocation();
    let window = widget
        .has_window()
        .then(|| widget.window())
        .flatten()
        .map(|w| {
            let (x, y) = w.position();
            format!(
                "gdk {}x{} at {x},{y} native={}",
                w.width(),
                w.height(),
                w.has_native()
            )
        })
        .unwrap_or_else(|| "gdk none".into());
    format!(
        "alloc {}x{} at {},{} visible={} mapped={} {window}",
        a.width(),
        a.height(),
        a.x(),
        a.y(),
        widget.is_visible(),
        widget.is_mapped()
    )
}

/// Поднимает webview над остальными (остров с видео — над страницей и интерфейсом).
pub fn raise(webview: &WebView) {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use wry::WebViewExtUnix;
        // У webview WebKitGTK своё окно GDK: его место в стопке — порядок рисования и
        // того, кто ловит мышь.
        let widget = webview.webview().upcast::<gtk::Widget>();
        if widget.has_window()
            && let Some(window) = widget.window()
        {
            window.raise();
        }
    }
    #[cfg(not(target_os = "linux"))]
    set_behind(webview, false);
}

/// Где курсор: логические px от угла окна, как у интерфейса; `None` — курсор не над
/// окном браузера. На Wayland координат экрана нет, но где курсор над своим окном, GDK
/// знает всегда.
#[cfg(target_os = "linux")]
pub fn pointer() -> Option<(f64, f64)> {
    use gtk::prelude::*;
    let tracked = POINTER_WINDOW.with(|c| c.borrow().as_ref().and_then(|w| w.upgrade()));
    let fixed = FIXED.with(|c| {
        let list = c.borrow();
        list.iter()
            .find(|(w, _)| tracked.is_some() && w.upgrade() == tracked)
            .or_else(|| list.first())
            .map(|(_, fixed)| fixed.clone())
    })?;
    let window = fixed.window()?;
    let pointer = window.display().default_seat()?.pointer()?;
    // Курсор ушёл с окна: на Wayland у указателя больше нет нашего окна, на X11 под
    // курсором чужое.
    pointer.window_at_position().0?;
    let (_, x, y, _) = window.device_position_double(&pointer);
    // У GtkFixed нет своего окна: его угол — в окне родителя.
    let a = fixed.allocation();
    Some((x - f64::from(a.x()), y - f64::from(a.y())))
}

/// Интерфейс на всё окно. На Linux он просто растягивается вместе с контейнером:
/// размер окна от tao в момент `Resized` бывает ещё старым.
pub fn fill_window(webview: &WebView, rect: Rect) {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use wry::WebViewExtUnix;
        let _ = rect;
        let widget = webview.webview().upcast::<gtk::Widget>();
        gtk_place::remember(&widget, gtk_place::Place::Fill);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = webview.set_bounds(rect);
    }
}

/// Где держать webview (x, y, ширина, высота), пока окно меняет размер, а интерфейс
/// ещё не прислал новую раскладку: `base` — размер контейнера, для которого место
/// посчитано, `now` — нынешний. Отступы справа и снизу сохраняются, так что страница
/// тянется вместе с окном и не оставляет тёмной полосы; узкая панель у правого края
/// (ИИ) едет за краем. Точную раскладку чуть позже пришлёт интерфейс.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn follow(rect: (i32, i32, i32, i32), base: (i32, i32), now: (i32, i32)) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = rect;
    let ((bw, bh), (nw, nh)) = (base, now);
    if base == now || bw <= 0 || bh <= 0 {
        return rect;
    }
    let right = bw - (x + w);
    let bottom = bh - (y + h);
    let (x, w) = if right == 0 && x > 0 && w * 2 < bw {
        (nw - w, w)
    } else if right >= 0 {
        (x, nw - x - right)
    } else {
        (x, w)
    };
    let h = if bottom >= 0 { nh - y - bottom } else { h };
    (x.max(0), y, w.max(1), h.max(1))
}

/// Место webview внутри контейнера `size` (x, y, ширина, высота): угол — в контейнере,
/// размер — не меньше 1×1 и не дальше его края. Webview за краем окна не виден, а
/// отрицательный угол или размер больше окна GTK отдал бы окну GDK, а WebKitGTK —
/// буферу кадра (огромный буфер видеокарта может и не выделить).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn fit(rect: (i32, i32, i32, i32), size: (i32, i32)) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = rect;
    let (cw, ch) = (size.0.max(1), size.1.max(1));
    let (x, y) = (x.clamp(0, cw - 1), y.clamp(0, ch - 1));
    (x, y, w.clamp(1, cw - x), h.clamp(1, ch - y))
}

/// Как [`fit`], но размер ограничен только размером контейнера: webview может свисать за
/// его правый и нижний край (остров с видео, см. [`set_bounds_hanging`]). Буфер кадра
/// WebKitGTK от этого не больше окна.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn hang(rect: (i32, i32, i32, i32), size: (i32, i32)) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = rect;
    let (cw, ch) = (size.0.max(1), size.1.max(1));
    let (x, y) = (x.clamp(0, cw - 1), y.clamp(0, ch - 1));
    (x, y, w.clamp(1, cw), h.clamp(1, ch))
}

/// Linux: места webview в общем `gtk::Fixed`.
///
/// `set_bounds` у wry для webview в GtkFixed только разово вызывает `size_allocate`,
/// а запрошенный размер и позиция остаются стартовыми. При любой перекладке GTK
/// (оконный менеджер подогнал окно под плитку, развернул его, показалась вкладка)
/// GtkFixed возвращает детей к стартовым размерам: интерфейс застревал в углу окна.
/// Здесь каждый webview помнит своё место и получает его после каждой перекладки,
/// а запрошенный размер сброшен до 1×1, чтобы не мешать окну уменьшаться. Если окно
/// с тех пор поменяло размер, место подстраивается под него сразу ([`follow`]), не
/// дожидаясь интерфейса: иначе при перетаскивании окна в плиточном менеджере
/// (Hyprland) страница отставала и мигала тёмной полосой.
#[cfg(target_os = "linux")]
mod gtk_place {
    use gtk::{glib, prelude::*};
    use std::cell::RefCell;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Place {
        /// На весь контейнер (интерфейс).
        Fill,
        /// x, y, ширина, высота в логических пикселях от угла контейнера.
        At(i32, i32, i32, i32),
        /// То же, но может свисать за правый и нижний край (остров с видео); за окном
        /// не тянется — его место пришлёт заново `redock_mini`.
        Hang(i32, i32, i32, i32),
    }

    /// Место webview и размер контейнера, для которого оно посчитано.
    type Entry = (glib::WeakRef<gtk::Widget>, Place, Option<(i32, i32)>);
    /// То же с живым виджетом — на время одной перекладки.
    type Placed = (gtk::Widget, Place, Option<(i32, i32)>);

    thread_local! {
        static PLACES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    }

    pub fn remember(widget: &gtk::Widget, place: Place) {
        let parent = widget.parent().map(|p| p.allocation());
        let base = parent.as_ref().map(|a| (a.width(), a.height()));
        PLACES.with(|p| {
            let mut p = p.borrow_mut();
            p.retain(|(w, _, _)| w.upgrade().is_some_and(|w| &w != widget));
            p.push((widget.downgrade(), place, base));
        });
        widget.set_size_request(1, 1);
        if let Some(parent) = parent {
            allocate(widget, place, base, &parent);
        }
    }

    /// Перекладка контейнера `fixed` (окна): места его webview.
    pub fn relayout(fixed: &gtk::Fixed, parent: &gtk::Allocation) {
        let fixed = fixed.upcast_ref::<gtk::Widget>();
        // Сначала список, потом размещение: size_allocate не должен застать занятый RefCell.
        let items: Vec<Placed> = PLACES.with(|p| {
            let mut p = p.borrow_mut();
            p.retain(|(w, _, _)| w.upgrade().is_some());
            p.iter()
                .filter_map(|(w, place, base)| w.upgrade().map(|w| (w, *place, *base)))
                .filter(|(w, _, _)| w.parent().as_ref() == Some(fixed))
                .collect()
        });
        for (widget, place, base) in items {
            allocate(&widget, place, base, parent);
        }
    }

    fn allocate(
        widget: &gtk::Widget,
        place: Place,
        base: Option<(i32, i32)>,
        parent: &gtk::Allocation,
    ) {
        if !widget.is_visible() {
            return;
        }
        let now = (parent.width(), parent.height());
        let (x, y, w, h) = match place {
            Place::Fill => (0, 0, now.0, now.1),
            Place::At(x, y, w, h) => super::fit(
                base.map_or((x, y, w, h), |base| super::follow((x, y, w, h), base, now)),
                now,
            ),
            Place::Hang(x, y, w, h) => super::hang((x, y, w, h), now),
        };
        // У GtkFixed нет своего окна: координаты детей — от угла родительского окна.
        let rect = gtk::Allocation::new(parent.x() + x, parent.y() + y, w, h);
        widget.size_allocate(&rect);
    }
}

/// Просыпающаяся страница на Windows не прячется, а уходит под окно интерфейса:
/// WebView2 считает её видимой, поэтому она грузится и рисуется без притормаживания,
/// а человек видит заглушку интерфейса. На Linux её просто прячем.
pub const WAKES_BEHIND: bool = cfg!(windows);

/// Уводит webview под окно интерфейса (`behind`) или возвращает поверх него.
#[cfg(windows)]
pub fn set_behind(webview: &WebView, behind: bool) {
    use windows::Win32::Foundation::HWND;
    use wry::WebViewExtWindows;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowPos(
            hwnd: HWND,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }
    const HWND_TOP: isize = 0;
    const HWND_BOTTOM: isize = 1;
    // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOOWNERZORDER
    const FLAGS: u32 = 0x0001 | 0x0002 | 0x0010 | 0x0200;
    let mut hwnd = HWND::default();
    // SAFETY: контроллер принадлежит живому webview; его родитель — окно-контейнер wry
    // внутри нашего окна, указатель на локальную переменную.
    unsafe {
        if webview.controller().ParentWindow(&mut hwnd).is_ok() && !hwnd.is_invalid() {
            let after = if behind { HWND_BOTTOM } else { HWND_TOP };
            SetWindowPos(hwnd, after, 0, 0, 0, 0, FLAGS);
        }
    }
}

#[cfg(not(windows))]
pub fn set_behind(_webview: &WebView, _behind: bool) {}

/// Webview закрытой вкладки, который держим только ради идущей загрузки:
/// его никто не увидит, поэтому память — в экономный режим.
#[cfg(windows)]
pub fn set_low_memory(webview: &WebView) {
    use wry::{MemoryUsageLevel, WebViewExtWindows};
    let _ = webview.set_memory_usage_level(MemoryUsageLevel::Low);
}

#[cfg(not(windows))]
pub fn set_low_memory(_webview: &WebView) {}

/// Звук держит вкладку от усыпления только на Windows (см. [`is_playing_audio`]);
/// в WebKitGTK усыпление на звук не смотрит (см. `volume::ZERO_IS_MUTE`).
pub const AUDIO_KEEPS_AWAKE: bool = cfg!(windows);

/// Вкладка ушла в фон (`true`) или снова на экране (`false`). Windows: фоновой
/// WebView2 держит память в экономном режиме — сбрасывает кэши и отдаёт системе что
/// может, а страница и звук работают дальше. Так советует сама Microsoft для
/// невидимых webview; на экране — снова обычный режим.
#[cfg(windows)]
pub fn set_background(webview: &WebView, background: bool) {
    use wry::{MemoryUsageLevel, WebViewExtWindows};
    // Отладка: сравнить память и плавность возврата без экономного режима.
    #[cfg(debug_assertions)]
    if background && std::env::var_os("AXIOM_NO_BG_LOW").is_some() {
        return;
    }
    let level = if background {
        MemoryUsageLevel::Low
    } else {
        MemoryUsageLevel::Normal
    };
    let _ = webview.set_memory_usage_level(level);
}

#[cfg(not(windows))]
pub fn set_background(_webview: &WebView, _background: bool) {}

/// Linux: этот webview рисует процессор, без ускорения видеокартой. Только для
/// интерфейса (настройка `ui_cpu`): страницы с видео без ускорения тормозят.
#[cfg(target_os = "linux")]
pub fn render_on_cpu(webview: &WebView) {
    use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
    use wry::WebViewExtUnix;
    if let Some(settings) = webview.webview().settings() {
        settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
    }
}

// Движок сам выбирает и декодирует значок, в том числе с CDN и из data:.
#[cfg(windows)]
pub fn watch_icons(view: &WebView, id: TabId, events: EventLoopProxy<UserEvent>) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use webview2_com::{
        FaviconChangedEventHandler, GetFaviconCompletedHandler,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, ICoreWebView2_15,
        },
        take_pwstr,
    };
    use windows_core::{Interface, PWSTR};
    use wry::WebViewExtWindows;
    let Ok(core) = view.webview().cast::<ICoreWebView2_15>() else {
        return;
    };
    let changed = FaviconChangedEventHandler::create(Box::new(move |sender, _| {
        let Some(sender) = sender else { return Ok(()) };
        let mut raw = PWSTR::null();
        // SAFETY: Source возвращает выделенную COM строку, take_pwstr освобождает её.
        unsafe { sender.Source(&mut raw)? };
        let url = take_pwstr(raw);
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Ok(());
        }
        let events = events.clone();
        let done = GetFaviconCompletedHandler::create(Box::new(move |status, stream| {
            if status.is_err() {
                return Ok(());
            }
            let Some(stream) = stream else { return Ok(()) };
            let mut buf = vec![0u8; 65537];
            let mut n = 0;
            // SAFETY: буфер вмещает запрошенное число байт и жив до конца Read.
            unsafe { stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut n)) }.ok()?;
            buf.truncate(n as usize);
            if buf.len() <= 65536 && buf.starts_with(b"\x89PNG\r\n\x1a\n") {
                let _ = events.send_event(UserEvent::SiteIcon(id, url, STANDARD.encode(buf)));
            }
            Ok(())
        }));
        // SAFETY: оба COM объекта живы в потоке интерфейса.
        unsafe {
            sender
                .cast::<ICoreWebView2_15>()?
                .GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &done)
        }
    }));
    // SAFETY: подписка живёт вместе с webview, замыкание не удерживает сам webview.
    let _ = unsafe { core.add_FaviconChanged(&changed, &mut 0) };
}

/// Вкладку, которая играет звук, не усыпляем (музыка, звонки).
#[cfg(windows)]
pub fn is_playing_audio(webview: &WebView) -> bool {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
    use windows_core::{BOOL, Interface};
    use wry::WebViewExtWindows;
    let Ok(core) = webview.webview().cast::<ICoreWebView2_8>() else {
        return false;
    };
    let mut playing = BOOL::default();
    // SAFETY: core — живой COM-объект, указатель на локальную переменную.
    unsafe { core.IsDocumentPlayingAudio(&mut playing) }.is_ok() && playing.as_bool()
}

#[cfg(not(windows))]
pub fn is_playing_audio(_webview: &WebView) -> bool {
    false
}

#[cfg(test)]
mod args_tests {
    use super::browser_args;

    #[test]
    fn feature_lists_go_in_one_switch_each() {
        // Chromium читает только последний `--enable-features` / `--disable-features`:
        // второй такой аргумент молча отменил бы первый.
        let args = browser_args(true);
        assert_eq!(args.matches("--disable-features=").count(), 1);
        assert_eq!(args.matches("--enable-features=").count(), 1);
        assert!(args.contains("msSmartScreenProtection"));
        // Без регистрации в диспетчере задач строки движка теряют значок Axiom (#145).
        assert!(!args.contains("msWindowsTaskManager"));
        assert!(args.contains("--enable-features=WebContentsForceDark"));
        assert!(!browser_args(false).contains("--enable-features="));
    }

    #[test]
    fn one_process_per_site() {
        assert!(
            browser_args(false)
                .split(' ')
                .any(|arg| arg == "--process-per-site")
        );
    }
}

#[cfg(test)]
mod follow_tests {
    use super::{fit, follow, hang};

    #[test]
    fn island_tab_hangs_past_the_edge_but_not_bigger_than_the_window() {
        // Вкладка своего размера, угол под чёлкой — свисает за правый край как есть.
        assert_eq!(
            hang((600, 30, 1000, 680), (1000, 720)),
            (600, 30, 1000, 680)
        );
        // Больше окна не бывает (буфер кадра), угол — в окне.
        assert_eq!(hang((-20, -5, 9000, 90000), (1000, 720)), (0, 0, 1000, 720));
        assert_eq!(hang((10, 10, 0, -1), (0, 0)), (0, 0, 1, 1));
    }

    #[test]
    fn place_stays_inside_the_container() {
        // Внутри — как есть.
        assert_eq!(fit((240, 80, 760, 640), (1000, 720)), (240, 80, 760, 640));
        // Шире и ниже окна — до его края.
        assert_eq!(
            fit((240, 80, 9000, 90000), (1000, 720)),
            (240, 80, 760, 640)
        );
        // Отрицательный угол — в угол окна, нулевой и отрицательный размер — 1×1.
        assert_eq!(fit((-50, -5, 0, -10), (1000, 720)), (0, 0, 1, 1));
        // Угол за краем окна — у края, 1×1.
        assert_eq!(fit((5000, 900, 300, 300), (1000, 720)), (999, 719, 1, 1));
        // Контейнер ещё не разложен (0×0) — 1×1 в углу, без паники.
        assert_eq!(fit((10, 10, 100, 100), (0, 0)), (0, 0, 1, 1));
        assert_eq!(fit((10, 10, 100, 100), (-3, -3)), (0, 0, 1, 1));
    }

    #[test]
    fn page_stretches_and_panel_rides_the_edge() {
        // Страница от сайдбара до правого края, окно стало шире.
        assert_eq!(
            follow((240, 80, 760, 640), (1000, 720), (1200, 800)),
            (240, 80, 960, 720)
        );
        // Страница рядом с панелью ИИ: отступ справа (ширина панели) сохраняется.
        assert_eq!(
            follow((240, 80, 400, 640), (1000, 720), (1200, 720)),
            (240, 80, 600, 640)
        );
        // Узкая панель у правого края едет за краем, ширина та же.
        assert_eq!(
            follow((640, 80, 360, 640), (1000, 720), (1200, 720)),
            (840, 80, 360, 640)
        );
        // Размер не менялся — как есть.
        assert_eq!(follow((1, 2, 3, 4), (10, 10), (10, 10)), (1, 2, 3, 4));
        // Окно сжалось почти в ноль — не меньше 1×1.
        assert_eq!(
            follow((240, 80, 760, 640), (1000, 720), (100, 50)),
            (240, 80, 1, 1)
        );
    }
}
