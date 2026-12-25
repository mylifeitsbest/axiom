//! Прокси для всех вкладок и панели ИИ — кнопкой на панели: бесплатный WARP
//! от Cloudflare, который Axiom ставит и держит сам (см. [`warp`]).
//!
//! Первое нажатие: человек соглашается с условиями Cloudflare в окошке кнопки,
//! Axiom скачивает `usque`, регистрирует WARP и один раз перезапускается. Дальше
//! кнопка включает и выключает прокси сразу: движок ходит через свой релей на
//! 127.0.0.1 (см. [`relay`]), а тот ведёт соединения напрямую или в WARP.
//!
//! До установки WARP или выбора своего прокси сетью управляет сам движок.
//! То же при выключенном щите и заданном в Windows прокси или PAC.
//! WebView2 получает настройки прокси при запуске. Смена системного режима
//! на релей Axiom и обратно требует перезапуска.
//!
//! Вместо WARP можно выбрать свой прокси («Настройки → Прокси»): например, свой
//! `usque socks` на `socks5://127.0.0.1:18080`. Кнопка включает и выключает его так же.
//! `AXIOM_PROXY=socks5://…` подставляет свой прокси на один запуск — для проверок.
//!
//! Локальная сеть и сам компьютер (`localhost`, 192.168.…, 10.…) идут мимо прокси,
//! как у WARP: роутер и домашний сервер открываются и с включённым прокси.

pub mod address;
pub mod dpi;
mod peer;
pub mod relay;
mod system_proxy;
pub mod warp;

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use tao::event_loop::EventLoopProxy;

pub use relay::Health;
use relay::{Relay, Route, Upstream};
pub use warp::{Step, Tunnel};

use crate::events::UserEvent;

/// Адрес релея движка. При `None` сетью управляет сам движок.
/// Задаётся один раз, до первого webview: у всех webview профиля он обязан
/// совпадать (WebView2 не создаст webview с другим `--proxy-server`).
static ENGINE: OnceLock<Option<SocketAddr>> = OnceLock::new();

/// Релей, через который ходит движок (SOCKS5), — для аргументов WebView2 и WebKitGTK.
pub fn engine_proxy() -> Option<SocketAddr> {
    ENGINE.get().copied().flatten()
}

/// Загрузки Axiom (расширения из магазинов) и вопросы помощника к ИИ идут той же
/// дорогой, что и вкладки:
/// через релей движка, а он — напрямую или в WARP/свой прокси, как сейчас стоит
/// кнопка. Иначе страница магазина открывается через WARP, а сам пакет curl
/// пытается взять напрямую — и там, где магазин доступен только через прокси,
/// «Установить в Axiom» не работает. `socks5h`: имя сайта разрешает релей, как
/// у вкладок. Релея нет — curl идёт напрямую, как раньше.
pub fn route_curl(cmd: &mut std::process::Command) {
    if let Some(relay) = engine_proxy() {
        cmd.arg("--proxy").arg(format!("socks5h://{relay}"));
    }
}

/// Мимо прокси: сам компьютер и локальные сети (как в WARP), включая CGNAT
/// (Tailscale). Chromium и GLib понимают одинаковую запись.
const BYPASS: &[&str] = &[
    "localhost",
    "*.localhost",
    "*.local",
    "127.0.0.0/8",
    "::1",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "169.254.0.0/16",
    "100.64.0.0/10",
    "fc00::/7",
    "fe80::/10",
];

/// Аргументы WebView2 для прокси движка: релей и обход локальной сети.
/// `<local>` — имена без точки (`router`, `nas`).
pub fn browser_args() -> Option<String> {
    let relay = engine_proxy()?;
    Some(format!(
        "--proxy-server=socks5://{relay} --proxy-bypass-list=<local>;{}",
        BYPASS.join(";")
    ))
}

/// WebKitGTK: прокси ставится на окружение один раз, для всех его webview, — через
/// первый webview (интерфейс), до первой вкладки. wry умеет только без списка
/// исключений, а без него и localhost ушёл бы в прокси.
#[cfg(target_os = "linux")]
pub fn apply_to(webview: &wry::WebView) {
    use webkit2gtk::{
        NetworkProxyMode, NetworkProxySettings, WebContextExt as _, WebViewExt as _,
        WebsiteDataManagerExt as _,
    };
    use wry::WebViewExtUnix as _;
    let Some(relay) = engine_proxy() else { return };
    let uri = format!("socks5://{relay}");
    let Some(context) = webview.webview().context() else {
        return;
    };
    if let Some(manager) = context.website_data_manager() {
        let mut settings = NetworkProxySettings::new(Some(uri.as_str()), BYPASS);
        manager.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut settings));
    }
}

