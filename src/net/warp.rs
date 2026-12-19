//! WARP по кнопке: Axiom сам держит `usque` — MASQUE-клиент Cloudflare WARP
//! (<https://github.com/Diniboy1123/usque>, MIT).
//!
//! - Первое «Включить»: скачиваем закреплённую версию с GitHub и сверяем SHA-256
//!   с вписанной сюда (подменённый архив не запустится), распаковываем в профиль
//!   (`warp/`) и регистрируем бесплатный аккаунт WARP (`usque register -a`: условия
//!   Cloudflare человек принял в окошке кнопки). Ключи аккаунта — в `warp/config.json`.
//! - Пока прокси включён, `usque socks` слушает случайный порт на 127.0.0.1 со
//!   случайным логином и паролем, и релей ведёт соединения к нему. Выключили —
//!   процесс остановлен: фоном в Cloudflare ничего не уходит.
//! - Процесс умирает вместе с Axiom, даже после вылета: на Windows его держит
//!   объект задания (Job) с «убить при закрытии», на Linux — `PR_SET_PDEATHSIG`.
//! - Имя (SNI) `consumer-masque.cloudflareclient.com`, с которым usque ходит к endpoint
//!   по умолчанию, провайдеры в РФ глушат: ClientHello уходит, в ответ ни байта. Endpoint
//!   отвечает тем же сертификатом на любое имя, а usque сверяет ключ, а не имя, поэтому
//!   Axiom запускает его с другим (`-s`). Перед запуском все имена из [`NAMES`] разом
//!   проверяются рукопожатием (доли секунды); туннель — HTTP/2 напрямую с первым
//!   ответившим. Поток режут и с ним — следующее имя; не вышло ни с одним — обход DPI
//!   через ciadpi, потом QUIC (ему годится только родное имя: на чужое QUIC-сервер
//!   отдаёт другой сертификат). Путь, которым прошли данные, — в `warp/tunnel`.
//! - Не подключается по QUIC (UDP 443 закрыт) — пробуем HTTP/2 (TCP 443) и обратно.
//! - HTTP/2 может идти через локальный DPI-релей (`src/net/dpi.rs`): он подменяет
//!   `cloudflareaccess.com` на endpoint WARP и режет ClientHello, чтобы обойти DPI
//!   без zapret, root и nfqueue. `AXIOM_DPI=off` выключает релей для проверок.
//! - IPv6 внутри туннеля по умолчанию выключен (`-S`): WARP у многих теряет IPv6-пакеты,
//!   и соединение с IPv6-адресом сайта не падает, а висит до таймаута. Без IPv6 usque
//!   сразу идёт по IPv4. DNS туннеля тогда тоже только по IPv4 (Quad9). Включили IPv6,
//!   а проверка туннеля не прошла — на этот запуск WARP сам возвращается к IPv4.
//! - «Connected to MASQUE server» ещё не значит, что данные идут: DPI может пропустить
//!   рукопожатие и оборвать поток после ~16 КБ. Поэтому после подключения Axiom
//!   скачивает через туннель 256 КБ с `speed.cloudflare.com` (тот же Cloudflare).
//!   Не вышло — следующая стратегия ciadpi; рабочая запоминается в `warp/dpi-strategy`.
//! - Без zapret GitHub и регистрация WARP тоже могут не открываться: скачивание идёт
//!   сначала напрямую, потом через ciadpi, потом через собственный TLS-split релея.
//!   Перед регистрацией все пути к `api.cloudflareclient.com` (напрямую, каждая
//!   стратегия ciadpi, TLS-split) проверяются разом, за секунды, и регистрация идёт
//!   по тому, что ответил. Каждая попытка с причиной неудачи пишется в журнал.
//! - Установку можно отменить из окошка: дочерние процессы убиваются сразу.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write as _},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, ToSocketAddrs},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

use super::{dpi, relay::Upstream};

/// Закреплённая версия `usque`: обновляется только вместе с Axiom.
pub const VERSION: &str = "4.2.1";

/// Архив под эту систему и его SHA-256 (из `checksums.txt` выпуска v4.2.1).
struct Asset {
    file: &'static str,
    sha256: &'static str,
}

const ASSET: Option<Asset> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some(Asset {
        file: "usque_4.2.1_windows_amd64.zip",
        sha256: "f6f7f0a1a2bc9bcc15cf563ec1f892d00690a92c086b23ed3211b802209099e7",
    })
} else if cfg!(all(windows, target_arch = "aarch64")) {
    Some(Asset {
        file: "usque_4.2.1_windows_arm64.zip",
        sha256: "52f62bc45dc7b0a1910c92f76286d1970b8ca76a4aee1aa62de22140f02af131",
    })
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some(Asset {
        file: "usque_4.2.1_linux_amd64.zip",
        sha256: "4117e20695078af9c11edecd1a826c009bbc7ea0b7f64458612b4198910bc313",
    })
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some(Asset {
        file: "usque_4.2.1_linux_arm64.zip",
        sha256: "c88b061c2a567f30813d7505637d1fb6fe7ec5898b5b61fd05122409fa5ad925",
    })
} else {
    None
};

const EXE: &str = if cfg!(windows) { "usque.exe" } else { "usque" };

/// Закреплённая версия ByeDPI/ciadpi: user-space DPI-движок без root.
const CIADPI_VERSION: &str = "0.17.3";

struct DpiAsset {
    file: &'static str,
    sha256: &'static str,
    member: &'static str,
    zip: bool,
}

const CIADPI: Option<DpiAsset> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some(DpiAsset {
        file: "byedpi-17.3-x86_64.tar.gz",
        sha256: "98f73c32eacb571ebd88d790f6376ed9e70f02d44c1fe862472ecea75cd7117d",
        member: "ciadpi-x86_64",
        zip: false,
    })
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some(DpiAsset {
        file: "byedpi-17.3-aarch64.tar.gz",
        sha256: "d5806504e159e8119ede5af1164a609251b0520cd4483a7db611b6d238b9404b",
        member: "ciadpi-aarch64",
        zip: false,
    })
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some(DpiAsset {
        file: "byedpi-17.3-x86_64-w64.zip",
        sha256: "70d2c94147193cb915f9c6eb5144b8d404dacbcfa90bda2383b6b211afafa456",
        member: "ciadpi.exe",
        zip: true,
    })
} else {
    // На Windows ARM64 готовой сборки ByeDPI нет: останется только TLS-split.
    None
};

const CIADPI_EXE: &str = if cfg!(windows) {
    "ciadpi.exe"
} else {
    "ciadpi"
};
/// Архив — около 5 МБ, программа в нём — около 15.
const MAX_ZIP: usize = 32 << 20;
const MAX_EXE: usize = 96 << 20;
/// Подряд неудачных подключений, после которых пробуем другой транспорт.
const SWITCH_AFTER: u32 = 2;
/// Имя (SNI), с которым usque ходит к endpoint по умолчанию. Провайдеры в РФ его
/// глушат: после ClientHello ни байта в ответ, через ~20 с обрыв (журнал тестера и
/// наша сеть, 09.12.2026).
const MASQUE_SNI: &str = "consumer-masque.cloudflareclient.com";
/// Имена для endpoint WARP по порядку. Проверка 09.12.2026, провайдер в РФ: с этими
/// туннель поднимается и 1 МБ через него скачивается за 1–2 с; с `example.com`,
/// `yandex.ru` и `cloudflareaccess.com` рукопожатие проходит, а поток после него
/// режут. Родное имя — последним: вдруг где-то пропускают только его.
const NAMES: &[&str] = &[
    "www.google.com",
    "www.microsoft.com",
    "github.com",
    "vk.com",
    "mail.ru",
    MASQUE_SNI,
];
/// Сколько ждать ответа endpoint, пока проверяем имена: обычно он отвечает за 0,1–0,3 с.
const KNOCK_TIME: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(5)
};
/// Кто-то из имён ответил — остальных ждём ещё столько, а не весь [`KNOCK_TIME`].
const KNOCK_GRACE: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(1)
};
/// Переменные окружения с прокси: путь «напрямую» их не подхватывает.
const PROXY_VARS: &[&str] = &[
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "https_proxy",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
];
/// Сколько ждать ответа `api.cloudflareclient.com`, пока ищем путь к нему.
const SEARCH_TIME: Duration = Duration::from_secs(8);
/// Что запрашиваем, пока ищем путь: корень API отвечает 404 — значит, путь есть.
const API_PROBE: &str = "https://api.cloudflareclient.com/";
/// Установку отменили из окошка: это не ошибка, окошко возвращается к «Включить WARP».
pub const CANCELLED: &str = "установка отменена";
/// Для фоновых вызовов, которые никто не отменяет.
static NEVER: AtomicBool = AtomicBool::new(false);

fn dir(root: &Path) -> PathBuf {
    root.join("warp")
}

fn exe(root: &Path) -> PathBuf {
    dir(root).join(EXE)
}

fn config(root: &Path) -> PathBuf {
    dir(root).join("config.json")
}

/// Локальный ByeDPI/ciadpi: `AXIOM_CIADPI` или `warp/ciadpi` рядом с usque.
fn ciadpi(root: &Path) -> Option<PathBuf> {
    std::env::var_os("AXIOM_CIADPI")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let path = dir(root).join(CIADPI_EXE);
            path.is_file().then_some(path)
        })
}

/// Стратегия ciadpi: имя для журнала и аргументы.
struct Strategy {
    name: &'static str,
    args: &'static [&'static str],
}

/// Стратегии по порядку. Fake с «разрешённым» SNI нужен против обрыва потока к
/// Cloudflare после ~16 КБ; одного split хватает лишь против блокировки по SNI.
/// Порядок и сами наборы — из README ByeDPI: на Linux fake надёжнее всего с TTL
/// или md5sig, на Windows — вместе с disorder (fake там бывает нестабилен).
/// На Windows fake нередко ломает и само рукопожатие с endpoint WARP (сервер
/// отвечает 7-байтным TLS-alert), поэтому там сначала идут стратегии без него.
#[cfg(not(windows))]
const STRATEGIES: &[Strategy] = &[
    Strategy {
        name: "fake-ttl8",
        args: &["--fake", "-1", "--ttl", "8", "--fake-sni", "www.google.com"],
    },
    Strategy {
        name: "fake-md5sig",
        args: &["--fake", "-1", "--md5sig", "--fake-sni", "www.google.com"],
    },
    Strategy {
        name: "disorder-fake",
        args: &[
            "--disorder",
            "1",
            "--fake",
            "-1",
            "--fake-sni",
            "www.google.com",
        ],
    },
    Strategy {
        name: "fake-ttl4",
        args: &["--fake", "-1", "--ttl", "4", "--fake-sni", "www.google.com"],
    },
    Strategy {
        name: "disorder-tlsrec",
        args: &["--disorder", "1", "--tlsrec", "1+s"],
    },
];

#[cfg(windows)]
const STRATEGIES: &[Strategy] = &[
    // Без `--fake`: на Windows он чаще всего и ломал TLS к endpoint WARP. Сначала
    // пробуем нарезку ClientHello и TLS-записей, fake — только резервом.
    Strategy {
        name: "tlsrec-split",
        args: &["--tlsrec", "1+s", "--split", "1+s", "--disorder", "3+s"],
    },
    Strategy {
        name: "split-disorder",
        args: &["--split", "1+s", "--disorder", "3+s"],
    },
    Strategy {
        name: "split-only",
        args: &["--split", "1+s"],
    },
    Strategy {
        name: "tlsrec",
        args: &["--tlsrec", "1+s"],
    },
    Strategy {
        name: "disorder",
        args: &["--disorder", "3+s"],
    },
    Strategy {
        name: "split-disorder-tlsrec",
        args: &["--split", "1+s", "--disorder", "3+s", "--tlsrec", "3+s"],
    },
    Strategy {
        name: "disorder-fake",
        args: &[
            "--disorder",
            "1",
            "--fake",
            "-1",
            "--fake-sni",
            "www.google.com",
        ],
    },
    Strategy {
        name: "split-disorder-fake",
        args: &[
            "--split",
            "1+s",
            "--disorder",
            "3+s",
            "--fake",
            "-1",
            "--ttl",
            "5",
            "--fake-sni",
            "www.google.com",
        ],
    },
    Strategy {
        name: "fake-ttl8",
        args: &["--fake", "-1", "--ttl", "8", "--fake-sni", "www.google.com"],
    },
];

/// Стратегии только для регистрации: туннелю они не помогают (oob ломает TLS к
/// endpoint WARP), а `api.cloudflareclient.com` пропускает. Проверка 01.12.2026,
/// Windows, провайдер в РФ: прямой TLS с этим SNI висит, нарезка на TLS-записи и
/// fake не помогают, проходят `split-disorder-tlsrec`, `tlsrec-split` (она уже в
/// туннельном списке) и `oob`.
const REGISTER_EXTRA: &[Strategy] = &[Strategy {
    name: "oob",
    args: &["--oob", "1+s"],
}];

/// Где помним стратегию, с которой туннель прошёл проверку.
fn saved_strategy(root: &Path) -> PathBuf {
    dir(root).join("dpi-strategy")
}

/// Запущенный ciadpi со сменой стратегии. Убит, когда объект уничтожен.
struct Engine {
    root: PathBuf,
    exe: PathBuf,
    index: usize,
    /// Сколько стратегий подряд уже не подошло.
    tried: usize,
    child: Option<Child>,
    slot: dpi::EngineSlot,
}

