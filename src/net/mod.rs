//! Прокси для всех вкладок и панели ИИ — кнопкой на панели: бесплатный WARP
//! от Cloudflare, который Axiom ставит и держит сам (см. [`warp`]).
//!
//! Первое нажатие: человек соглашается с условиями Cloudflare в окошке кнопки,
//! Axiom скачивает `usque`, регистрирует WARP и один раз перезапускается. Дальше
//! кнопка включает и выключает прокси сразу: движок ходит через свой релей на
//! 127.0.0.1 (см. [`relay`]), а тот ведёт соединения напрямую или в WARP.
//!
//! Релей поднимается, только если WARP уже поставлен: до первого нажатия движок
//! ходит напрямую, как раньше, и релея нет вовсе. Прокси движку WebView2 на ходу
//! не подсунуть — поэтому и нужен тот единственный перезапуск.
//!
//! `AXIOM_PROXY=socks5://…` подставляет вместо WARP свой прокси на один запуск —
//! для проверок и скриптов.
//!
//! Локальная сеть и сам компьютер (`localhost`, 192.168.…, 10.…) идут мимо прокси,
//! как у WARP: роутер и домашний сервер открываются и с включённым прокси.

pub mod address;
pub mod relay;
pub mod warp;

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
};

use serde::Serialize;
use tao::event_loop::EventLoopProxy;

pub use relay::Health;
use relay::{Relay, Route, Upstream};
pub use warp::{Step, Tunnel};

use crate::events::UserEvent;

/// Адрес релея, с которым запущен движок; `None` — движок ходит напрямую.
/// Задаётся один раз, до первого webview: у всех webview профиля он обязан
/// совпадать (WebView2 не создаст webview с другим `--proxy-server`).
static ENGINE: OnceLock<Option<SocketAddr>> = OnceLock::new();

/// Релей, через который ходит движок (SOCKS5), — для аргументов WebView2 и WebKitGTK.
pub fn engine_proxy() -> Option<SocketAddr> {
    ENGINE.get().copied().flatten()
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

/// Откуда прокси.
enum Source {
    /// WARP ещё не поставлен: первое нажатие кнопки его ставит.
    Absent,
    /// Свой WARP.
    Warp,
    /// `AXIOM_PROXY` — на этот запуск, вместо WARP.
    Custom { addr: String, route: Route },
}

/// Установка WARP.
enum Setup {
    Idle,
    Running(Step),
    Failed(String),
}

/// Что делать после нажатия кнопки.
#[derive(Debug, PartialEq, Eq)]
pub enum Toggle {
    Changed,
    Same,
    /// WARP ещё не поставлен — окошко кнопки предложит поставить.
    NeedsSetup,
    /// Релей не поднялся при запуске — поможет только перезапуск.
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
    /// WARP поставлен, Axiom вот-вот перезапустится.
    restarting: bool,
}

/// Состояние для кнопки и её окошка.
#[derive(Debug, Serialize)]
pub struct View<'a> {
    /// Прокси готов: кнопка просто включает и выключает его.
    pub ready: bool,
    pub on: bool,
    /// `absent`, `installing`, `failed`, `restarting`, `restart`, `off`, `connecting`,
    /// `up` или `down`.
    pub state: &'static str,
    /// Шаг установки: `download` или `register`.
    pub step: Option<&'static str>,
    /// Что пошло не так при установке.
    pub error: Option<&'a str>,
    /// `warp` или `custom` (`AXIOM_PROXY`).
    pub kind: &'static str,
    /// Адрес прокси из `AXIOM_PROXY`.
    pub addr: &'a str,
    /// Под эту систему есть WARP.
    pub supported: bool,
}

fn send(events: &EventLoopProxy<UserEvent>, event: WarpEvent) {
    let _ = events.send_event(UserEvent::Warp(event));
}