/// События WARP из фоновых потоков.
#[derive(Debug)]
pub enum WarpEvent {
    Step(Step),
    Installed(Result<(), String>),
    /// Туннель запуска `run` подключился или отвалился.
    Tunnel {
        run: u64,
        tunnel: Tunnel,
    },
}

/// Через что идут вкладки, когда прокси включён («Настройки → Прокси»).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Встроенный WARP (и он же, если в файле настроек непонятное значение).
    #[default]
    Warp,
    /// Свой прокси по адресу.
    Custom,
}

/// Выбор из настроек.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub mode: Mode,
    /// Адрес своего прокси (проверенный).
    pub custom: String,
    /// IPv6 внутри туннеля WARP.
    pub ipv6: bool,
    /// Домены, которые идут напрямую, мимо прокси.
    pub bypass: Vec<String>,
}

/// Откуда прокси.
enum Source {
    /// WARP ещё не поставлен: первое нажатие кнопки его ставит.
    Absent,
    /// Выбран свой прокси, но адреса нет.
    Unset,
    /// Свой WARP.
    Warp,
    /// Свой прокси: из настроек или из `AXIOM_PROXY` (`env`, на этот запуск).
    Custom {
        addr: String,
        route: Route,
        env: bool,
    },
}

impl Source {
    /// Нужен ли движку релей.
    fn relayed(&self) -> bool {
        matches!(self, Self::Warp | Self::Custom { .. })
    }
}

/// Что сделали с новым выбором в настройках.
#[derive(Debug, PartialEq, Eq)]
pub enum Reconf {
    Applied,
    /// Новое состояние щита после смены сетевого режима движка.
    Restart(bool),
}

/// Установка WARP.
enum Setup {
    Idle,
    Running(Step),
    /// Нажали «Отменить»: ждём, пока поток установки уберёт за собой.
    Stopping,
    Failed(String),
}

/// Что делать после нажатия кнопки.
#[derive(Debug, PartialEq, Eq)]
pub enum Toggle {
    Changed,
    Same,
    /// WARP ещё не поставлен — окошко кнопки предложит поставить.
    NeedsSetup,
    /// Для смены маршрута нужен новый запуск движка.
    NeedsRestart,
}

/// Что делать после события WARP.
#[derive(Debug, PartialEq, Eq)]
pub enum After {
    Nothing,
    /// Только обновить кнопку.
    Show,
    /// WARP поставлен и сразу включён.
    Ready,
    /// WARP поставлен, но движок запущен без релея: Axiom перезапускается.
    Restart,
    /// Туннель отвалился, хотя работал.
    Lost,
}

/// Прокси вкладок: откуда он, включён ли, релей движка и запущенный WARP.
pub struct TabProxy {
    root: PathBuf,
    events: EventLoopProxy<UserEvent>,
    relay: Option<Relay>,
    source: Source,
    on: bool,
    sidecar: Option<warp::Sidecar>,
    /// Номер запуска `usque`: события прежних запусков не считаются.
    run: u64,
    tunnel: Tunnel,
    setup: Setup,
    /// «Отменить» в окошке: поток установки видит флаг и выходит.
    cancel: Arc<AtomicBool>,
    /// WARP поставлен, Axiom вот-вот перезапустится.
    restarting: bool,
    /// В Windows появился системный прокси, пока релей работал напрямую.
    system_pending: bool,
    /// IPv6 внутри туннеля WARP.
    ipv6: bool,
}

/// Состояние для кнопки и её окошка.
#[derive(Debug, Serialize)]
pub struct View<'a> {
    /// Прокси настроен. Для перехода с системного режима нужен перезапуск.
    pub ready: bool,
    pub on: bool,
    /// `absent`, `installing`, `failed`, `restarting`, `restart`, `off`, `connecting`,
    /// `system`, `system_pending`, `up` или `down`.
    pub state: &'static str,
    /// Шаг установки: `download`, `search`, `register` или `cancel` (отменяют).
    pub step: Option<&'static str>,
    /// Что пошло не так при установке.
    pub error: Option<&'a str>,
    /// `warp` или `custom`.
    pub kind: &'static str,
    /// Адрес своего прокси.
    pub addr: &'a str,
    /// Свой прокси задан переменной `AXIOM_PROXY`: настройки на этот запуск не действуют.
    pub env: bool,
    /// Под эту систему есть WARP.
    pub supported: bool,
}