impl Engine {
    /// `None` — ciadpi нет (не скачался или нет сборки под систему).
    fn new(root: &Path) -> Option<Self> {
        let exe = ciadpi(root)?;
        let saved = fs::read_to_string(saved_strategy(root)).unwrap_or_default();
        let index = STRATEGIES
            .iter()
            .position(|s| s.name == saved.trim())
            .unwrap_or(0);
        Some(Self {
            root: root.to_path_buf(),
            exe,
            index,
            tried: 0,
            child: None,
            slot: dpi::no_engine(),
        })
    }

    fn name(&self) -> &'static str {
        STRATEGIES[self.index].name
    }

    fn set_slot(&self, addr: Option<SocketAddr>) {
        *lock(&self.slot) = addr;
    }

    /// Поднимает ciadpi с текущей стратегией на новом случайном порту.
    fn start(&mut self) -> bool {
        self.kill();
        let strategy = &STRATEGIES[self.index];
        let Some((child, addr)) = spawn_ciadpi(&self.exe, strategy) else {
            return false;
        };
        eprintln!(
            "warp: ciadpi {CIADPI_VERSION} {addr}, стратегия {} ({}/{}): {}",
            strategy.name,
            self.index + 1,
            STRATEGIES.len(),
            strategy.args.join(" ")
        );
        self.child = Some(child);
        self.set_slot(Some(addr));
        true
    }

    /// Следующая стратегия. `false` — перебрали все (счёт начнётся заново).
    fn rotate(&mut self) -> bool {
        self.tried += 1;
        self.index = (self.index + 1) % STRATEGIES.len();
        let more = self.tried < STRATEGIES.len();
        if !more {
            self.tried = 0;
        }
        eprintln!(
            "warp: ciadpi — меняю стратегию на {}{}",
            self.name(),
            if more {
                ""
            } else {
                " (все перепробованы, иду по кругу)"
            }
        );
        self.start();
        more
    }

    /// Туннель прошёл проверку: эту стратегию берём первой в следующий раз.
    fn remember(&mut self) {
        self.tried = 0;
        remember_strategy(&self.root, self.name());
    }

    fn kill(&mut self) {
        self.set_slot(None);
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Стратегия, с которой туннель или регистрация прошли: её берём первой в следующий раз.
fn remember_strategy(root: &Path, name: &str) {
    let path = saved_strategy(root);
    if fs::read_to_string(&path).unwrap_or_default().trim() != name {
        let _ = fs::write(&path, name);
        eprintln!("warp: стратегия {name} запомнена");
    }
}

/// Каким путём usque идёт к endpoint WARP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// HTTP/2 (TCP 443) сам, без релея: от DPI спасает только имя.
    Direct,
    /// HTTP/2 через DPI-релей: ciadpi или TLS-split.
    Relay,
    /// HTTP/3 (QUIC, UDP 443).
    Quic,
}

impl Way {
    /// Слово в `warp/tunnel`.
    fn key(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Relay => "relay",
            Self::Quic => "quic",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Self::Direct, Self::Relay, Self::Quic]
            .into_iter()
            .find(|w| w.key() == key)
    }
}

/// Где помним путь, которым туннель прошёл проверку: `direct www.google.com`.
fn saved_path(root: &Path) -> PathBuf {
    dir(root).join("tunnel")
}

fn read_path(root: &Path) -> Option<(Way, String)> {
    let text = fs::read_to_string(saved_path(root)).ok()?;
    let (way, name) = text.trim().split_once(' ')?;
    let name = name.trim();
    let way = Way::from_key(way)?;
    valid_name(name).then(|| (way, name.to_string()))
}

fn remember_path(root: &Path, way: Way, name: &str) {
    let line = format!("{} {name}", way.key());
    let path = saved_path(root);
    if fs::read_to_string(&path).unwrap_or_default().trim() != line {
        let _ = fs::write(&path, &line);
        eprintln!("warp: путь запомнен: {line}");
    }
}

/// Имя хоста для `-s`: из файла профиля или переменной окружения, поэтому строго.
fn valid_name(name: &str) -> bool {
    (1..=253).contains(&name.len())
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// Разом стучимся к endpoint с каждым именем ClientHello, как у usque. Ответившие —
/// по порядку `names`: их и пробуем напрямую. Имя глушат — ответа нет вовсе, и ждать
/// по 20 с на каждом, как usque, незачем. Кто-то ответил — остальных ждём ещё
/// [`KNOCK_GRACE`], а не до конца: заглушённое имя молчит все [`KNOCK_TIME`].
fn check_names(endpoint: SocketAddr, names: &[String]) -> Vec<String> {
    eprintln!(
        "warp: проверяю имена для endpoint {endpoint} — {} разом",
        names.len()
    );
    let started = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    for (i, name) in names.iter().enumerate() {
        let (tx, name) = (tx.clone(), name.clone());
        let failed = tx.clone();
        if let Err(err) = thread::Builder::new()
            .name("axiom-warp-knock".into())
            .spawn(move || {
                let _ = tx.send((i, dpi::knock(endpoint, &name, KNOCK_TIME)));
            })
        {
            let _ = failed.send((i, dpi::Knock::Closed(err.to_string())));
        }
    }
    drop(tx);
    let mut knocks: Vec<Option<dpi::Knock>> = names.iter().map(|_| None).collect();
    let mut answered: Option<Instant> = None;
    while knocks.iter().any(Option::is_none) {
        let until = answered.map_or(started + KNOCK_TIME + Duration::from_millis(500), |at| {
            at + KNOCK_GRACE
        });
        let Ok((i, knock)) = rx.recv_timeout(until.saturating_duration_since(Instant::now()))
        else {
            break;
        };
        if answered.is_none() && matches!(knock, dpi::Knock::Answer { .. }) {
            answered = Some(Instant::now());
        }
        if let Some(slot) = knocks.get_mut(i) {
            *slot = Some(knock);
        }
    }
    let mut found = Vec::new();
    for (name, knock) in names.iter().zip(knocks) {
        let note = match &knock {
            Some(dpi::Knock::Answer {
                alert: false,
                after,
            }) => {
                format!("ответ за {:.2} с", after.as_secs_f32())
            }
            Some(dpi::Knock::Answer { alert: true, after }) => format!(
                "TLS-alert за {:.2} с (сервер доступен)",
                after.as_secs_f32()
            ),
            Some(dpi::Knock::Silent) => {
                format!("тишина {} с — имя глушат по дороге", KNOCK_TIME.as_secs())
            }
            Some(dpi::Knock::Closed(err)) => format!("обрыв: {err}"),
            Some(dpi::Knock::NoConnect(err)) => format!("TCP не открылся: {err}"),
            None => format!(
                "нет ответа за {:.1} с — не жду, другие ответили",
                started.elapsed().as_secs_f32()
            ),
        };
        eprintln!("warp: имя {name}: {note}");
        if matches!(knock, Some(dpi::Knock::Answer { .. })) {
            found.push(name.clone());
        }
    }
    found
}

/// Запускает ciadpi со стратегией на случайном порту `127.0.0.1` и ждёт, пока он
/// начнёт слушать. Его stderr уходит в журнал.
fn spawn_ciadpi(exe: &Path, strategy: &Strategy) -> Option<(Child, SocketAddr)> {
    let port = match TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()) {
        Ok(addr) => addr.port(),
        Err(err) => {
            eprintln!("warp: ciadpi: нет свободного порта: {err}");
            return None;
        }
    };
    let mut cmd = Command::new(exe);
    cmd.args(["-i", "127.0.0.1", "-p"])
        .arg(port.to_string())
        .args(strategy.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_and_tie(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("warp: ciadpi не запустился: {err}");
            return None;
        }
    };
    tie_to_axiom(&child);
    if let Some(stderr) = child.stderr.take() {
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                eprintln!("warp: ciadpi: {}", strip_time(&line));
            }
        });
    }
    // ciadpi слушает не мгновенно: ждём порт, иначе первое соединение — 502.
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        if let Ok(Some(status)) = child.try_wait() {
            eprintln!(
                "warp: ciadpi сразу завершился ({status}), стратегия {}",
                strategy.name
            );
            return None;
        }
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    Some((child, addr))
}