impl TabProxy {
    /// До первого webview: решает, с каким прокси запустится движок.
    pub fn start(root: &Path, saved_on: bool, events: &EventLoopProxy<UserEvent>) -> Self {
        let custom = std::env::var("AXIOM_PROXY")
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| match address::parse(&raw) {
                Ok(Some(route)) => Some(Source::Custom { addr: raw, route }),
                _ => {
                    eprintln!("AXIOM_PROXY не подошёл ({raw}) — берём WARP");
                    None
                }
            });
        let (source, on) = match custom {
            Some(custom) => (custom, true),
            None if warp::installed(root) => (Source::Warp, saved_on),
            None => (Source::Absent, false),
        };
        let relay = match source {
            Source::Absent => None,
            _ => {
                let events = Mutex::new(events.clone());
                let notify = move |health| {
                    let events = events.lock().unwrap_or_else(PoisonError::into_inner);
                    let _ = events.send_event(UserEvent::Proxy(health));
                };
                match Relay::start(Route::Direct, notify) {
                    Ok(relay) => Some(relay),
                    Err(err) => {
                        eprintln!("прокси: релей не запустился, вкладки идут напрямую: {err}");
                        None
                    }
                }
            }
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
            restarting: false,
        };
        proxy.engage();
        proxy
    }

    /// Трафик сейчас идёт через прокси.
    pub fn active(&self) -> bool {
        self.on && self.relay.is_some() && !matches!(self.source, Source::Absent)
    }

    /// Прокси из `AXIOM_PROXY`: его «включён» не сохраняется.
    pub fn is_custom(&self) -> bool {
        matches!(self.source, Source::Custom { .. })
    }

    /// Куда идут вкладки — для сообщений.
    pub fn target(&self) -> &str {
        match &self.source {
            Source::Custom { addr, .. } => addr,
            _ => "Cloudflare WARP",
        }
    }

    /// Нажатие кнопки.
    pub fn set_on(&mut self, on: bool) -> Toggle {
        if matches!(self.source, Source::Absent) {
            return if on { Toggle::NeedsSetup } else { Toggle::Same };
        }
        if self.relay.is_none() {
            return Toggle::NeedsRestart;
        }
        if self.on == on {
            return Toggle::Same;
        }
        self.on = on;
        self.engage();
        Toggle::Changed
    }

    /// Ведёт релей туда, куда сейчас нужно, и держит WARP запущенным, только пока он нужен.
    fn engage(&mut self) {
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
                    match warp::Sidecar::start(&self.root, notify) {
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

    /// Окошко кнопки: «Включить» — поставить WARP.
    pub fn begin_setup(&mut self) {
        if !matches!(self.source, Source::Absent) || matches!(self.setup, Setup::Running(_)) {
            return;
        }
        if !warp::supported() {
            self.setup =
                Setup::Failed("WARP есть только для Windows и Linux на x64 и ARM64".into());
            return;
        }
        self.setup = Setup::Running(Step::Download);
        let (root, events) = (self.root.clone(), self.events.clone());
        let spawned = std::thread::Builder::new()
            .name("axiom-warp-setup".into())
            .spawn(move || {
                let step = |step| send(&events, WarpEvent::Step(step));
                let result = warp::install(&root, &step);
                if let Err(err) = &result {
                    eprintln!("warp: не поставлен: {err}");
                }
                send(&events, WarpEvent::Installed(result));
            });
        if let Err(err) = spawned {
            self.setup = Setup::Failed(format!("не удалось начать: {err}"));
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
                self.setup = Setup::Failed(err);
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
            (Source::Absent, Setup::Running(_)) => "installing",
            (Source::Absent, Setup::Failed(_)) => "failed",
            (Source::Absent, Setup::Idle) => "absent",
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
            Setup::Running(Step::Register) => (Some("register"), None),
            Setup::Failed(err) => (None, Some(err.as_str())),
            Setup::Idle => (None, None),
        };
        let (kind, addr) = match &self.source {
            Source::Custom { addr, .. } => ("custom", addr.as_str()),
            _ => ("warp", ""),
        };
        View {
            ready: !matches!(self.source, Source::Absent) && self.relay.is_some(),
            on: self.on,
            state,
            step,
            error,
            kind,
            addr,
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