fn send(events: &EventLoopProxy<UserEvent>, event: WarpEvent) {
    let _ = events.send_event(UserEvent::Warp(event));
}

impl TabProxy {
    /// До первого webview: решает, с каким прокси запустится движок.
    pub fn start(
        root: &Path,
        saved_on: bool,
        choice: &Choice,
        events: &EventLoopProxy<UserEvent>,
    ) -> Self {
        let env = std::env::var("AXIOM_PROXY")
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| match address::parse(&raw) {
                Ok(Some(route)) => Some(Source::Custom {
                    addr: raw,
                    route,
                    env: true,
                }),
                _ => {
                    eprintln!("AXIOM_PROXY не подошёл ({raw}) — берём настройки");
                    None
                }
            });
        let (source, on) = match env {
            Some(env) => (env, true),
            None => {
                let source = Self::source_for(root, choice);
                let on = saved_on && source.relayed();
                (source, on)
            }
        };
        let system = !on && source.relayed() && system_proxy::configured();
        let relay = if system_proxy::use_relay(source.relayed(), on, system) {
            let events = Mutex::new(events.clone());
            let notify = move |health| {
                let events = events.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = events.send_event(UserEvent::Proxy(health));
            };
            match Relay::start(Route::Direct, notify) {
                Ok(relay) => {
                    relay.set_bypass(choice.bypass.clone());
                    Some(relay)
                }
                Err(err) => {
                    eprintln!("прокси: релей не запустился, вкладки идут напрямую: {err}");
                    None
                }
            }
        } else {
            None
        };
        let _ = ENGINE.set(relay.as_ref().map(Relay::addr));
        let mut proxy = Self {
            root: root.to_path_buf(),
            events: events.clone(),
            relay,
            source,
            on,
            sidecar: None,
            run: 0,
            tunnel: Tunnel::Connecting,
            setup: Setup::Idle,
            cancel: Arc::new(AtomicBool::new(false)),
            restarting: false,
            system_pending: false,
            ipv6: choice.ipv6,
        };
        proxy.engage();
        proxy
    }

    fn source_for(root: &Path, choice: &Choice) -> Source {
        match choice.mode {
            Mode::Warp if warp::installed(root) => Source::Warp,
            Mode::Warp => Source::Absent,
            Mode::Custom => match address::parse(&choice.custom) {
                Ok(Some(route)) => Source::Custom {
                    addr: choice.custom.clone(),
                    route,
                    env: false,
                },
                _ => Source::Unset,
            },
        }
    }

    /// Новый выбор в «Настройки → Прокси». `on` — включён ли прокси по настройкам.
    pub fn reconfigure(&mut self, choice: &Choice, on: bool) -> Reconf {
        if matches!(self.source, Source::Custom { env: true, .. }) {
            if let Some(relay) = &self.relay {
                relay.set_bypass(choice.bypass.clone());
            }
            return Reconf::Applied;
        }
        let source = Self::source_for(&self.root, choice);
        let requested = on && source.relayed();
        if self.switch_needs_restart(requested) {
            return Reconf::Restart(requested);
        }
        if self.ipv6 != choice.ipv6 {
            self.ipv6 = choice.ipv6;
            // Запущенный WARP поднимется заново с новым IPv6.
            self.sidecar = None;
        }
        self.on = requested;
        self.source = source;
        if let Some(relay) = &self.relay {
            relay.set_bypass(choice.bypass.clone());
        }
        self.engage();
        Reconf::Applied
    }

    /// Трафик сейчас идёт через прокси.
    pub fn active(&self) -> bool {
        self.on && self.relay.is_some() && self.source.relayed()
    }

    /// Свой прокси (из настроек или `AXIOM_PROXY`).
    pub fn is_custom(&self) -> bool {
        matches!(self.source, Source::Custom { .. })
    }

    /// Прокси из `AXIOM_PROXY`: его «включён» не сохраняется.
    pub fn is_env(&self) -> bool {
        matches!(self.source, Source::Custom { env: true, .. })
    }

    /// Куда идут вкладки — для сообщений.
    pub fn target(&self) -> &str {
        match &self.source {
            Source::Custom { addr, .. } => addr,
            _ => "Cloudflare WARP",
        }
    }

    fn switch_needs_restart(&self, on: bool) -> bool {
        system_proxy::restart(
            self.relay.is_some(),
            self.active(),
            on,
            !on && self.active() && !self.is_env() && system_proxy::configured(),
        )
    }

    /// Автоматически закрывать окно при изменении настроек Windows нельзя.
    /// Подсказываем, если для применения системного прокси нужен новый запуск.
    pub fn refresh_system_proxy(&mut self) -> Option<bool> {
        let pending =
            self.relay.is_some() && !self.on && !self.is_env() && system_proxy::configured();
        if self.system_pending == pending {
            return None;
        }
        self.system_pending = pending;
        Some(pending)
    }

    pub fn mark_restarting(&mut self) {
        self.restarting = true;
    }

    /// Нажатие кнопки.
    pub fn set_on(&mut self, on: bool) -> Toggle {
        if self.restarting {
            return Toggle::Same;
        }
        // «Применить прокси Windows» повторно запрашивает выключенный щит.
        if !on && self.system_pending {
            self.refresh_system_proxy();
            if self.system_pending {
                return Toggle::NeedsRestart;
            }
        }
        if matches!(self.source, Source::Absent | Source::Unset) {
            return if on { Toggle::NeedsSetup } else { Toggle::Same };
        }
        if self.on == on {
            return Toggle::Same;
        }
        if self.switch_needs_restart(on) {
            return Toggle::NeedsRestart;
        }
        self.on = on;
        self.engage();
        Toggle::Changed
    }

    /// Ведёт релей туда, куда сейчас нужно, и держит WARP запущенным, только пока он нужен.
    fn engage(&mut self) {
        if self.on {
            self.system_pending = false;
        }
        let Some(relay) = &self.relay else { return };
        let route = match (&self.source, self.on) {
            (Source::Custom { route, .. }, true) => route.clone(),
            (Source::Warp, true) => {
                if self.sidecar.is_none() {
                    self.run += 1;
                    self.tunnel = Tunnel::Connecting;
                    let (events, run) = (Mutex::new(self.events.clone()), self.run);
                    let notify = move |tunnel| {
                        let events = events.lock().unwrap_or_else(PoisonError::into_inner);
                        send(&events, WarpEvent::Tunnel { run, tunnel });
                    };
                    match warp::Sidecar::start(&self.root, self.ipv6, notify) {
                        Ok(sidecar) => self.sidecar = Some(sidecar),
                        Err(err) => {
                            eprintln!("warp: не запустился: {err}");
                            self.tunnel = Tunnel::Down;
                        }
                    }
                }
                match &self.sidecar {
                    Some(sidecar) => Route::Socks5(sidecar.upstream()),
                    // Включено, но WARP не поднялся: соединения не идут никуда, а не мимо.
                    None => Route::Socks5(Upstream {
                        host: Ipv4Addr::LOCALHOST.to_string(),
                        port: 9,
                        auth: None,
                    }),
                }
            }
            _ => Route::Direct,
        };
        relay.set_route(route);
        if !self.on || !matches!(self.source, Source::Warp) {
            // Выключили — WARP останавливается: фоном в Cloudflare ничего не уходит.
            self.sidecar = None;
        }
        if self.on && self.is_custom() {
            relay.check();
        }
    }

    /// «Скопировать журнал WARP»: сводка и строки WARP из журнала.
    pub fn warp_log(&self) -> String {
        warp::log_text(&self.root, self.ipv6, self.view().state)
    }

    /// Журнал WARP для «Сообщить о проблеме»: если WARP включён сейчас, не поставился
    /// в этом запуске или его включали за последние дни. Иначе — `None`.
    pub fn warp_report(&self) -> Option<String> {
        let now = (matches!(self.source, Source::Warp) && self.on)
            || matches!(self.setup, Setup::Failed(_));
        warp::report_text(&self.root, self.ipv6, self.view().state, now)
    }

    /// Окошко кнопки: «Включить» — поставить WARP.
    pub fn begin_setup(&mut self) {
        if !matches!(self.source, Source::Absent)
            || matches!(self.setup, Setup::Running(_) | Setup::Stopping)
        {
            return;
        }
        if !warp::supported() {
            self.setup =
                Setup::Failed("WARP есть только для Windows и Linux на x64 и ARM64".into());
            return;
        }
        self.setup = Setup::Running(Step::Download);
        // У каждой установки свой флаг: отмена прежней не задевает новую.
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&self.cancel);
        let (root, events) = (self.root.clone(), self.events.clone());
        let spawned = std::thread::Builder::new()
            .name("axiom-warp-setup".into())
            .spawn(move || {
                let step = |step| send(&events, WarpEvent::Step(step));
                let result = warp::install(&root, &step, &cancel);
                match &result {
                    Err(err) if err == warp::CANCELLED => eprintln!("warp: установка отменена"),
                    Err(err) => eprintln!("warp: не поставлен: {err}"),
                    Ok(()) => {}
                }
                send(&events, WarpEvent::Installed(result));
            });
        if let Err(err) = spawned {
            self.setup = Setup::Failed(format!("не удалось начать: {err}"));
        }
    }

    /// Окошко кнопки: «Отменить» установку.
    pub fn cancel_setup(&mut self) {
        if matches!(self.setup, Setup::Running(_)) {
            self.cancel.store(true, Ordering::SeqCst);
            self.setup = Setup::Stopping;
        }
    }

    pub fn on_warp(&mut self, event: WarpEvent) -> After {
        match event {
            WarpEvent::Step(step) => {
                if matches!(self.setup, Setup::Running(_)) {
                    self.setup = Setup::Running(step);
                }
                After::Show
            }
            WarpEvent::Installed(Err(err)) => {
                // Отменили — окошко возвращается к «Включить WARP», без ошибки.
                self.setup = if err == warp::CANCELLED || matches!(self.setup, Setup::Stopping) {
                    Setup::Idle
                } else {
                    Setup::Failed(err)
                };
                After::Show
            }
            WarpEvent::Installed(Ok(())) => {
                self.setup = Setup::Idle;
                if !matches!(self.source, Source::Absent) {
                    return After::Show;
                }
                self.source = Source::Warp;
                self.on = true;
                if self.relay.is_none() {
                    self.restarting = true;
                    return After::Restart;
                }
                self.engage();
                After::Ready
            }
            WarpEvent::Tunnel { run, tunnel } => {
                if run != self.run || self.sidecar.is_none() {
                    return After::Nothing;
                }
                let was = std::mem::replace(&mut self.tunnel, tunnel);
                if was == Tunnel::Up && tunnel == Tunnel::Down {
                    After::Lost
                } else if was == tunnel {
                    After::Nothing
                } else {
                    After::Show
                }
            }
        }
    }

    pub fn view(&self) -> View<'_> {
        let health = self.relay.as_ref().map(Relay::health);
        let state = match (&self.source, &self.setup) {
            _ if self.restarting => "restarting",
            _ if !self.on && self.system_pending => "system_pending",
            (Source::Unset, _) => "unset",
            (Source::Absent, Setup::Running(_) | Setup::Stopping) => "installing",
            (Source::Absent, Setup::Failed(_)) => "failed",
            (Source::Absent, Setup::Idle) => "absent",
            _ if !self.on && self.relay.is_none() => "system",
            _ if self.relay.is_none() => "restart",
            _ if !self.on => "off",
            (Source::Custom { .. }, _) => match health {
                Some(Health::Up) => "up",
                Some(Health::Down) => "down",
                _ => "connecting",
            },
            _ => match (self.tunnel, health) {
                (Tunnel::Down, _) | (_, Some(Health::Down)) => "down",
                (Tunnel::Up, _) => "up",
                _ => "connecting",
            },
        };
        let (step, error) = match &self.setup {
            Setup::Running(Step::Download) => (Some("download"), None),
            Setup::Running(Step::Search) => (Some("search"), None),
            Setup::Running(Step::Register) => (Some("register"), None),
            Setup::Stopping => (Some("cancel"), None),
            Setup::Failed(err) => (None, Some(err.as_str())),
            Setup::Idle => (None, None),
        };
        let (kind, addr, env) = match &self.source {
            Source::Custom { addr, env, .. } => ("custom", addr.as_str(), *env),
            Source::Unset => ("custom", "", false),
            _ => ("warp", "", false),
        };
        View {
            ready: self.source.relayed() && (!self.on || self.relay.is_some()),
            on: self.on,
            state,
            step,
            error,
            kind,
            addr,
            env,
            supported: warp::supported() || self.is_custom(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bypass_list_is_one_token() {
        // В аргументах WebView2 список — одно слово: пробел разорвал бы его.
        assert!(BYPASS.iter().all(|h| !h.contains([' ', ';', '"'])));
    }
}