/// Дочерний процесс, который убивается вместе с владельцем.
struct Owned(Child);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Ждёт процесс до `until`, собирая его stderr. `None` — время вышло или установку
/// отменили: процесс убит.
fn wait_child(
    child: &mut Child,
    until: Instant,
    cancel: &AtomicBool,
) -> (Option<ExitStatus>, String) {
    let reader = child.stderr.take().map(|mut err| {
        thread::spawn(move || {
            let mut raw = Vec::new();
            let _ = err.read_to_end(&mut raw);
            String::from_utf8_lossy(&raw).into_owned()
        })
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < until && !cancel.load(Ordering::SeqCst) => {
                thread::sleep(Duration::from_millis(100));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let text = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    (status, text)
}

/// Без окна консоли (Windows) и с сигналом при смерти запустившего потока (Linux).
fn hide_and_tie(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: между fork и exec — только prctl, он безопасен для этого места.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = cmd;
}

fn h2_endpoints(root: &Path) -> Vec<SocketAddr> {
    let default = Ipv4Addr::new(162, 159, 198, 2);
    let mut configured = default;
    if let Ok(raw) = fs::read_to_string(config(root))
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(text) = value.get("endpoint_h2_v4").and_then(|v| v.as_str())
        && let Ok(ip) = text.parse::<Ipv4Addr>()
    {
        configured = ip;
    }
    let mut ips = vec![configured];
    for ip in [default, Ipv4Addr::new(162, 159, 198, 3)] {
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    let mut out = Vec::with_capacity(ips.len() * 2);
    for ip in ips {
        for port in [443, 8443] {
            out.push(SocketAddr::from((ip, port)));
        }
    }
    out
}

/// WARP уже скачан и зарегистрирован.
pub fn installed(root: &Path) -> bool {
    exe(root).is_file() && config(root).is_file()
}

/// Есть ли `usque` под эту систему.
pub fn supported() -> bool {
    ASSET.is_some()
}

/// Шаг установки — для окошка кнопки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Download,
    /// Ищем, каким путём отвечает `api.cloudflareclient.com`.
    Search,
    Register,
}

/// Подключён ли туннель WARP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tunnel {
    Connecting,
    Up,
    Down,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------- установка ----------

/// Скачивает, проверяет, распаковывает и регистрирует. Долго: только из фонового потока.
/// `cancel` — из окошка нажали «Отменить»: выходим с [`CANCELLED`] за доли секунды.
pub fn install(root: &Path, step: &dyn Fn(Step), cancel: &AtomicBool) -> Result<(), String> {
    let asset = ASSET
        .as_ref()
        .ok_or("WARP есть только для Windows и Linux на x64 и ARM64")?;
    let dir = dir(root);
    crate::storage::private_dir(&dir).map_err(|e| format!("не удалось создать папку WARP: {e}"))?;
    eprintln!(
        "warp: установка · Axiom {} · {} {} · usque {VERSION} · ciadpi {CIADPI_VERSION}{}",
        crate::update::current_string(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if dpi_off() { " · AXIOM_DPI=off" } else { "" }
    );
    step(Step::Download);
    // ciadpi — первым: он маленький, а без zapret GitHub часто открывается только
    // через него. Не скачался — останется TLS-split релея.
    if !dpi_off()
        && let Err(err) = install_ciadpi(&dir, cancel)
    {
        stop_if(cancel)?;
        eprintln!("warp: ciadpi не поставлен ({err}) — останется TLS-split");
    }
    let mut engine = if dpi_off() { None } else { Engine::new(root) };
    let zip = download(&dir, asset, engine.as_mut(), cancel)?;
    let body = unzip(&zip, EXE).ok_or("в архиве usque нет программы")?;
    put_exe(&dir, &body)?;
    // Для регистрации ciadpi поднимается заново, сразу со всеми стратегиями.
    drop(engine);
    register(root, step, cancel)?;
    if cancel.load(Ordering::SeqCst) {
        // Отменили в последний миг: без ключей WARP считается не поставленным.
        let _ = fs::remove_file(config(root));
        return Err(CANCELLED.into());
    }
    Ok(())
}

fn stop_if(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::SeqCst) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn dpi_off() -> bool {
    std::env::var("AXIOM_DPI").is_ok_and(|v| v.eq_ignore_ascii_case("off"))
}

fn download(
    dir: &Path,
    asset: &Asset,
    engine: Option<&mut Engine>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let url = format!(
        "https://github.com/Diniboy1123/usque/releases/download/v{VERSION}/{}",
        asset.file
    );
    fetch(
        &url,
        &dir.join("usque.zip.part"),
        asset.sha256,
        "usque",
        engine,
        cancel,
    )
}

fn install_ciadpi(dir: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let Some(asset) = CIADPI.as_ref() else {
        return Ok(());
    };
    let path = dir.join(CIADPI_EXE);
    if path.is_file() {
        return Ok(());
    }
    let url = format!(
        "https://github.com/hufrea/byedpi/releases/download/v{CIADPI_VERSION}/{}",
        asset.file
    );
    let body = fetch(
        &url,
        &dir.join("ciadpi.part"),
        asset.sha256,
        "ByeDPI/ciadpi",
        None,
        cancel,
    )?;
    let body = if asset.zip {
        unzip(&body, asset.member)
    } else {
        gunzip(&body).and_then(|tar| untar(&tar, asset.member))
    }
    .ok_or("в архиве ByeDPI нет программы")?;
    put_program(dir, CIADPI_EXE, &body)?;
    eprintln!("warp: ciadpi {CIADPI_VERSION} поставлен");
    Ok(())
}

/// Ciadpi не скачался при установке — докачать фоном (пригодится со следующего включения).
fn ciadpi_later(root: &Path) {
    if dpi_off() || CIADPI.is_none() || ciadpi(root).is_some() {
        return;
    }
    let dir = dir(root);
    let _ = thread::Builder::new()
        .name("axiom-ciadpi-get".into())
        .spawn(move || match install_ciadpi(&dir, &NEVER) {
            Ok(()) => eprintln!("warp: ciadpi докачан — заработает со следующего включения WARP"),
            Err(err) => eprintln!("warp: ciadpi всё ещё не скачивается: {err}"),
        });
}

/// Как идёт запрос к GitHub.
#[derive(Clone, Copy)]
enum Route {
    Direct,
    /// Через ciadpi (SOCKS5) с текущей стратегией.
    Engine,
    /// Через свой релей: он режет ClientHello на TLS-записи.
    Split,
}

impl Route {
    fn name(self) -> &'static str {
        match self {
            Self::Direct => "напрямую",
            Self::Engine => "через ciadpi",
            Self::Split => "через TLS-split",
        }
    }
}

/// Скачивает с проверкой SHA-256. Пути по очереди: напрямую, через ciadpi (с
/// разными стратегиями), через TLS-split. Каждая неудача — строка в журнале.
fn fetch(
    url: &str,
    part: &Path,
    sha256: &str,
    what: &str,
    mut engine: Option<&mut Engine>,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let mut routes = vec![Route::Direct];
    if !dpi_off() {
        if engine.is_some() {
            routes.extend([Route::Engine; 3]);
        }
        // Релей сам меняет способ резки от соединения к соединению.
        routes.extend([Route::Split; 2]);
    }
    let mut last = String::new();
    let mut cert_trouble = false;
    // Хоть раз пришёл файл, но не тот: связь есть, файл подменяют по дороге.
    let mut swapped = false;
    for (n, route) in routes.into_iter().enumerate() {
        stop_if(cancel)?;
        // Сначала готовим путь: прокси (свой релей или ciadpi) или напрямую.
        let mut _relay = None;
        let proxy = match route {
            Route::Direct => None,
            Route::Engine => {
                let Some(engine) = engine.as_deref_mut() else {
                    continue;
                };
                // Первая попытка через ciadpi — с запомненной стратегией, дальше — следующие.
                let ready = if lock(&engine.slot).is_some() {
                    engine.rotate();
                    lock(&engine.slot).is_some()
                } else {
                    engine.start()
                };
                match *lock(&engine.slot) {
                    Some(addr) if ready => Some(format!("socks5h://{addr}")),
                    _ => continue,
                }
            }
            Route::Split => match dpi::Proxy::start(vec![], dpi::no_engine()) {
                Ok(proxy) => {
                    let url = proxy.url();
                    _relay = Some(proxy);
                    Some(url)
                }
                Err(err) => {
                    eprintln!("warp: релей для скачивания не запустился: {err}");
                    continue;
                }
            },
        };
        let mut insecure = false;
        loop {
            match fetch_once(url, part, proxy.as_deref(), route, insecure, cancel) {
                Ok(body) if !hex(&Sha256::digest(&body)).eq_ignore_ascii_case(sha256) => {
                    // Чаще всего это страница-заглушка провайдера вместо файла.
                    eprintln!(
                        "warp: {what} {}: пришло {} КБ, но не тот файл (SHA-256 не совпал) — \
                         похоже на заглушку провайдера",
                        route.name(),
                        body.len() / 1024
                    );
                    last = format!("скачанный {what} не совпал с проверочной суммой");
                    swapped = true;
                }
                Ok(body) => {
                    eprintln!(
                        "warp: {what} скачан {}{} ({} КБ, попытка {}), SHA-256 совпал",
                        route.name(),
                        if insecure {
                            " без проверки сертификата"
                        } else {
                            ""
                        },
                        body.len() / 1024,
                        n + 1
                    );
                    if matches!(route, Route::Engine)
                        && let Some(engine) = engine.as_deref_mut()
                    {
                        engine.remember();
                    }
                    return Ok(body);
                }
                Err(err) if err == CANCELLED => return Err(err),
                Err(err) => {
                    eprintln!("warp: {what} {} не скачался: {err}", route.name());
                    // Сертификат не прошёл проверку: HTTPS проверяет антивирус,
                    // провайдер отдаёт свою заглушку или в Windows старые корневые
                    // сертификаты. Подлинность файла всё равно проверит SHA-256,
                    // поэтому повторяем этот же путь без проверки сертификата.
                    if !insecure && cert_error(&err) {
                        cert_trouble = true;
                        insecure = true;
                        eprintln!(
                            "warp: сертификат не принят — повторяю без его проверки, \
                             файл проверит SHA-256"
                        );
                        continue;
                    }
                    last = err;
                }
            }
            break;
        }
    }
    Err(if last.contains("код 22") {
        format!("не удалось скачать {what}: {last}")
    } else if swapped {
        format!(
            "вместо {what} приходит другой файл — похоже, провайдер подменяет загрузки с GitHub. \
             Попробуйте ещё раз; не выйдет — включите на время установки zapret или VPN"
        )
    } else if cert_trouble {
        "GitHub отдаёт чужой сертификат или чужой файл: так бывает, когда провайдер \
         подменяет страницу или антивирус проверяет HTTPS. Попробуйте ещё раз; не выйдет — \
         включите на время установки zapret или VPN либо выключите проверку HTTPS в антивирусе"
            .into()
    } else {
        "GitHub не отвечает — похоже, его режет провайдер. Попробуйте ещё раз; \
         не выйдет — включите на время установки zapret или VPN (дальше WARP обойдётся без них)"
            .into()
    })
}

/// Ошибка curl — про сертификат (а не про связь): 60 — не доверяем корню или
/// имя не то, 35 у schannel (Windows) — в том числе отзыв сертификата не проверить.
fn cert_error(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    err.starts_with("curl код 60 ")
        || err.starts_with("curl код 77 ")
        || low.contains("sec_e_untrusted_root")
        || low.contains("crypt_e_")
        || low.contains("certificate")
        || low.contains("revocation")
}

/// Один заход curl. `proxy` — `http://…` (свой релей) или `socks5h://…` (ciadpi).
fn fetch_once(
    url: &str,
    part: &Path,
    proxy: Option<&str>,
    route: Route,
    insecure: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let _ = fs::remove_file(part);
    let started = Instant::now();
    let mut cmd = crate::update::curl();
    cmd.args(["--fail", "--location", "--max-time", "120"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--max-filesize", &MAX_ZIP.to_string()]);
    if insecure {
        // Только для файлов с закреплённым SHA-256 (см. `fetch`).
        cmd.arg("--insecure");
    }
    if let Some(proxy) = proxy {
        cmd.arg("--proxy").arg(proxy);
    }
    let mut child = cmd
        .arg("--output")
        .arg(part)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("не удалось запустить curl: {e}"))?;
    // `--max-time 120` у curl, здесь — запас, чтобы не зависнуть, если curl не уйдёт сам.
    let (status, stderr) = wait_child(&mut child, started + Duration::from_secs(130), cancel);
    let body = fs::read(part);
    let _ = fs::remove_file(part);
    stop_if(cancel)?;
    let Some(status) = status else {
        return Err(format!(
            "curl не закончил за {} с ({})",
            started.elapsed().as_secs(),
            route.name()
        ));
    };
    if !status.success() {
        return Err(format!(
            "curl код {} за {} с ({}): {}",
            status.code().map_or_else(|| "?".into(), |c| c.to_string()),
            started.elapsed().as_secs(),
            route.name(),
            stderr.trim().lines().last().unwrap_or("")
        ));
    }
    body.map_err(|e| format!("скачанный архив не прочитан: {e}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn put_exe(dir: &Path, body: &[u8]) -> Result<(), String> {
    put_program(dir, EXE, body)
}

fn put_program(dir: &Path, name: &str, body: &[u8]) -> Result<(), String> {
    let path = dir.join(name);
    let part = dir.join(format!("{name}.part"));
    fs::write(&part, body).map_err(|e| format!("{name} не записан: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&part, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{name} не сделан запускаемым: {e}"))?;
    }
    let _ = fs::remove_file(&path);
    fs::rename(&part, &path).map_err(|e| format!("{name} не записан: {e}"))
}

/// gzip → tar; tar-файлы ByeDPI маленькие, поэтому без внешних программ.
fn gunzip(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b {
        return None;
    }
    let flags = *data.get(3)?;
    let mut p = 10;
    if flags & 0x04 != 0 {
        let len = usize::from(u16::from_le_bytes([*data.get(p)?, *data.get(p + 1)?]));
        p = p.checked_add(2 + len)?;
    }
    for bit in [0x08, 0x10] {
        if flags & bit != 0 {
            while *data.get(p)? != 0 {
                p += 1;
            }
            p += 1;
        }
    }
    if flags & 0x02 != 0 {
        p = p.checked_add(2)?;
    }
    let end = data.len().checked_sub(8)?;
    miniz_oxide::inflate::decompress_to_vec_with_limit(data.get(p..end)?, MAX_EXE).ok()
}

fn untar(tar: &[u8], want: &str) -> Option<Vec<u8>> {
    let mut p = 0usize;
    while p.checked_add(512)? <= tar.len() {
        let head = tar.get(p..p + 512)?;
        if head.iter().all(|b| *b == 0) {
            break;
        }
        let name = head.get(..100)?;
        let name = name.split(|b| *b == 0).next()?;
        let name = std::str::from_utf8(name).ok()?;
        let size = std::str::from_utf8(head.get(124..136)?)
            .ok()?
            .trim_matches(['\0', ' '])
            .trim();
        let size = usize::from_str_radix(size, 8).ok()?;
        let start = p.checked_add(512)?;
        let body = tar.get(start..start.checked_add(size)?)?;
        let base = name.rsplit('/').next().unwrap_or(name);
        if base == want {
            return Some(body.to_vec());
        }
        p = start.checked_add(size.div_ceil(512) * 512)?;
    }
    None
}

/// Один файл из zip по имени (в любой папке архива). Сжатие — без него или deflate.
/// Контрольную сумму файла не сверяем: весь архив уже сверен по SHA-256.
fn unzip(zip: &[u8], want: &str) -> Option<Vec<u8>> {
    let u16_at = |i: usize| -> Option<usize> {
        Some(usize::from(u16::from_le_bytes(
            zip.get(i..i + 2)?.try_into().ok()?,
        )))
    };
    let u32_at = |i: usize| -> Option<usize> {
        usize::try_from(u32::from_le_bytes(zip.get(i..i + 4)?.try_into().ok()?)).ok()
    };
    // Конец центрального каталога: с конца, комментарий архива — до 64 КБ.
    let last = zip.len().checked_sub(22)?;
    let eocd = (last.saturating_sub(0xffff)..=last)
        .rev()
        .find(|&i| u32_at(i) == Some(0x0605_4b50))?;
    let count = u16_at(eocd + 10)?;
    let mut p = u32_at(eocd + 16)?;
    for _ in 0..count {
        if u32_at(p)? != 0x0201_4b50 {
            return None;
        }
        let method = u16_at(p + 10)?;
        let packed = u32_at(p + 20)?;
        let size = u32_at(p + 24)?;
        let (name_len, extra_len, note_len) = (u16_at(p + 28)?, u16_at(p + 30)?, u16_at(p + 32)?);
        let local = u32_at(p + 42)?;
        let name = zip.get(p + 46..p + 46 + name_len)?;
        p += 46 + name_len + extra_len + note_len;
        if name.rsplit(|&b| b == b'/').next()? != want.as_bytes() {
            continue;
        }
        if u32_at(local)? != 0x0403_4b50 || size > MAX_EXE {
            return None;
        }
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let data = zip.get(start..start.checked_add(packed)?)?;
        let body = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_EXE).ok()?,
            _ => return None,
        };
        return (body.len() == size).then_some(body);
    }
    None
}

/// Один заход регистрации — не дольше этого.
const REGISTER_ATTEMPT: Duration = Duration::from_secs(35);

/// Путь до `api.cloudflareclient.com`, на котором проверка получила ответ.
struct Found {
    route: Route,
    /// Стратегия ciadpi — для [`Route::Engine`].
    strategy: Option<&'static Strategy>,
    /// Для релея: адрес ciadpi (`Engine`), пустой (`Split`); `None` — напрямую.
    slot: Option<dpi::EngineSlot>,
    /// Запущенный ciadpi: живёт, пока идёт регистрация.
    _ciadpi: Option<Owned>,
}

impl Found {
    fn name(&self) -> String {
        match self.strategy {
            Some(s) => format!("{} ({})", self.route.name(), s.name),
            None => self.route.name().into(),
        }
    }
}

/// `usque register -a`: бесплатный аккаунт WARP и ключ устройства в `config.json`.
/// Регистрация идёт в `api.cloudflareclient.com`, которую без zapret режут: сначала
/// разом проверяем все пути (напрямую, каждая стратегия ciadpi, TLS-split) и
/// регистрируемся по тем, что ответили, — а не ждём по 10–35 с на каждом глухом.
fn register(root: &Path, step: &dyn Fn(Step), cancel: &AtomicBool) -> Result<(), String> {
    step(Step::Search);
    let tun = tun_vpn();
    let found = find_routes(root, cancel);
    stop_if(cancel)?;
    if found.is_empty() {
        return Err(blocked(tun));
    }
    step(Step::Register);
    let mut last = String::new();
    for path in &found {
        stop_if(cancel)?;
        match register_once(root, path.slot.clone(), path.route, cancel) {
            Ok(()) => {
                eprintln!("warp: зарегистрирован {}", path.name());
                // Стратегия, которой пользуется и туннель, — первой в следующий раз.
                if let Some(s) = path.strategy
                    && STRATEGIES.iter().any(|t| t.name == s.name)
                {
                    remember_strategy(root, s.name);
                }
                return Ok(());
            }
            Err(err) if err == CANCELLED => return Err(err),
            Err(err) => {
                eprintln!("warp: регистрация {} не прошла: {err}", path.name());
                // Cloudflare ответил «подождите» — связь есть, перебирать пути незачем.
                if err.contains("подождать") {
                    return Err(err);
                }
                last = err;
            }
        }
    }
    Err(last)
}

/// Сеть не пустила к `api.cloudflareclient.com` ни одним путём.
fn blocked(tun: bool) -> String {
    if tun {
        "Cloudflare не отвечает: регистрацию WARP блокирует провайдер, а обойти блокировку \
         мешает VPN в режиме TUN (Clash и т. п.). Пустите в нём cloudflareclient.com через \
         прокси или выключите его на минуту — и попробуйте ещё раз"
            .into()
    } else {
        "Cloudflare не отвечает: регистрацию WARP блокирует провайдер, и обойти блокировку \
         не вышло. Включите VPN на минуту и попробуйте ещё раз — он нужен только на время \
         регистрации"
            .into()
    }
}

/// DNS отдаёт для `api.cloudflareclient.com` адрес из 198.18.0.0/15 — так отвечают
/// VPN-программы в режиме TUN с fake-ip (Clash, mihomo, sing-box). Через такой TUN
/// приёмы ciadpi не работают: поддельные пакеты достаются самой программе.
fn tun_vpn() -> bool {
    let fake = ("api.cloudflareclient.com", 443)
        .to_socket_addrs()
        .is_ok_and(|mut addrs| addrs.any(|a| matches!(a.ip(), IpAddr::V4(ip) if fake_ip(ip))));
    if fake {
        eprintln!(
            "warp: api.cloudflareclient.com → 198.18.x.x: похоже, включён VPN в режиме TUN \
             (Clash, mihomo и т. п.) — обход DPI через него не работает"
        );
    }
    fake
}

fn fake_ip(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 198 && (b == 18 || b == 19)
}

/// Стратегии ciadpi для регистрации: запомненная — первой, потом остальные туннельные,
/// потом те, что годятся только для регистрации.
fn register_strategies(root: &Path) -> Vec<&'static Strategy> {
    let saved = fs::read_to_string(saved_strategy(root)).unwrap_or_default();
    let mut list: Vec<&'static Strategy> = STRATEGIES.iter().chain(REGISTER_EXTRA).collect();
    if let Some(i) = list.iter().position(|s| s.name == saved.trim()) {
        let first = list.remove(i);
        list.insert(0, first);
    }
    list
}

/// Запрос к корню API через `proxy` (или напрямую): любой ответ HTTP (там 404) —
/// путь есть. В stdout — только код ответа.
fn probe_api(proxy: Option<&str>) -> Option<Child> {
    let mut cmd = crate::update::curl();
    cmd.args(["--max-time", &SEARCH_TIME.as_secs().to_string()])
        .args(["--output", if cfg!(windows) { "NUL" } else { "/dev/null" }])
        .args(["--write-out", "%{http_code}"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    match proxy {
        // Логин и пароль релея — через stdin (`-K -`), а не в командной строке,
        // которую видят все пользователи компьютера.
        Some(proxy) if proxy.contains('@') => {
            cmd.args(["-K", "-"]).stdin(Stdio::piped());
        }
        Some(proxy) => {
            cmd.arg("--proxy").arg(proxy);
        }
        // Напрямую — значит напрямую: чужой прокси из окружения не подхватываем.
        None => {
            cmd.args(["--noproxy", "*"]);
        }
    }
    let mut child = cmd
        .arg(API_PROBE)
        .spawn()
        .map_err(|e| eprintln!("warp: curl не запустился: {e}"))
        .ok()?;
    if let Some(proxy) = proxy.filter(|p| p.contains('@'))
        && let Some(mut stdin) = child.stdin.take()
    {
        // Логин и пароль — hex, кавычки и экранирование не нужны.
        let _ = writeln!(stdin, "proxy = \"{proxy}\"");
    }
    tie_to_axiom(&child);
    Some(child)
}

/// Разом проверяет все пути до `api.cloudflareclient.com` и возвращает ответившие:
/// напрямую — первым, потом ciadpi по стратегиям, TLS-split — последним. Ответил
/// путь напрямую — остальных не ждём.
fn find_routes(root: &Path, cancel: &AtomicBool) -> Vec<Found> {
    struct Try {
        found: Found,
        curl: Option<Owned>,
        ok: Option<bool>,
        note: String,
        _relay: Option<dpi::Proxy>,
    }
    let started = Instant::now();
    let mut tries = vec![Try {
        found: Found {
            route: Route::Direct,
            strategy: None,
            slot: None,
            _ciadpi: None,
        },
        curl: probe_api(None).map(Owned),
        ok: None,
        note: String::new(),
        _relay: None,
    }];
    if !dpi_off() {
        if let Some(exe) = ciadpi(root) {
            for strategy in register_strategies(root) {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let Some((child, addr)) = spawn_ciadpi(&exe, strategy) else {
                    continue;
                };
                tries.push(Try {
                    found: Found {
                        route: Route::Engine,
                        strategy: Some(strategy),
                        slot: Some(Arc::new(Mutex::new(Some(addr)))),
                        _ciadpi: Some(Owned(child)),
                    },
                    curl: probe_api(Some(&format!("socks5h://{addr}"))).map(Owned),
                    ok: None,
                    note: String::new(),
                    _relay: None,
                });
            }
        }
        match dpi::Proxy::start(vec![], dpi::no_engine()) {
            Ok(relay) => tries.push(Try {
                found: Found {
                    route: Route::Split,
                    strategy: None,
                    slot: Some(dpi::no_engine()),
                    _ciadpi: None,
                },
                curl: probe_api(Some(&relay.url())).map(Owned),
                ok: None,
                note: String::new(),
                _relay: Some(relay),
            }),
            Err(err) => eprintln!("warp: релей для проверки не запустился: {err}"),
        }
    }
    eprintln!(
        "warp: ищу путь к api.cloudflareclient.com — проверяю {} разом",
        tries.len()
    );
    let until = started + SEARCH_TIME + Duration::from_secs(1);
    // Обход ответил — прямому пути даём ещё пару секунд, а не ждём его до конца:
    // заблокированный висит все SEARCH_TIME.
    let mut first_ok: Option<Instant> = None;
    loop {
        let mut pending = false;
        for t in &mut tries {
            if t.ok.is_some() {
                continue;
            }
            let Some(Owned(curl)) = &mut t.curl else {
                t.ok = Some(false);
                t.note = "curl не запустился".into();
                continue;
            };
            match curl.try_wait() {
                Ok(Some(status)) => {
                    let mut code = String::new();
                    if let Some(mut out) = curl.stdout.take() {
                        let _ = out.read_to_string(&mut code);
                    }
                    let code = code.trim();
                    let ok = status.success() && !code.is_empty() && code != "000";
                    t.ok = Some(ok);
                    t.note = if ok {
                        format!("ответ {code} за {:.1} с", started.elapsed().as_secs_f32())
                    } else {
                        format!(
                            "нет ответа (curl код {}, {:.1} с)",
                            status.code().map_or_else(|| "?".into(), |c| c.to_string()),
                            started.elapsed().as_secs_f32()
                        )
                    };
                }
                Ok(None) => pending = true,
                Err(err) => {
                    t.ok = Some(false);
                    t.note = format!("curl: {err}");
                }
            }
        }
        let direct = tries.first().is_some_and(|t| t.ok == Some(true));
        if first_ok.is_none() && tries.iter().any(|t| t.ok == Some(true)) {
            first_ok = Some(Instant::now());
        }
        let waited = first_ok.is_some_and(|at| at.elapsed() >= Duration::from_secs(2));
        if !pending || direct || waited || cancel.load(Ordering::SeqCst) || Instant::now() >= until
        {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let mut found = Vec::new();
    for t in tries {
        let note = if t.note.is_empty() {
            "не дождался ответа".into()
        } else {
            t.note
        };
        eprintln!("warp: путь {}: {note}", t.found.name());
        // Недождавшийся curl и ciadpi неответивших путей убиваются здесь (Owned).
        if t.ok == Some(true) {
            found.push(t.found);
        }
    }
    found
}

fn register_once(
    root: &Path,
    slot: Option<dpi::EngineSlot>,
    route: Route,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let cfg = config(root);
    let _ = fs::remove_file(&cfg);
    let dpi = match slot {
        Some(slot) => Some(
            dpi::Proxy::start(h2_endpoints(root), slot)
                .map_err(|e| format!("релей не запустился: {e}"))?,
        ),
        None => None,
    };
    let mut cmd = command(root);
    if let Some(proxy) = &dpi {
        let url = proxy.url();
        cmd.env("HTTPS_PROXY", &url)
            .env("HTTP_PROXY", &url)
            .env("NO_PROXY", "");
    } else {
        // Напрямую — значит напрямую: чужой прокси из окружения не подхватываем.
        for var in PROXY_VARS {
            cmd.env_remove(var);
        }
    }
    cmd.arg("-c")
        .arg(&cfg)
        .args(["register", "-a"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("usque не запустился: {e}"))?;
    tie_to_axiom(&child);
    let (status, log) = wait_child(&mut child, started + REGISTER_ATTEMPT, cancel);
    for line in log.lines().filter(|l| !l.trim().is_empty()) {
        eprintln!("warp: usque ({}): {}", route.name(), strip_time(line));
    }
    stop_if(cancel)?;
    match status {
        Some(status) if status.success() && cfg.is_file() => Ok(()),
        None => Err(format!(
            "Cloudflare не ответил за {} с",
            started.elapsed().as_secs()
        )),
        Some(_) => Err(explain(&log)),
    }
}

/// Последняя строка журнала usque — человеческими словами, где можем.
fn explain(log: &str) -> String {
    let line = log
        .lines()
        .rev()
        .map(strip_time)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let low = line.to_ascii_lowercase();
    if low.contains("429") || low.contains("rate") || low.contains("too many") {
        "Cloudflare просит подождать — попробуйте через пару минут".into()
    } else if low.contains("tls handshake timeout") {
        // TCP открылся, а рукопожатие висит: так DPI глушит соединение по имени сайта.
        "Cloudflare не отвечает: соединение глушит провайдер".into()
    } else if low.contains("no such host")
        || low.contains("timeout")
        || low.contains("connection refused")
        || low.contains("dial tcp")
    {
        "нет связи с Cloudflare — проверьте интернет".into()
    } else if low.contains("x509") || low.contains("certificate") {
        "Cloudflare отдаёт чужой сертификат: так бывает, когда провайдер подменяет \
         страницу или антивирус проверяет HTTPS"
            .into()
    } else if line.is_empty() {
        "usque завершился с ошибкой".into()
    } else {
        format!("usque: {}", line.chars().take(200).collect::<String>())
    }
}

/// Журнал usque начинает строку с даты, времени и часового пояса:
/// `2026/11/28 01:23:45 +05 текст` (пояса может и не быть).
fn strip_time(line: &str) -> &str {
    let line = line.trim();
    let bytes = line.as_bytes();
    let stamped = bytes.len() > 20
        && bytes[4] == b'/'
        && bytes[7] == b'/'
        && bytes[10] == b' '
        && bytes[13] == b':'
        && bytes[19] == b' ';
    if !stamped {
        return line;
    }
    let rest = line[20..].trim_start();
    match rest.split_once(' ') {
        Some((zone, text))
            if zone.len() <= 6
                && (zone.starts_with(['+', '-'])
                    || zone.bytes().all(|b| b.is_ascii_uppercase())) =>
        {
            text.trim_start()
        }
        _ => rest,
    }
}

/// `usque` из профиля: без окна консоли и с папкой WARP рабочей.
/// На Linux сигнал придёт, когда завершится поток, запустивший процесс: это поток
/// `Sidecar` (или установки), он живёт, пока жив процесс, и сам Axiom.
fn command(root: &Path) -> Command {
    let mut cmd = Command::new(exe(root));
    cmd.current_dir(dir(root)).stdin(Stdio::null());
    hide_and_tie(&mut cmd);
    cmd
}

/// Windows: процесс попадает в задание, которое система закрывает вместе с Axiom
/// (даже после вылета), — и `usque` уходит с ним.
#[cfg(windows)]
fn tie_to_axiom(child: &Child) {
    use std::{os::windows::io::AsRawHandle, sync::OnceLock};

    use windows::Win32::{
        Foundation::HANDLE,
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
    };
    // Описатель задания живёт до конца процесса: храним его числом.
    static JOB: OnceLock<Option<usize>> = OnceLock::new();
    let job = JOB.get_or_init(|| {
        // SAFETY: создаём своё задание и задаём ему ограничения структурой нужного размера.
        unsafe {
            let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).ok()?,
            )
            .ok()?;
            Some(job.0 as usize)
        }
    });
    if let Some(job) = *job {
        // SAFETY: описатель задания жив (не закрываем его), описатель процесса — у `child`.
        unsafe {
            let _ = AssignProcessToJobObject(
                HANDLE(job as *mut core::ffi::c_void),
                HANDLE(child.as_raw_handle()),
            );
        }
    }
}

#[cfg(not(windows))]
fn tie_to_axiom(_child: &Child) {}

// ---------- журнал ----------

/// Сколько журнала читать, чтобы найти строки WARP.
const LOG_READ: u64 = 1024 * 1024;
/// Больше в буфер обмена не кладём: в чат влезет, и последние запуски видны.
const COPY_BUDGET: usize = 40 * 1024;
/// Журнал WARP в «Сообщить о проблеме»: отчёт целиком — до 64 КБ, остальное — общий журнал.
const REPORT_BUDGET: usize = 16 * 1024;
/// В «Сообщить о проблеме» журнал WARP идёт, если WARP включали за эти дни
/// (или он включён сейчас, или не поставился).
const REPORT_RECENT: u64 = 3 * 24 * 60 * 60;
/// Строки usque, которые ничего не говорят о том, почему WARP не подключается.
const NOISE: &[&str] = &[
    "warp: Hint: l4-socks",
    "warp: HTTP/2 mode enabled",
    "warp: SOCKS proxy listening on",
    "Martian packet dropped",
];

/// Строки WARP из журнала, без шума usque.
#[derive(Debug, Default)]
struct Journal {
    lines: Vec<String>,
    /// Где в `lines` началось последнее включение или установка WARP.
    start: Option<usize>,
    /// Когда начался запуск Axiom с последней строкой WARP (секунды Unix).
    run: Option<u64>,
    /// Последняя строка WARP — в текущем запуске Axiom.
    current: bool,
}

impl Journal {
    /// Строки WARP (`warp:`, `dpi:`, `прокси:`) из журнала. Перед строками каждого
    /// запуска Axiom — строка «— запуск … —» с его версией и временем (не в виде
    /// заголовка журнала: это не новый запуск). Неудачные соединения сайтов через
    /// туннель — одной строкой с числом каждой ошибки, без имён сайтов.
    fn read(journal: &str) -> Self {
        let mut out = Self::default();
        let mut head: Option<&str> = None;
        let mut run = None;
        let mut failures: Vec<(String, usize)> = Vec::new();
        for line in journal.lines().map(str::trim_end) {
            if let Some(h) = line
                .strip_prefix("=== Axiom ")
                .and_then(|l| l.strip_suffix(" ==="))
            {
                out.flush(&mut failures);
                head = Some(h);
                run = h
                    .rsplit(" · ")
                    .next()
                    .and_then(crate::reports::answers::parse_utc);
                out.current = false;
                continue;
            }
            let warp = line.starts_with("warp:")
                || line.starts_with("dpi:")
                || line.starts_with("прокси:");
            if !warp || NOISE.iter().any(|n| line.contains(n)) {
                continue;
            }
            let mark = out.lines.len();
            if let Some(h) = head.take() {
                out.flush(&mut failures);
                out.lines.push(format!("— запуск Axiom {h} —"));
            }
            out.current = true;
            out.run = run;
            if let Some(err) = tunnel_failure(line) {
                match failures.iter_mut().find(|(e, _)| *e == err) {
                    Some((_, n)) => *n += 1,
                    None => failures.push((err, 1)),
                }
                continue;
            }
            out.flush(&mut failures);
            // Включение начинается строкой о DPI-релее, следом — «включаю»: это одно включение.
            let begins = line.starts_with("warp: DPI-релей")
                || line.starts_with("warp: установка")
                || (line.starts_with("warp: включаю")
                    && !out
                        .lines
                        .last()
                        .is_some_and(|l| l.starts_with("warp: DPI-релей")));
            if begins {
                out.start = Some(mark);
            }
            out.lines.push(line.to_string());
        }
        out.flush(&mut failures);
        out
    }

    fn flush(&mut self, failures: &mut Vec<(String, usize)>) {
        if failures.is_empty() {
            return;
        }
        let total: usize = failures.iter().map(|(_, n)| n).sum();
        let mut kinds: Vec<String> = failures
            .iter()
            .take(3)
            .map(|(err, n)| format!("{n} × {err}"))
            .collect();
        if failures.len() > 3 {
            kinds.push(format!("и ещё {} видов", failures.len() - 3));
        }
        self.lines.push(format!(
            "warp: соединения сайтов через туннель не открылись ({total}): {}",
            kinds.join("; ")
        ));
        failures.clear();
    }

    /// WARP включали недавно: в этом запуске Axiom или за [`REPORT_RECENT`].
    fn recent(&self, now: u64) -> bool {
        self.current
            || self
                .run
                .is_some_and(|at| now.saturating_sub(at) < REPORT_RECENT)
    }

    /// Строки не длиннее `budget` байт. Не влезают — начало последнего включения
    /// WARP (какие имена ответили, каким путём пошёл) и сколько влезет с конца;
    /// пропущенное — строкой «… пропущено N строк …».
    fn fit(&self, budget: usize) -> Vec<String> {
        let size = |lines: &[String]| lines.iter().map(|l| l.len() + 1).sum::<usize>();
        let lines = &self.lines;
        if size(lines) <= budget {
            return lines.clone();
        }
        let skipped = |n: usize| format!("… пропущено строк: {n} …");
        // Сколько строк с конца влезет в `room`, не заходя раньше `floor`.
        let tail_from = |room: usize, floor: usize| {
            let mut from = lines.len();
            let mut used = 0;
            while from > floor && used + lines[from - 1].len() < room {
                used += lines[from - 1].len() + 1;
                from -= 1;
            }
            from
        };
        let room = budget.saturating_sub(64);
        let mut out = Vec::new();
        match self.start {
            // Последнее включение не влезает целиком — его начало и конец.
            Some(start) if size(&lines[start..]) > room => {
                let mut head = start;
                let mut used = 0;
                while head < lines.len() && used + lines[head].len() < room / 3 {
                    used += lines[head].len() + 1;
                    head += 1;
                }
                let from = tail_from(room.saturating_sub(used + 64), head);
                if start > 0 {
                    out.push(skipped(start));
                }
                out.extend_from_slice(&lines[start..head]);
                if from > head {
                    out.push(skipped(from - head));
                }
                out.extend_from_slice(&lines[from..]);
            }
            _ => {
                let from = tail_from(room, 0);
                if from > 0 {
                    out.push(skipped(from));
                }
                out.extend_from_slice(&lines[from..]);
            }
        }
        out
    }
}

/// Сайт не открылся через туннель: `warp: SOCKS TCP handle from 127.0.0.1:62327 failed:
/// dial: lookup x.example on 9.9.9.9:53: no such host` → `dial: lookup <сайт> on
/// 9.9.9.9:53: no such host`. Имя сайта и его адрес убраны: одинаковые ошибки
/// складываются, а какие сайты открывали, в журнал WARP не попадает.
fn tunnel_failure(line: &str) -> Option<String> {
    let rest = line.strip_prefix("warp: SOCKS ")?;
    let (_, err) = rest.split_once(" failed: ")?;
    let mut words = Vec::new();
    let mut prev = "";
    for word in err.split(' ') {
        let (core, colon) = word
            .strip_suffix(':')
            .map_or((word, ""), |core| (core, ":"));
        let shown = if prev == "lookup" {
            format!("<сайт>{colon}")
        } else if prev != "on" && is_address(core) {
            // Адрес DNS-сервера (после «on») оставляем: видно, IPv4 это или IPv6.
            format!("<адрес>{colon}")
        } else {
            word.to_string()
        };
        words.push(shown);
        prev = word;
    }
    Some(words.join(" "))
}

/// `1.2.3.4:443`, `[2606:4700::1]:443`, `172.16.0.2:53212->9.9.9.9:53`.
fn is_address(word: &str) -> bool {
    word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().any(|b| b == b'.' || b == b':')
        && word
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b".:[]->".contains(&b))
}

/// Сводка для журнала WARP: система, версии, настройки, что лежит в `warp/`.
fn summary(root: &Path, ipv6: bool, state: &str) -> String {
    let saved = fs::read_to_string(saved_strategy(root)).unwrap_or_default();
    let path = read_path(root).map_or_else(
        || "—".to_string(),
        |(way, name)| format!("{} {name}", way.key()),
    );
    format!(
        "Журнал WARP · Axiom {} · {} {}\n\
         состояние: {state} · IPv6 через WARP: {} · AXIOM_DPI: {}\n\
         usque {VERSION}: {} · config.json: {} · ciadpi {CIADPI_VERSION}: {} · стратегия: {} · путь: {path}\n\n",
        crate::update::current_string(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if ipv6 { "вкл" } else { "выкл" },
        if dpi_off() { "off" } else { "вкл" },
        if exe(root).is_file() {
            "есть"
        } else {
            "нет"
        },
        if config(root).is_file() {
            "есть"
        } else {
            "нет"
        },
        if ciadpi(root).is_some() {
            "есть"
        } else if CIADPI.is_none() {
            "нет сборки под систему"
        } else {
            "нет"
        },
        if saved.trim().is_empty() {
            "—"
        } else {
            saved.trim()
        },
    )
}

/// Сводка и строки WARP из журнала (очищенные от личного, как в отчёте) не длиннее
/// `budget`. `None` — `wanted` отказался от них, посмотрев, когда был WARP.
fn journal_text(
    root: &Path,
    ipv6: bool,
    state: &str,
    budget: usize,
    wanted: impl FnOnce(&Journal) -> bool,
) -> Option<String> {
    let mut keep = false;
    // Из мегабайта журнала чистим только отобранные строки.
    let lines = crate::reports::pick_from_tail(LOG_READ, |raw| {
        let journal = Journal::read(raw);
        keep = wanted(&journal);
        if keep {
            journal.fit(budget).join("\n")
        } else {
            String::new()
        }
    });
    if !keep {
        return None;
    }
    let mut out = summary(root, ipv6, state);
    if lines.is_empty() {
        out.push_str("(в журнале пока нет строк WARP)");
    }
    out.push_str(&lines);
    out.push('\n');
    Some(out)
}

/// «Скопировать журнал WARP»: сводка и строки WARP из журнала.
pub fn log_text(root: &Path, ipv6: bool, state: &str) -> String {
    journal_text(root, ipv6, state, COPY_BUDGET, |_| true).unwrap_or_default()
}

/// Журнал WARP для «Сообщить о проблеме» (к концу общего журнала): `None`, если WARP
/// давно не включали. `now` — WARP включён сейчас или не поставился в этом запуске.
pub fn report_text(root: &Path, ipv6: bool, state: &str, now: bool) -> Option<String> {
    let at = crate::storage::now_secs();
    journal_text(root, ipv6, state, REPORT_BUDGET, |journal| {
        now || journal.recent(at)
    })
}

// ---------- работа ----------

/// Сколько скачать через туннель для проверки: больше порога (~16 КБ), после
/// которого DPI обрывает поток к Cloudflare, но немного.
const PROBE_BYTES: usize = 256 * 1024;
const PROBE_URL: &str = "https://speed.cloudflare.com/__down?bytes=262144";
const PROBE_TIMEOUT: &str = "25";
/// Данные стоят дольше этого (меньше 1 КБ/с) — поток режут: проверка не ждёт все
/// [`PROBE_TIMEOUT`]. Через рабочий туннель 256 КБ приходят за 1–2 с.
const PROBE_STALL: &str = "8";

/// Запущенный `usque socks`. Уничтожили — процесс остановлен.
pub struct Sidecar {
    upstream: Upstream,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    /// Локальный DPI-релей для HTTP/2; живёт, пока жив WARP.
    _dpi: Option<dpi::Proxy>,
}

impl Sidecar {
    /// Поднимает `usque` в фоне; `notify` слышит, подключился ли туннель. «Подключился»
    /// (`Tunnel::Up`) — только когда через туннель реально прошли данные.
    pub fn start(
        root: &Path,
        ipv6: bool,
        notify: impl Fn(Tunnel) + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let port = socks_port()?;
        let upstream = Upstream {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port,
            auth: Some((token(), token())),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));
        // Откат без пересборки: AXIOM_DPI=off возвращает прежний путь (QUIC/HTTP2).
        let off = dpi_off();
        let engine = if off { None } else { Engine::new(root) };
        if !off && engine.is_none() {
            ciadpi_later(root);
        }
        let dpi = if off {
            None
        } else {
            let slot = engine
                .as_ref()
                .map_or_else(dpi::no_engine, |e| Arc::clone(&e.slot));
            match dpi::Proxy::start(h2_endpoints(root), slot) {
                Ok(proxy) => {
                    eprintln!("warp: DPI-релей {} (HTTP/2)", proxy.addr());
                    Some(proxy)
                }
                Err(err) => {
                    eprintln!("warp: DPI-релей не запустился: {err}");
                    None
                }
            }
        };
        eprintln!(
            "warp: включаю · Axiom {} · {} {} · usque {VERSION} · IPv6 {} · обход DPI: {}",
            crate::update::current_string(),
            std::env::consts::OS,
            std::env::consts::ARCH,
            if ipv6 { "вкл" } else { "выкл" },
            if off {
                "выключен (AXIOM_DPI=off)".to_string()
            } else if let Some(engine) = &engine {
                format!("ciadpi {CIADPI_VERSION}, стратегия {}", engine.name())
            } else {
                "только TLS-split (ciadpi нет)".to_string()
            }
        );
        let run = Run {
            root: root.to_path_buf(),
            ipv6,
            upstream: upstream.clone(),
            stop: Arc::clone(&stop),
            child: Arc::clone(&child),
            dpi_url: dpi.as_ref().map(dpi::Proxy::url),
            engine,
            endpoint: h2_endpoints(root)
                .first()
                .copied()
                .unwrap_or_else(|| SocketAddr::from(([162, 159, 198, 2], 443))),
            way: Way::Direct,
            names: Vec::new(),
            name: 0,
            best: NAMES[0].to_string(),
            foreign: 0,
            generation: Arc::new(AtomicU64::new(0)),
            probe: Arc::new(Mutex::new(Probe::Waiting)),
            notify: Arc::new(notify),
        };
        thread::Builder::new()
            .name("axiom-warp".into())
            .spawn(move || run.supervise())?;
        Ok(Self {
            upstream,
            stop,
            child,
            _dpi: dpi,
        })
    }

    pub fn upstream(&self) -> Upstream {
        self.upstream.clone()
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // ciadpi принадлежит потоку `axiom-warp`: он выйдет, как только usque
        // умрёт, и уберёт ciadpi за собой.
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        eprintln!("warp: выключен");
    }
}

/// Порт для `usque socks`: свободный и для TCP, и для UDP — usque занимает оба.
/// Windows с Hyper-V/WSL резервирует под TCP и под UDP разные диапазоны по 100
/// портов, а свободные порты раздаёт почти подряд: порт от `TcpListener` мог быть
/// закрыт для UDP, и usque падал на каждом перезапуске (`listen udp …: bind:
/// forbidden`, #89). Случайный порт из динамических не застревает внутри такого
/// диапазона, а оба `bind` проверяют, что он открыт.
fn socks_port() -> std::io::Result<u16> {
    use std::hash::{BuildHasher, Hasher};
    let mut last = None;
    for i in 0..256u32 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(i);
        let port = 49152 + u16::try_from(h.finish() % 16384).unwrap_or(0);
        let udp = match std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(udp) => udp,
            Err(err) => {
                last = Some(err);
                continue;
            }
        };
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(_) => {
                drop(udp);
                return Ok(port);
            }
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("нет свободного порта для TCP и UDP")))
}

/// Случайная строка для логина и пароля SOCKS5 к своему `usque`.
fn token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = || {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        h.finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

/// Проверка туннеля в текущем запуске usque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Waiting,
    Passed,
    Failed,
}

/// Чем кончился запуск usque.
enum Outcome {
    /// Сам завершился.
    Exited,
    /// Подряд не подключается.
    Failing,
    /// Подключился, но данные через туннель не идут.
    ProbeFailed,
}

struct Run {
    root: PathBuf,
    /// IPv6 внутри туннеля (настройка «IPv6 через WARP»).
    ipv6: bool,
    upstream: Upstream,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    /// URL локального DPI-релея для HTTP/2; `None` — идём напрямую, как раньше.
    dpi_url: Option<String>,
    /// ciadpi, если он есть; живёт в этом потоке и умирает с ним.
    engine: Option<Engine>,
    /// Endpoint WARP для HTTP/2 (`endpoint_h2_v4:443`): к нему стучимся с именами.
    endpoint: SocketAddr,
    /// Каким путём идём сейчас.
    way: Way,
    /// Имена, на которые endpoint ответил, — для пути напрямую; `name` — текущее.
    names: Vec<String>,
    name: usize,
    /// Имя для обхода через ciadpi: запомненное или первое ответившее.
    best: String,
    /// Сколько раз напрямую endpoint ответил чужим сертификатом (x509).
    foreign: u32,
    /// Номер запуска usque: проверка прежнего запуска не трогает новый.
    generation: Arc<AtomicU64>,
    probe: Arc<Mutex<Probe>>,
    /// Кому сообщать, подключён ли туннель (зовут и из потока проверки).
    notify: Arc<dyn Fn(Tunnel) + Send + Sync>,
}

impl Run {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Держит `usque` запущенным, пока прокси включён: упал — поднимаем снова
    /// с паузой, не подключается или данные не идут — пробуем другой путь.
    fn supervise(mut self) {
        let notify = Arc::clone(&self.notify);
        let notify: &dyn Fn(Tunnel) = &*notify;
        self.begin();
        let mut ipv6 = self.ipv6;
        let mut pause = Duration::from_secs(1);
        // Пауза между путями: растёт с каждым полным кругом, чтобы при глухой
        // блокировке не перезапускать usque каждые пару секунд.
        let mut retry = Duration::from_secs(1);
        while !self.stopped() {
            notify(Tunnel::Connecting);
            let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
            *lock(&self.probe) = Probe::Waiting;
            let Some(stderr) = self.spawn(ipv6) else {
                notify(Tunnel::Down);
                self.sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(30));
                continue;
            };
            let outcome = self.watch(stderr, notify, generation);
            if let Some(mut child) = lock(&self.child).take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if self.stopped() {
                break;
            }
            if *lock(&self.probe) == Probe::Passed {
                pause = Duration::from_secs(1);
                retry = Duration::from_secs(1);
                if self.way == Way::Relay
                    && let Some(engine) = &mut self.engine
                {
                    engine.remember();
                }
            }
            match outcome {
                Outcome::ProbeFailed => {
                    notify(Tunnel::Down);
                    if ipv6 {
                        ipv6 = false;
                        eprintln!(
                            "warp: с IPv6 данные через туннель не идут — до выключения WARP иду по IPv4"
                        );
                    } else if self.next_path() {
                        retry = slower(retry);
                    }
                    self.sleep(retry);
                }
                Outcome::Failing => {
                    if self.next_path() {
                        retry = slower(retry);
                    }
                    self.sleep(retry);
                }
                Outcome::Exited => {
                    eprintln!(
                        "warp: usque завершился — перезапуск через {} с",
                        pause.as_secs()
                    );
                    notify(Tunnel::Down);
                    self.sleep(pause);
                    pause = (pause * 2).min(Duration::from_secs(30));
                }
            }
        }
        if let Some(engine) = &mut self.engine {
            engine.kill();
        }
    }

    /// С чего начать: с пути, которым данные прошли в прошлый раз, иначе — HTTP/2
    /// напрямую с именем, на которое ответит endpoint.
    fn begin(&mut self) {
        let saved = read_path(&self.root);
        if let Some(name) = forced_name() {
            self.best = name;
        } else if let Some((_, name)) = &saved {
            self.best.clone_from(name);
        }
        match saved {
            Some((Way::Relay, _)) if self.dpi_url.is_some() => self.enter(Way::Relay),
            Some((Way::Quic, _)) => self.enter(Way::Quic),
            _ => self.enter(Way::Direct),
        }
    }

    /// Перейти на путь. Напрямую — сперва разом проверяем имена: не ответило ни одно
    /// (endpoint закрыт целиком) — сразу дальше, к обходу DPI.
    fn enter(&mut self, way: Way) {
        match way {
            Way::Direct => {
                self.names = check_names(self.endpoint, &self.candidates());
                self.name = 0;
                self.foreign = 0;
                if let Some(first) = self.names.first() {
                    if !self.names.contains(&self.best) {
                        self.best.clone_from(first);
                    }
                    self.way = Way::Direct;
                    return;
                }
                let next = if self.dpi_url.is_some() {
                    Way::Relay
                } else {
                    Way::Quic
                };
                eprintln!(
                    "warp: endpoint не ответил ни на одно имя — иду {}",
                    describe(next)
                );
                self.enter(next);
            }
            Way::Relay => {
                self.way = Way::Relay;
                self.ensure_engine();
            }
            Way::Quic => self.way = Way::Quic,
        }
    }

    /// Имена для проверки: запомненное — первым, потом [`NAMES`].
    /// `AXIOM_WARP_SNI` оставляет одно — для проверок у тестеров.
    fn candidates(&self) -> Vec<String> {
        if let Some(name) = forced_name() {
            return vec![name];
        }
        let mut list = vec![self.best.clone()];
        for name in NAMES {
            if !list.iter().any(|n| n == name) {
                list.push((*name).to_string());
            }
        }
        list
    }

    /// Имя для текущего запуска usque.
    fn sni(&self) -> &str {
        match self.way {
            Way::Direct => self.names.get(self.name).unwrap_or(&self.best),
            Way::Relay => &self.best,
            // QUIC-сервер на чужое имя отдаёт другой сертификат, и usque его не
            // принимает (`x509: algorithm unimplemented`, 09.12.2026): только родное.
            Way::Quic => MASQUE_SNI,
        }
    }

    /// VPN в режиме TUN (Clash, mihomo) читает имя из ClientHello и ведёт соединение
    /// на настоящий сайт с этим именем: endpoint «отвечает» чужим сертификатом. Тогда
    /// чужие имена бесполезны, и следующим пробуем родное имя WARP — его маршрут
    /// решают правила самого VPN (через прокси он и пропустит WARP).
    fn native_if_rerouted(&mut self) {
        if self.foreign < 2 || self.best == MASQUE_SNI {
            return;
        }
        eprintln!(
            "warp: вместо endpoint WARP отвечают чужие сертификаты (уже {} раза): похоже, VPN в режиме TUN уводит соединение по имени на настоящий сайт — пробую родное имя WARP, его маршрут решают правила VPN",
            self.foreign
        );
        if let Some(i) = self.names.iter().position(|n| n == MASQUE_SNI)
            && i > self.name
        {
            self.names.remove(i);
        }
        if !self.names.iter().any(|n| n == MASQUE_SNI) {
            self.names.insert(self.name + 1, MASQUE_SNI.to_string());
        }
        self.best = MASQUE_SNI.to_string();
    }

    /// ciadpi поднимаем, только когда дошли до обхода DPI.
    fn ensure_engine(&mut self) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        if lock(&engine.slot).is_some() || engine.start() {
            return;
        }
        // Не поднялся с этой стратегией — попробуем следующие.
        for _ in 1..STRATEGIES.len() {
            if engine.rotate() && lock(&engine.slot).is_some() {
                return;
            }
        }
        eprintln!("warp: ciadpi не запускается — остаётся TLS-split релея");
        self.engine = None;
    }

    /// Другой путь: следующее имя напрямую, потом стратегии ciadpi, потом QUIC и
    /// снова проверка имён. `true` — сменился транспорт (пауза растёт).
    fn next_path(&mut self) -> bool {
        match self.way {
            Way::Direct => {
                self.native_if_rerouted();
                if self.name + 1 < self.names.len() {
                    self.name += 1;
                    eprintln!(
                        "warp: не подключается — пробую имя {}",
                        self.names[self.name]
                    );
                    return false;
                }
                let next = if self.dpi_url.is_some() {
                    Way::Relay
                } else {
                    Way::Quic
                };
                eprintln!(
                    "warp: напрямую не вышло ни с одним именем — пробую {}",
                    describe(next)
                );
                self.enter(next);
                false
            }
            Way::Relay => {
                if let Some(engine) = &mut self.engine
                    && engine.rotate()
                {
                    return false;
                }
                eprintln!("warp: не подключается — пробую {}", describe(Way::Quic));
                self.enter(Way::Quic);
                true
            }
            Way::Quic => {
                eprintln!("warp: не подключается — снова проверяю имена для HTTP/2 напрямую");
                self.enter(Way::Direct);
                true
            }
        }
    }

    fn spawn(&self, ipv6: bool) -> Option<ChildStderr> {
        let Some((user, pass)) = &self.upstream.auth else {
            return None;
        };
        let mut cmd = command(&self.root);
        cmd.arg("-c")
            .arg(config(&self.root))
            .args(["socks", "-b", "127.0.0.1", "-p"])
            .arg(self.upstream.port.to_string())
            .args(["-u", user, "-w", pass, "--always-reconnect"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let via = match (self.way, &self.dpi_url) {
            (Way::Relay, Some(url)) => {
                // usque (Go) читает HTTPS_PROXY/HTTP_PROXY; NO_PROXY очищаем,
                // чтобы чужой NO_PROXY не увёл запрос мимо нашего релея.
                cmd.env("HTTPS_PROXY", url)
                    .env("HTTP_PROXY", url)
                    .env("NO_PROXY", "")
                    .arg("--http2");
                match &self.engine {
                    Some(engine) => format!("HTTP/2 через ciadpi ({})", engine.name()),
                    None => "HTTP/2 через TLS-split релея".into(),
                }
            }
            (Way::Direct | Way::Relay, _) => {
                // Напрямую — значит напрямую: чужой прокси из окружения не подхватываем.
                for var in PROXY_VARS {
                    cmd.env_remove(var);
                }
                // Для проверок на машине разработчика: пустить usque через свой прокси
                // (например, мимо VPN в режиме TUN). В выпуске этого нет.
                #[cfg(debug_assertions)]
                if let Ok(url) = std::env::var("AXIOM_WARP_PROXY") {
                    cmd.env("HTTPS_PROXY", &url)
                        .env("HTTP_PROXY", &url)
                        .env("NO_PROXY", "");
                }
                cmd.arg("--http2");
                "HTTP/2 напрямую".into()
            }
            (Way::Quic, _) => "QUIC (UDP 443)".to_string(),
        };
        let sni = self.sni();
        cmd.args(["-s", sni]);
        if !ipv6 {
            cmd.args(["-S", "-d", "9.9.9.9", "-d", "149.112.112.112"]);
        }
        eprintln!(
            "warp: запускаю usque: {via}, имя {sni}, IPv6 {}",
            if ipv6 { "вкл" } else { "выкл" }
        );
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                eprintln!("warp: usque не запустился: {err}");
                return None;
            }
        };
        tie_to_axiom(&child);
        let stderr = child.stderr.take();
        let mut slot = lock(&self.child);
        // Выключили, пока запускали.
        if self.stopped() {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        *slot = Some(child);
        stderr
    }

    /// Читает журнал `usque`, пока тот жив.
    fn watch(&mut self, stderr: ChildStderr, notify: &dyn Fn(Tunnel), generation: u64) -> Outcome {
        let mut fails = 0;
        let mut probing = false;
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            let text = strip_time(&line);
            // Логин и пароль в журнал не пишет и сам usque; на всякий случай — не наше дело их повторять.
            eprintln!("warp: {text}");
            if text.contains("Connected to MASQUE server") {
                fails = 0;
                // Рукопожатие ещё не значит, что данные идут: зелёный щит — только
                // после проверки. Переподключился после пройденной — сразу зелёный.
                if *lock(&self.probe) == Probe::Passed {
                    notify(Tunnel::Up);
                }
                // Проверяем один раз на запуск: дальше usque переподключается сам.
                if !probing {
                    probing = true;
                    // Как только проверка пройдёт — запомнить путь и стратегию ciadpi.
                    let strategy = (self.way == Way::Relay && self.dpi_url.is_some())
                        .then(|| self.engine.as_ref().map(Engine::name))
                        .flatten();
                    self.probe_later(generation, strategy, (self.way, self.sni().to_string()));
                }
            } else if text.contains("Failed to connect tunnel")
                || text.contains("Tunnel connection failed")
            {
                fails += 1;
                notify(Tunnel::Down);
                // Чужой сертификат: по дороге соединение увели на другой сервер.
                if self.way == Way::Direct && text.contains("x509:") {
                    self.foreign += 1;
                }
                // Напрямую имя уже ответило на проверку: не подключился — значит, с
                // этим именем не выйдет, ждать второй неудачи (ещё ~20 с) незачем.
                let limit = if self.way == Way::Direct && *lock(&self.probe) != Probe::Passed {
                    1
                } else {
                    SWITCH_AFTER
                };
                if fails >= limit && !self.stopped() {
                    eprintln!("warp: неудач подряд: {fails}");
                    return Outcome::Failing;
                }
            }
        }
        if *lock(&self.probe) == Probe::Failed {
            Outcome::ProbeFailed
        } else {
            Outcome::Exited
        }
    }

    /// Фоном скачивает через туннель [`PROBE_BYTES`]. Не вышло — убивает этот
    /// запуск usque, и `supervise` берёт другой путь.
    fn probe_later(
        &self,
        generation: u64,
        strategy: Option<&'static str>,
        (way, name): (Way, String),
    ) {
        let root = self.root.clone();
        let saved = saved_strategy(&self.root);
        let (upstream, stop, child) = (
            self.upstream.clone(),
            Arc::clone(&self.stop),
            Arc::clone(&self.child),
        );
        let (current, probe) = (Arc::clone(&self.generation), Arc::clone(&self.probe));
        let notify = Arc::clone(&self.notify);
        let _ = thread::Builder::new()
            .name("axiom-warp-probe".into())
            .spawn(move || {
                // HTTP/2-туннелю нужна секунда, чтобы поднять стек.
                thread::sleep(Duration::from_secs(1));
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let result = probe_tunnel(&upstream);
                if stop.load(Ordering::SeqCst) || current.load(Ordering::SeqCst) != generation {
                    return;
                }
                match result {
                    Ok(text) => {
                        eprintln!("warp: проверка туннеля пройдена: {text}");
                        *lock(&probe) = Probe::Passed;
                        notify(Tunnel::Up);
                        remember_path(&root, way, &name);
                        if let Some(name) = strategy
                            && fs::read_to_string(&saved).unwrap_or_default().trim() != name
                        {
                            let _ = fs::write(&saved, name);
                            eprintln!("warp: стратегия {name} запомнена");
                        }
                    }
                    Err(err) => {
                        eprintln!("warp: проверка туннеля не прошла: {err}");
                        *lock(&probe) = Probe::Failed;
                        if let Some(mut child) = lock(&child).take() {
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                    }
                }
            });
    }

    /// Пауза, которую прерывает выключение.
    fn sleep(&self, total: Duration) {
        let until = Instant::now() + total;
        while !self.stopped() && Instant::now() < until {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Путь словами — для журнала.
fn describe(way: Way) -> &'static str {
    match way {
        Way::Direct => "HTTP/2 напрямую",
        Way::Relay => "HTTP/2 через обход DPI (ciadpi)",
        Way::Quic => "QUIC (UDP 443)",
    }
}

/// `AXIOM_WARP_SNI=<имя>` — ходить к endpoint только с этим именем.
fn forced_name() -> Option<String> {
    std::env::var("AXIOM_WARP_SNI")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| valid_name(v))
}

/// Следующая пауза между путями: вдвое дольше, не больше минуты.
fn slower(retry: Duration) -> Duration {
    let next = (retry * 2).min(Duration::from_secs(60));
    if next != retry {
        eprintln!(
            "warp: путей не нашлось — дальше пробую раз в {} с",
            next.as_secs()
        );
    }
    next
}

/// Скачать через SOCKS5 самого usque [`PROBE_BYTES`] с `speed.cloudflare.com`.
fn probe_tunnel(upstream: &Upstream) -> Result<String, String> {
    let Some((user, pass)) = &upstream.auth else {
        return Err("нет логина SOCKS".into());
    };
    let started = Instant::now();
    // `--fail`: ответ сайта с ошибкой HTTP — код 22, и это тоже «данные идут».
    // Логин и пароль — через stdin (`-K -`), а не в командной строке, которую
    // видят все пользователи компьютера.
    let mut child = crate::update::curl()
        .args(["--fail", "--max-time", PROBE_TIMEOUT, "-K", "-"])
        .args(["--speed-limit", "1024", "--speed-time", PROBE_STALL])
        .arg("--proxy")
        .arg(format!("socks5h://{}:{}", upstream.host, upstream.port))
        .arg(PROBE_URL)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("не удалось запустить curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // Токены — hex, кавычки и экранирование не нужны.
        let _ = writeln!(stdin, "proxy-user = \"{user}:{pass}\"");
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl не завершился: {e}"))?;
    let took = started.elapsed();
    let got = out.stdout.len();
    let code = out.status.code();
    // 22 — сайт ответил ошибкой HTTP: значит, данные через туннель ходят.
    if code == Some(22) || (out.status.success() && got >= PROBE_BYTES) {
        #[allow(clippy::cast_precision_loss)]
        let speed = got as f64 / 1024.0 / took.as_secs_f64().max(0.001);
        return Ok(format!(
            "{} КБ за {:.1} с ({speed:.0} КБ/с)",
            got / 1024,
            took.as_secs_f32()
        ));
    }
    Err(format!(
        "получено {} из {} КБ за {:.1} с, curl код {}: {}",
        got / 1024,
        PROBE_BYTES / 1024,
        took.as_secs_f32(),
        code.map_or_else(|| "?".into(), |c| c.to_string()),
        String::from_utf8_lossy(&out.stderr)
            .trim()
            .lines()
            .last()
            .unwrap_or("")
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn socks_port_is_free_for_tcp_and_udp() {
        for _ in 0..200 {
            let port = socks_port().unwrap();
            let udp = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, port));
            assert!(udp.is_ok(), "порт {port} закрыт для UDP: {udp:?}");
            let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, port));
            assert!(tcp.is_ok(), "порт {port} закрыт для TCP: {tcp:?}");
        }
    }

    #[test]
    fn names_are_valid_and_native_is_last() {
        assert!(NAMES.iter().all(|n| valid_name(n)));
        assert_eq!(NAMES.last(), Some(&MASQUE_SNI));
        let mut sorted = NAMES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), NAMES.len(), "имена повторяются");
        for bad in [
            "",
            "-s",
            ".com",
            "a b",
            "x;y",
            "имя.рф",
            "a
b",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("axiom-warp-path-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(dir(&root)).unwrap();
        root
    }

    #[test]
    fn tunnel_path_is_remembered() {
        let root = temp_root("saved");
        assert_eq!(read_path(&root), None);
        remember_path(&root, Way::Direct, "vk.com");
        assert_eq!(read_path(&root), Some((Way::Direct, "vk.com".into())));
        remember_path(&root, Way::Relay, "www.google.com");
        assert_eq!(
            read_path(&root),
            Some((Way::Relay, "www.google.com".into()))
        );
        for junk in ["", "relay", "tcp vk.com", "direct -s", "direct a b"] {
            fs::write(saved_path(&root), junk).unwrap();
            assert_eq!(read_path(&root), None, "{junk:?}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// Поддельный endpoint WARP: отвечает рукопожатием только на имена из `ok`, на
    /// остальные молчит — как провайдер, который глушит имя.
    fn endpoint(ok: &'static [&'static str]) -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                thread::spawn(move || {
                    let mut got = Vec::new();
                    let mut buf = [0u8; 4096];
                    let mut sni = None;
                    while sni.is_none() {
                        match s.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => got.extend_from_slice(&buf[..n]),
                        }
                        sni = dpi::sni_of(&got);
                    }
                    if sni.is_some_and(|n| ok.contains(&n.as_str())) {
                        let _ = s.write_all(&[0x16, 3, 3, 0, 2, 2, 0]);
                    }
                    thread::sleep(Duration::from_secs(3));
                });
            }
        });
        addr
    }

    #[test]
    fn name_check_keeps_answering_names_in_order() {
        let addr = endpoint(&["vk.com", "mail.ru"]);
        let names: Vec<String> = ["www.google.com", "vk.com", "bad.example", "mail.ru"]
            .map(String::from)
            .to_vec();
        let started = Instant::now();
        assert_eq!(check_names(addr, &names), ["vk.com", "mail.ru"]);
        // Молчащие имена не задерживают: после первого ответа ждём лишь KNOCK_GRACE.
        assert!(
            started.elapsed() < KNOCK_TIME,
            "ждали молчащие имена: {:?}",
            started.elapsed()
        );
    }

    fn test_run(root: &Path, endpoint: SocketAddr, relay: bool) -> Run {
        Run {
            root: root.to_path_buf(),
            ipv6: false,
            upstream: Upstream {
                host: "127.0.0.1".into(),
                port: 1,
                auth: None,
            },
            stop: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(None)),
            dpi_url: relay.then(|| "http://u:p@127.0.0.1:1".to_string()),
            engine: None,
            endpoint,
            way: Way::Direct,
            names: Vec::new(),
            name: 0,
            best: NAMES[0].to_string(),
            foreign: 0,
            generation: Arc::new(AtomicU64::new(0)),
            probe: Arc::new(Mutex::new(Probe::Waiting)),
            notify: Arc::new(|_| {}),
        }
    }

    /// Порядок путей: ответившие имена напрямую → обход DPI → QUIC → снова имена.
    #[test]
    fn paths_go_names_then_relay_then_quic() {
        let root = temp_root("ways");
        let addr = endpoint(&["vk.com", "mail.ru"]);
        let mut run = test_run(&root, addr, true);
        run.begin();
        assert_eq!(run.way, Way::Direct);
        assert_eq!(run.names, ["vk.com", "mail.ru"]);
        assert_eq!(run.sni(), "vk.com");
        // Запомненное имя не ответило — для обхода DPI берём первое ответившее.
        assert_eq!(run.best, "vk.com");
        assert!(!run.next_path());
        assert_eq!((run.way, run.sni()), (Way::Direct, "mail.ru"));
        assert!(!run.next_path());
        assert_eq!((run.way, run.sni()), (Way::Relay, "vk.com"));
        // ciadpi нет: после TLS-split релея — QUIC, это смена транспорта.
        assert!(run.next_path());
        assert_eq!((run.way, run.sni()), (Way::Quic, MASQUE_SNI));
        assert!(run.next_path());
        assert_eq!((run.way, run.sni()), (Way::Direct, "vk.com"));

        // Без релея (AXIOM_DPI=off) после имён — сразу QUIC.
        let mut run = test_run(&root, addr, false);
        run.begin();
        run.next_path();
        run.next_path();
        assert_eq!(run.way, Way::Quic);
        let _ = fs::remove_dir_all(&root);
    }

    /// VPN в режиме TUN уводит чужие имена на настоящие сайты — после двух чужих
    /// сертификатов следующим идёт родное имя, и обход DPI берёт его же.
    #[test]
    fn rerouted_names_fall_back_to_native() {
        let root = temp_root("tun");
        let mut run = test_run(&root, endpoint(&["vk.com", "mail.ru", "github.com"]), true);
        run.begin();
        assert_eq!(run.names, ["github.com", "vk.com", "mail.ru"]);
        run.foreign = 1;
        run.next_path();
        assert_eq!(run.sni(), "vk.com", "одного чужого сертификата мало");
        run.foreign = 2;
        run.next_path();
        assert_eq!(run.sni(), MASQUE_SNI);
        assert_eq!(run.names, ["github.com", "vk.com", MASQUE_SNI, "mail.ru"]);
        run.next_path();
        assert_eq!(run.sni(), "mail.ru");
        run.next_path();
        assert_eq!((run.way, run.sni()), (Way::Relay, MASQUE_SNI));
        let _ = fs::remove_dir_all(&root);
    }

    /// Endpoint не ответил ни на одно имя — проверка не задерживает: сразу обход DPI.
    /// Запомненный путь — первым; запомненное имя проверяется первым.
    #[test]
    fn saved_path_and_dead_endpoint() {
        let root = temp_root("dead");
        let mut run = test_run(&root, endpoint(&[]), true);
        run.begin();
        assert_eq!((run.way, run.sni()), (Way::Relay, NAMES[0]));

        remember_path(&root, Way::Quic, "github.com");
        let mut run = test_run(&root, endpoint(&[]), true);
        run.begin();
        assert_eq!((run.way, run.sni()), (Way::Quic, MASQUE_SNI));
        assert_eq!(
            run.best, "github.com",
            "для HTTP/2 запомненное имя остаётся"
        );

        remember_path(&root, Way::Direct, "mail.ru");
        let mut run = test_run(&root, endpoint(&["vk.com", "mail.ru"]), true);
        run.begin();
        assert_eq!(run.candidates()[0], "mail.ru");
        assert_eq!(run.names, ["mail.ru", "vk.com"]);
        assert_eq!((run.way, run.sni()), (Way::Direct, "mail.ru"));
        let _ = fs::remove_dir_all(&root);
    }

    /// Zip из файлов: `(имя, данные, сжать ли deflate)`.
    fn make_zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate) in files {
            let packed = if *deflate {
                miniz_oxide::deflate::compress_to_vec(data, 6)
            } else {
                data.to_vec()
            };
            let method: u16 = if *deflate { 8 } else { 0 };
            let offset = u32::try_from(out.len()).unwrap();
            let (n, p, s) = (
                u16::try_from(name.len()).unwrap(),
                u32::try_from(packed.len()).unwrap(),
                u32::try_from(data.len()).unwrap(),
            );
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 8]); // время, дата, crc
            out.extend_from_slice(&p.to_le_bytes());
            out.extend_from_slice(&s.to_le_bytes());
            out.extend_from_slice(&n.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&packed);
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&p.to_le_bytes());
            central.extend_from_slice(&s.to_le_bytes());
            central.extend_from_slice(&n.to_le_bytes());
            central.extend_from_slice(&[0; 12]); // extra, комментарий, диск, атрибуты
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = u32::try_from(out.len()).unwrap();
        let cd_size = u32::try_from(central.len()).unwrap();
        out.extend_from_slice(&central);
        let count = u16::try_from(files.len()).unwrap();
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn finds_the_program_in_the_archive() {
        let exe = b"MZ program body ".repeat(500);
        let zip = make_zip(&[
            ("LICENSE", b"MIT", false),
            ("usque_4.2.1/usque.exe", &exe, true),
            ("usque", b"linux build", false),
        ]);
        assert_eq!(unzip(&zip, "usque.exe"), Some(exe));
        assert_eq!(unzip(&zip, "usque"), Some(b"linux build".to_vec()));
        assert_eq!(unzip(&zip, "missing"), None);
        assert_eq!(unzip(b"not a zip at all, definitely not", "usque"), None);
        // Обрезанный архив — не паника, а «нет файла».
        assert_eq!(unzip(&zip[..zip.len() / 2], "usque.exe"), None);
    }

    #[test]
    fn log_lines_read_like_people() {
        assert_eq!(
            strip_time("2026/11/28 01:23:45 Connected to MASQUE server"),
            "Connected to MASQUE server"
        );
        assert_eq!(strip_time("plain line"), "plain line");
        assert_eq!(
            strip_time("2026/11/28 17:43:17 +05 Establishing MASQUE connection"),
            "Establishing MASQUE connection"
        );
        assert_eq!(
            strip_time("2026/11/28 17:43:17 UTC Connected to MASQUE server"),
            "Connected to MASQUE server"
        );
        assert!(
            explain("2026/11/28 01:23:45 Failed to register: 429 Too Many Requests")
                .contains("подождать")
        );
        assert!(
            explain(
                "x\n2026/11/28 01:23:45 dial tcp: lookup api.cloudflareclient.com: no such host"
            )
            .contains("нет связи")
        );
        assert_eq!(explain(""), "usque завершился с ошибкой");
        assert!(
            explain("2026/11/28 01:23:45 x509: certificate signed by unknown authority")
                .contains("чужой сертификат")
        );
    }

    fn tar_one(name: &str, body: &[u8]) -> Vec<u8> {
        let mut tar = vec![0u8; 512];
        tar[..name.len()].copy_from_slice(name.as_bytes());
        tar[100..108].copy_from_slice(b"0000644\0");
        tar[124..136].copy_from_slice(format!("{o:011o}\0", o = body.len()).as_bytes());
        tar[156] = b'0';
        tar.extend_from_slice(body);
        tar.resize(512 + body.len().div_ceil(512) * 512, 0);
        tar.extend_from_slice(&[0u8; 1024]);
        tar
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
        out.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(data, 6));
        out.extend_from_slice(&[0u8; 8]);
        out
    }

    #[test]
    fn reads_ciadpi_from_tar_gz() {
        let body = b"ELF ciadpi ".repeat(100);
        let tgz = gzip(&tar_one("ciadpi-x86_64", &body));
        let tar = gunzip(&tgz).unwrap();
        assert_eq!(
            untar(&tar, "ciadpi-x86_64").as_deref(),
            Some(body.as_slice())
        );
        assert_eq!(untar(&tar, "missing"), None);
    }

    #[test]
    fn pinned_ciadpi_asset() {
        if let Some(asset) = &CIADPI {
            assert!(asset.file.contains("17.3"));
            assert_eq!(asset.sha256.len(), 64);
            assert!(asset.member.starts_with("ciadpi"));
        }
    }

    /// Windows: fake на этой системе чаще ломает рукопожатие, чем помогает,
    /// поэтому сперва перебираем стратегии без него. Имена не должны повторяться:
    /// по имени стратегия запоминается и ищется в списке.
    #[cfg(windows)]
    #[test]
    fn windows_strategies_try_fake_free_first() {
        let fake = |s: &Strategy| s.args.contains(&"--fake");
        assert!(
            STRATEGIES.iter().any(|s| !fake(s)),
            "нет ни одной стратегии без fake"
        );
        let mut fake_seen = false;
        for strategy in STRATEGIES {
            if fake(strategy) {
                fake_seen = true;
            } else {
                assert!(
                    !fake_seen,
                    "стратегия без fake стоит после fake: {}",
                    strategy.name
                );
            }
        }

        let mut names: Vec<&str> = STRATEGIES
            .iter()
            .chain(REGISTER_EXTRA)
            .map(|s| s.name)
            .collect();
        let all = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all, "имена стратегий повторяются");
    }

    #[test]
    fn credentials_are_random() {
        let (a, b) = (token(), token());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn pinned_asset_for_this_system() {
        if let Some(asset) = &ASSET {
            assert!(asset.file.contains(VERSION));
            assert_eq!(asset.sha256.len(), 64);
        }
    }

    #[test]
    fn certificate_errors_are_told_from_network_ones() {
        assert!(cert_error(
            "curl код 60 за 1 с (напрямую): curl: (60) schannel: SEC_E_UNTRUSTED_ROOT (0x80090325)"
        ));
        assert!(cert_error(
            "curl код 35 за 0 с (напрямую): curl: (35) schannel: next InitializeSecurityContext failed: CRYPT_E_NO_REVOCATION_CHECK (0x80092012)"
        ));
        assert!(!cert_error(
            "curl код 28 за 15 с (напрямую): curl: (28) Connection timed out"
        ));
        assert!(!cert_error(
            "curl код 35 за 10 с (напрямую): curl: (35) Recv failure: Connection reset by peer"
        ));
    }

    /// Журнал тестера с 0.7.5 (сокращён): WARP через ciadpi, рукопожатие ушло, ответа нет.
    const JOURNAL: &str = "\
=== Axiom 0.7.5 · windows · 2026-12-10 18:21:33 UTC ===
система: Windows 10 (сборка 19045, 22H2) · WebView2 158.0.4370.61
блокировка рекламы: списки готовы за 590 мс
warp: DPI-релей 127.0.0.1:58024 (HTTP/2)
warp: включаю · Axiom 0.7.5 · windows x86_64 · usque 4.2.1 · IPv6 выкл · обход DPI: ciadpi 0.17.3, стратегия disorder-fake
warp: запускаю usque: HTTP/2 через ciadpi (disorder-fake), IPv6 выкл
warp: Hint: l4-socks is faster for TCP-only SOCKS use cases.
warp: HTTP/2 mode enabled. See github.com
warp: SOCKS proxy listening on 127.0.0.1:59128
warp: Establishing MASQUE connection to 162.159.198.2:443
dpi: cloudflareaccess.com → 127.0.0.1:58025 (ciadpi, ClientHello 1546 Б)
warp: SOCKS TCP handle from 127.0.0.1:62327 failed: dial: lookup a.example on 9.9.9.9:53: no such host
warp: SOCKS TCP handle from 127.0.0.1:62328 failed: dial: lookup b.example on 9.9.9.9:53: no such host
warp: SOCKS TCP handle from 127.0.0.1:62329 failed: connect tcp 1.2.3.4:443: operation timed out
dpi: cloudflareaccess.com (ciadpi) закрыто через 17.9 с: ↑1.5 КБ ↓0 Б
warp: выключен
=== Axiom 0.7.5 · windows · 2026-12-10 19:00:00 UTC ===
система: Windows 10 (сборка 19045, 22H2) · WebView2 158.0.4370.61
ссылка без клика: tg:
";

    #[test]
    fn journal_keeps_warp_lines_without_noise_and_sites() {
        let journal = Journal::read(JOURNAL);
        let text = journal.lines.join("\n");
        assert_eq!(
            journal.lines.first().map(String::as_str),
            Some("— запуск Axiom 0.7.5 · windows · 2026-12-10 18:21:33 UTC —")
        );
        assert!(text.contains("warp: включаю · Axiom 0.7.5"));
        assert!(text.contains("dpi: cloudflareaccess.com (ciadpi) закрыто через 17.9 с"));
        for gone in [
            "Hint:",
            "mode enabled",
            "listening on",
            "a.example",
            "b.example",
            "1.2.3.4",
            "блокировка рекламы",
            "система:",
            "=== Axiom",
            "ссылка",
        ] {
            assert!(!text.contains(gone), "{gone}: {text}");
        }
        assert!(text.contains(
            "warp: соединения сайтов через туннель не открылись (3): \
             2 × dial: lookup <сайт> on 9.9.9.9:53: no such host; \
             1 × connect tcp <адрес>: operation timed out"
        ));
        // Сводка — на своём месте, до строки, которая шла после неудач.
        let summary = text.find("не открылись").unwrap();
        assert!(summary < text.find("закрыто через").unwrap());
        // Включение начинается с заголовка запуска; в последнем запуске WARP не было.
        assert_eq!(journal.start, Some(0));
        assert!(!journal.current);
        let at = crate::reports::answers::parse_utc("2026-12-10 18:21:33 UTC").unwrap();
        assert_eq!(journal.run, Some(at));
        assert!(journal.recent(at + 3600));
        assert!(!journal.recent(at + REPORT_RECENT + 1));
        // WARP в последнем запуске — всегда «недавно».
        let now = Journal::read(&format!("{JOURNAL}warp: включаю · Axiom 0.7.5\n"));
        assert!(now.current);
        assert!(now.recent(at + 30 * 24 * 3600));
        assert!(
            Journal::read("=== Axiom 0.7.5 · windows · 2026-12-10 19:00:00 UTC ===\n")
                .lines
                .is_empty()
        );
    }

    #[test]
    fn tunnel_failures_lose_sites_but_keep_dns() {
        assert_eq!(
            tunnel_failure(
                "warp: SOCKS TCP handle from 127.0.0.1:1 failed: dial: lookup x.example on 2620:fe::9: read udp [2606:4700:110::1]:5353->[2620:fe::9]:53: i/o timeout"
            )
            .as_deref(),
            Some("dial: lookup <сайт> on 2620:fe::9: read udp <адрес>: i/o timeout")
        );
        assert_eq!(tunnel_failure("warp: Connected to MASQUE server"), None);
        assert!(is_address("172.16.0.2:53212->9.9.9.9:53"));
        assert!(!is_address("timeout"));
        assert!(!is_address("dead.beef"));
    }

    #[test]
    fn long_journal_keeps_start_of_last_run_and_its_end() {
        let mut raw = String::from("=== Axiom 0.7.6 · windows · 2026-12-11 08:00:00 UTC ===\n");
        for i in 0..300 {
            raw.push_str(&format!("warp: старое включение, строка {i}\n"));
        }
        raw.push_str("warp: включаю · Axiom 0.7.6 · windows x86_64\n");
        raw.push_str("warp: имя www.google.com: ответ за 0.12 с\n");
        for i in 0..2000 {
            raw.push_str(&format!(
                "warp: Failed to connect tunnel: попытка {i:04}, Connect \"cloudflareaccess.com\": EOF\n"
            ));
        }
        raw.push_str("warp: последняя строка\n");
        let journal = Journal::read(&raw);
        for budget in [REPORT_BUDGET, COPY_BUDGET, 2048] {
            let lines = journal.fit(budget);
            let text = lines.join("\n");
            assert!(text.len() < budget, "{} > {budget}", text.len());
            assert!(text.contains("warp: имя www.google.com: ответ"), "{budget}");
            assert!(text.ends_with("warp: последняя строка"));
            assert!(lines[0].starts_with("… пропущено строк: "), "{}", lines[0]);
            assert!(text.contains("попытка 1999"));
            assert!(!text.contains("попытка 0500,"));
            assert!(
                lines
                    .iter()
                    .filter(|l| l.starts_with("… пропущено"))
                    .count()
                    == 2
            );
        }
        // Влезает целиком — как есть.
        let short = Journal::read(JOURNAL);
        assert_eq!(short.fit(REPORT_BUDGET), short.lines);
    }
}

#[cfg(test)]
#[path = "warp_stress.rs"]
mod stress;
