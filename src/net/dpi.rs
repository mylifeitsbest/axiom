//! Обход DPI без root: локальный HTTP CONNECT-прокси для HTTP/2-соединения usque.
//!
//! Зачем он нужен. `usque` в режиме `--http2` открывает TLS к endpoint WARP
//! (`162.159.198.2:443`, SNI `consumer-masque.cloudflareclient.com`), а внутри
//! HTTP/2 просит `https://cloudflareaccess.com`. Если поставить обычный прокси,
//! `CONNECT` уйдёт на `cloudflareaccess.com`, сертификат окажется чужим и
//! проверка ключа endpoint в `config.json` не пройдёт.
//!
//! Поэтому прокси:
//! - принимает `CONNECT` от usque и для WARP-имён сам идёт на endpoint из
//!   `config.json` (по умолчанию `162.159.198.2`), сохраняя SNI и pinning;
//! - режет первый TLS ClientHello на несколько TLS-записей, чтобы DPI не увидел
//!   SNI целиком. Это законный TLS: сервер собирает handshake из записей;
//! - если рядом есть `ciadpi` (ByeDPI), fake/split делает он: релей только
//!   подменяет authority на endpoint и открывает к нему SOCKS-соединение;
//! - умеет `disorder`: первую часть отправляет с TTL 1, чтобы она дошла до DPI,
//!   но не до сервера, а TCP потом повторяет её обычным TTL (как ByeDPI);
//! - для каждого соединения выбирает случайный endpoint и порт из небольшого
//!   списка (`162.159.198.2/.3`, `443/8443`) — «хаотичный» свитчинг;
//! - каждое соединение обслуживает свой поток; внутри соединения записи идут
//!   по порядку, иначе TLS сломается.
//!
//! Чего здесь нет и быть не может без CAP_NET_RAW/nfqueue: поддельных IP,
//! checksum, TCP timestamp и работы с QUIC Initial. Это осознанно user-space
//! обход для TCP/HTTP/2, а не полный `nfqws`.

use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Адрес локального ciadpi (SOCKS5). Общий с `warp`: при смене стратегии ciadpi
/// перезапускается на новом порту, и релей сразу ходит к новому.
pub type EngineSlot = Arc<Mutex<Option<SocketAddr>>>;

/// Пустой слот: релей сам режет ClientHello, без ciadpi.
pub fn no_engine() -> EngineSlot {
    Arc::new(Mutex::new(None))
}

fn engine_now(slot: &EngineSlot) -> Option<SocketAddr> {
    *slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Больше заголовка CONNECT не читаем.
const MAX_HEAD: usize = 16 * 1024;
/// TLS-запись больше этого не бывает (16 КБ + запас).
const MAX_TLS: usize = 20 * 1024;
/// Сколько соединений одновременно обслуживаем. С запасом: usque открывает
/// одно-два, а молчащие соединения держат место до [`FIRST_TIMEOUT`].
const MAX_CONN: usize = 256;
/// Сколько ждать CONNECT от usque и первый TLS-рекорд.
const FIRST_TIMEOUT: Duration = Duration::from_secs(10);
/// Сколько ждать TCP до endpoint.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
/// Размер буфера перекачки.
const PUMP_BUF: usize = 32 * 1024;
/// Сколько ждать первого ответа endpoint WARP после ClientHello. Cloudflare отвечает
/// за доли секунды; если ClientHello проглотили по дороге, провайдер рвёт соединение
/// сам лишь через ~20 с (журналы 09.12.2026) — столько ждать незачем.
const SILENCE: Duration = if cfg!(test) {
    Duration::from_millis(700)
} else {
    Duration::from_secs(8)
};
/// Размер записи с ClientHello у usque 4.2.1 (Go, ключ X25519MLKEM768): 1546 Б, два
/// TCP-сегмента. Проверочный ClientHello добиваем до того же размера.
pub(super) const USQUE_HELLO: usize = 1546;

/// Что сделать с первым ClientHello.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Strategy {
    /// Разбить в середине SNI: две TLS-записи.
    Split,
    /// Разбить на четыре части внутри SNI.
    Multi,
    /// Разбить сразу после заголовка handshake.
    SplitOne,
    /// Как Split, но первую запись отправить с TTL 1.
    Disorder,
}

impl Strategy {
    /// Без «не трогать»: соединение без нарезки при живом DPI просто рвётся.
    const ALL: [Self; 4] = [
        Self::Multi,
        Self::Split,
        Self::SplitOne,
        // Disorder — запасной: на некоторых сетях TTL-трюк рвёт соединение.
        Self::Disorder,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Split => "split",
            Self::Multi => "multi",
            Self::SplitOne => "split1",
            Self::Disorder => "disorder",
        }
    }
}

/// Запущенный локальный прокси. Пока объект жив, слушатель работает.
pub struct Proxy {
    addr: SocketAddr,
    url: String,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Proxy {
    /// Поднимает прокси на `127.0.0.1` со случайным портом.
    /// `endpoints` — куда вести WARP-имена (обычно `.2:443`, `.2:8443`, …); для
    /// скачивания с GitHub список пуст — WARP-имён там нет.
    pub fn start(endpoints: Vec<SocketAddr>, engine: EngineSlot) -> io::Result<Self> {
        // Блокирующий accept: поток спит, пока нет соединений. Остановку будит
        // соединение из `Drop`. Раньше слушатель опрашивался 25 раз в секунду всё
        // время, пока включён WARP.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let (user, pass) = (token(), token());
        let auth = format!("Basic {}", base64(format!("{user}:{pass}").as_bytes()));
        let last = format!("http://{user}:{pass}@{addr}");
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(State {
            endpoints,
            engine,
            auth,
            stop: Arc::clone(&stop),
            live: AtomicUsize::new(0),
            next_strategy: AtomicUsize::new(0),
        });
        let thread = thread::Builder::new()
            .name("axiom-dpi".into())
            .spawn(move || accept_loop(listener, state))?;
        Ok(Self {
            addr,
            url: last,
            stop,
            thread: Some(thread),
        })
    }

    /// URL для `HTTPS_PROXY`/`HTTP_PROXY`: `http://user:pass@127.0.0.1:port`.
    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Адрес слушателя (для логов и тестов).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Разбудить accept: он увидит флаг и выйдет. Не достучались — не ждём поток:
        // он спит в accept, и join повесил бы того, кто закрывает прокси.
        let woke = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200))
            .map(|wake| {
                let _ = wake.shutdown(Shutdown::Both);
            })
            .is_ok();
        if let Some(thread) = self.thread.take()
            && woke
        {
            let _ = thread.join();
        }
    }
}

struct State {
    endpoints: Vec<SocketAddr>,
    /// Локальный SOCKS-движок (ciadpi/ByeDPI), если он есть.
    engine: EngineSlot,
    /// Ожидаемый заголовок `Proxy-Authorization` целиком.
    auth: String,
    stop: Arc<AtomicBool>,
    live: AtomicUsize,
    next_strategy: AtomicUsize,
}

fn accept_loop(listener: TcpListener, state: Arc<State>) {
    while !state.stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                if state.stop.load(Ordering::Relaxed) {
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
                if state.live.fetch_add(1, Ordering::SeqCst) >= MAX_CONN {
                    state.live.fetch_sub(1, Ordering::SeqCst);
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                }
                let worker = Arc::clone(&state);
                if thread::Builder::new()
                    .name("axiom-dpi-conn".into())
                    .spawn(move || {
                        let _ = handle(stream, &worker);
                        worker.live.fetch_sub(1, Ordering::SeqCst);
                    })
                    .is_err()
                {
                    state.live.fetch_sub(1, Ordering::SeqCst);
                }
            }
            // Кончились дескрипторы и т. п.: не крутиться вхолостую.
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn handle(mut client: TcpStream, state: &State) -> io::Result<()> {
    // Когда слушатель был неблокирующим, на Windows принятое соединение наследовало
    // это (на Linux — нет): первое же чтение давало WSAEWOULDBLOCK (10035), и релей
    // бросал каждое соединение. Явно оставляем сокет блокирующим.
    client.set_nonblocking(false)?;
    client.set_nodelay(true)?;
    client.set_read_timeout(Some(FIRST_TIMEOUT))?;

    let (head, rest) = read_head(&mut client)?;
    let Some((host, port)) = parse_connect(&head) else {
        let _ = respond(&mut client, "400 Bad Request");
        return Ok(());
    };
    if !authorized(&head, &state.auth) {
        let _ = respond(&mut client, "407 Proxy Authentication Required");
        return Ok(());
    }

    let started = Instant::now();
    // Движок берём один раз на соединение: если ciadpi сменится посреди, это
    // соединение доживёт со старым, следующее пойдёт через новый.
    let engine = engine_now(&state.engine);
    let (mut upstream, target) = match connect_target(&host, port, state, engine) {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!(
                "dpi: {host}:{port}: не соединился{} за {} мс: {err}",
                if engine.is_some() {
                    " через ciadpi"
                } else {
                    ""
                },
                started.elapsed().as_millis()
            );
            let _ = respond(&mut client, "502 Bad Gateway");
            return Ok(());
        }
    };
    upstream.set_nodelay(true)?;
    respond(&mut client, "200 Connection Established")?;

    client.set_read_timeout(Some(FIRST_TIMEOUT))?;
    let (record, extra) = match read_first_record(&mut client, rest) {
        Ok(first) => first,
        Err(err) => {
            eprintln!("dpi: {host}: клиент не прислал ClientHello: {err}");
            return Ok(());
        }
    };
    client.set_read_timeout(None)?;

    let strategy = choose_strategy(state);
    if let Err(err) = send_first(&mut upstream, &record, strategy, engine.is_some()) {
        eprintln!("dpi: {host}: ClientHello не ушёл: {err}");
        return Ok(());
    }
    let how = if engine.is_some() {
        "ciadpi"
    } else {
        strategy.name()
    };
    // Имя в ClientHello — главное для разбора: провайдеры глушат endpoint WARP
    // по имени `consumer-masque.cloudflareclient.com`.
    let sni = sni_of(&record)
        .map(|name| format!("SNI {name}, "))
        .unwrap_or_default();
    eprintln!(
        "dpi: {host} → {target} ({how}, {sni}ClientHello {} Б)",
        record.len()
    );

    let (client_read, client_write) = (client.try_clone()?, client);
    let (up_read, up_write) = (upstream.try_clone()?, upstream);
    let a = thread::Builder::new()
        .name("axiom-dpi-up".into())
        .spawn(move || pump(client_read, up_write, extra))?;
    // Первого ответа endpoint WARP ждём не дольше SILENCE: молчит — рвём сами, и usque
    // сразу пробует другой путь, а не ждёт обрыва от провайдера.
    let first = if is_warp_host(&host) {
        first_answer(&up_read)
    } else {
        Answer::Data(Vec::new())
    };
    let down = match first {
        Answer::Data(first) => {
            if first.first() == Some(&0x15) {
                eprintln!("dpi: {host}: сервер ответил TLS-alert — ClientHello дошёл испорченным");
            }
            let b = thread::Builder::new()
                .name("axiom-dpi-down".into())
                .spawn(move || pump(up_read, client_write, first))?;
            b.join().unwrap_or_default()
        }
        Answer::Silent => {
            eprintln!(
                "dpi: {host}: сервер молчит {:.0} с после ClientHello — его глушат по дороге, рву соединение",
                SILENCE.as_secs_f32()
            );
            let _ = up_read.shutdown(Shutdown::Both);
            let _ = client_write.shutdown(Shutdown::Both);
            Pumped::default()
        }
        Answer::Closed(error) => {
            let _ = up_read.shutdown(Shutdown::Both);
            let _ = client_write.shutdown(Shutdown::Both);
            Pumped {
                bytes: 0,
                error: Some(error.unwrap_or_else(|| "сервер закрыл соединение, не ответив".into())),
            }
        }
    };
    let up = a.join().unwrap_or_default();
    // Итог соединения — главное для разбора: «↓ около 16 КБ и обрыв» значит,
    // что DPI пропустил рукопожатие, но режет поток (нужна другая стратегия).
    eprintln!(
        "dpi: {host} ({how}) закрыто через {:.1} с: ↑{} ↓{}",
        started.elapsed().as_secs_f32(),
        size(up.bytes + record.len() as u64),
        size(down.bytes),
    );
    // Ошибки со стороны клиента (usque, curl закрыли соединение) — обычное дело;
    // в журнал — только обрыв на пути от сервера.
    if let Some(err) = down.error {
        eprintln!("dpi: {host}: обрыв: {err}");
    }
    Ok(())
}

/// `1.2 КБ`, `3.4 МБ` — для журнала.
fn size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} Б")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} КБ", b / 1024.0)
    } else {
        format!("{:.1} МБ", b / 1024.0 / 1024.0)
    }
}

fn choose_strategy(state: &State) -> Strategy {
    let n = state.next_strategy.fetch_add(1, Ordering::Relaxed);
    Strategy::ALL[n % Strategy::ALL.len()]
}

fn is_warp_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(
        host.as_str(),
        "cloudflareaccess.com"
            | "consumer-masque.cloudflareclient.com"
            | "consumer-masque-proxy.cloudflareclient.com"
    )
}

/// WARP-имена ведём на endpoint из пула (сохраняя SNI), остальные — как обычно.
/// Есть ciadpi — всё идёт через него: и WARP, и регистрация, и скачивание.
/// Вместе с соединением — куда оно на самом деле ведёт (для журнала).
fn connect_target(
    host: &str,
    port: u16,
    state: &State,
    engine: Option<SocketAddr>,
) -> io::Result<(TcpStream, String)> {
    if is_warp_host(host) {
        let (stream, addr) = match engine {
            Some(engine) => connect_via_engine(engine, &state.endpoints)?,
            None => connect_any(&state.endpoints)?,
        };
        return Ok((stream, addr.to_string()));
    }
    if let Some(engine) = engine {
        return socks_connect(engine, &Target::Name(host, port))
            .map(|stream| (stream, format!("{host}:{port}")));
    }
    let mut last = None;
    for addr in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok((stream, addr.to_string())),
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "адрес не разрешился")))
}

/// Через локальный ByeDPI/ciadpi: он сам делает fake/split, нам остаётся
/// попросить его открыть TCP к endpoint. Mapping authority → endpoint уже сделан.
fn connect_via_engine(
    engine: SocketAddr,
    endpoints: &[SocketAddr],
) -> io::Result<(TcpStream, SocketAddr)> {
    let mut last = None;
    for addr in shuffled(endpoints) {
        match socks_connect(engine, &Target::Addr(addr)) {
            Ok(stream) => return Ok((stream, addr)),
            Err(err) => {
                eprintln!("dpi: ciadpi → {addr}: {err}");
                last = Some(err);
            }
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "движок не ответил")))
}

/// Куда просим ciadpi соединиться: адрес или имя (его разрешит сам ciadpi).
enum Target<'a> {
    Addr(SocketAddr),
    Name(&'a str, u16),
}

fn socks_connect(engine: SocketAddr, target: &Target<'_>) -> io::Result<TcpStream> {
    let mut stream = TcpStream::connect_timeout(&engine, CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(CONNECT_TIMEOUT))?;
    stream.write_all(&[5, 1, 0])?;
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply)?;
    if reply != [5, 0] {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SOCKS5 auth",
        ));
    }
    let mut request = vec![5, 1, 0];
    let port = match *target {
        Target::Addr(addr) => {
            match addr.ip() {
                IpAddr::V4(ip) => {
                    request.push(1);
                    request.extend_from_slice(&ip.octets());
                }
                IpAddr::V6(ip) => {
                    request.push(4);
                    request.extend_from_slice(&ip.octets());
                }
            }
            addr.port()
        }
        Target::Name(host, port) => {
            let name = host.as_bytes();
            let len = u8::try_from(name.len())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "слишком длинное имя"))?;
            request.push(3);
            request.push(len);
            request.extend_from_slice(name);
            port
        }
    };
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request)?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head)?;
    if head[0] != 5 || head[1] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            format!("ciadpi не соединился (SOCKS5 код {})", head[1]),
        ));
    }
    match head[3] {
        1 => {
            let mut addr = [0u8; 4];
            stream.read_exact(&mut addr)?;
        }
        4 => {
            let mut addr = [0u8; 16];
            stream.read_exact(&mut addr)?;
        }
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len)?;
            let mut addr = vec![0u8; usize::from(len[0])];
            stream.read_exact(&mut addr)?;
        }
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "SOCKS5 atyp")),
    }
    let mut port = [0u8; 2];
    stream.read_exact(&mut port)?;
    stream.set_read_timeout(None)?;
    Ok(stream)
}

fn shuffled(endpoints: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut out = endpoints.to_vec();
    let mut seed = random_u64();
    for i in (1..out.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed as usize) % (i + 1);
        out.swap(i, j);
    }
    out
}

/// Пробует endpoint в случайном порядке: и адрес, и порт меняются от попытки.
fn connect_any(endpoints: &[SocketAddr]) -> io::Result<(TcpStream, SocketAddr)> {
    let mut last = None;
    for addr in shuffled(endpoints) {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok((stream, addr)),
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "нет доступного endpoint")))
}

fn respond(client: &mut TcpStream, status: &str) -> io::Result<()> {
    if status.starts_with("200") {
        client.write_all(format!("HTTP/1.1 {status}\r\n\r\n").as_bytes())?;
    } else {
        client.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n").as_bytes())?;
    }
    client.flush()
}

fn read_head(client: &mut TcpStream) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            let end = pos.saturating_add(4);
            let head = buf.get(..end).unwrap_or_default().to_vec();
            let rest = buf.get(end..).unwrap_or_default().to_vec();
            return Ok((head, rest));
        }
        if buf.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "CONNECT слишком длинный",
            ));
        }
        let n = client.read(&mut tmp)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "CONNECT оборвался",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn parse_connect(head: &[u8]) -> Option<(String, u16)> {
    let text = std::str::from_utf8(head).ok()?;
    let line = text.lines().next()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if !method.eq_ignore_ascii_case("CONNECT") {
        return None;
    }
    let (host, port) = if let Some(rest) = target.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = rest.strip_prefix(':')?;
        (host, port)
    } else {
        let (host, port) = target.rsplit_once(':')?;
        if host.contains(':') {
            return None;
        }
        (host, port)
    };
    let port = port.parse().ok()?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_owned(), port))
}

fn authorized(head: &[u8], expected: &str) -> bool {
    let Ok(text) = std::str::from_utf8(head) else {
        return false;
    };
    text.lines().skip(1).any(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        name.trim().eq_ignore_ascii_case("proxy-authorization")
            && value.trim().eq_ignore_ascii_case(expected)
    })
}

/// Reads one TLS record, preserving bytes that уже пришли вместе с CONNECT.
fn read_first_record(client: &mut TcpStream, mut rest: Vec<u8>) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut tmp = [0u8; 4096];
    while rest.len() < 5 {
        let n = client.read(&mut tmp)?;
        if n == 0 {
            return Ok((rest, Vec::new()));
        }
        rest.extend_from_slice(&tmp[..n]);
    }
    let Some(length) = rest.get(3..5).and_then(be16) else {
        return Ok((rest, Vec::new()));
    };
    let full = usize::from(length).saturating_add(5);
    if full > MAX_TLS {
        return Ok((rest, Vec::new()));
    }
    while rest.len() < full {
        let n = client.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        rest.extend_from_slice(&tmp[..n]);
    }
    let end = full.min(rest.len());
    let record = rest.drain(..end).collect();
    Ok((record, rest))
}

/// Первую запись режем по стратегии; если это не TLS ClientHello — отдаём как есть.
fn send_first(
    upstream: &mut TcpStream,
    record: &[u8],
    strategy: Strategy,
    engine: bool,
) -> io::Result<()> {
    if engine || record.len() < 6 || record[0] != 0x16 {
        upstream.write_all(record)?;
        return Ok(());
    }
    let version = [record[1], record[2]];
    let payload = &record[5..];
    let positions = split_positions(payload, strategy);
    if positions.is_empty() {
        upstream.write_all(record)?;
        return Ok(());
    }
    let ttl = upstream.ttl().unwrap_or(64);
    for (i, part) in records(payload, version, &positions)
        .into_iter()
        .enumerate()
    {
        if strategy == Strategy::Disorder && i == 0 {
            // Первая часть уходит с TTL 1: DPI её видит, сервер — нет.
            // TCP повторит её позже с обычным TTL, и сервер соберёт handshake.
            let _ = upstream.set_ttl(1);
            upstream.write_all(&part)?;
            let _ = upstream.set_ttl(ttl);
            thread::sleep(Duration::from_millis(1));
        } else {
            upstream.write_all(&part)?;
        }
    }
    Ok(())
}

/// Позиции разрезов внутри payload TLS-записи.
fn split_positions(payload: &[u8], strategy: Strategy) -> Vec<usize> {
    if payload.len() < 8 || payload.first() != Some(&1) {
        return Vec::new();
    }
    let sni = find_sni(payload);
    let mid = match sni {
        Some((start, len)) if len > 0 => start.saturating_add(len / 2),
        _ => payload.len() / 2,
    };
    let mut positions = match strategy {
        Strategy::Split | Strategy::Disorder => vec![mid],
        Strategy::SplitOne => vec![6.min(payload.len() / 2)],
        Strategy::Multi => match sni {
            Some((start, len)) if len >= 3 => vec![
                start.saturating_add(1),
                start.saturating_add(len / 2),
                start.saturating_add(len.saturating_sub(1)),
            ],
            _ => vec![payload.len() / 3, payload.len() * 2 / 3],
        },
    };
    positions.retain(|p| *p > 0 && *p < payload.len());
    positions.sort_unstable();
    positions.dedup();
    positions
}

/// Собирает TLS-записи из payload по позициям.
fn records(payload: &[u8], version: [u8; 2], positions: &[usize]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut start = 0;
    for &pos in positions {
        if pos <= start || pos >= payload.len() {
            continue;
        }
        out.push(record(&payload[start..pos], version));
        start = pos;
    }
    if start < payload.len() {
        out.push(record(&payload[start..], version));
    }
    if out.is_empty() {
        out.push(record(payload, version));
    }
    out
}

fn record(payload: &[u8], version: [u8; 2]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(5));
    out.push(0x16);
    out.extend_from_slice(&version);
    let len = u16::try_from(payload.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Имя (SNI) из записи с ClientHello целиком, с заголовком записи.
pub(super) fn sni_of(record: &[u8]) -> Option<String> {
    let payload = record.get(5..)?;
    let (at, len) = find_sni(payload)?;
    let name = payload.get(at..at.checked_add(len)?)?;
    Some(String::from_utf8_lossy(name).into_owned())
}

/// SNI в ClientHello: `(начало имени, длина)` относительно payload записи.
fn find_sni(payload: &[u8]) -> Option<(usize, usize)> {
    if payload.len() < 4 || payload[0] != 1 {
        return None;
    }
    let body_len = be24(payload.get(1..4)?)?;
    let body = payload.get(4..4usize.saturating_add(body_len))?;
    let mut p = 2usize.checked_add(32)?; // version + random
    let sid = usize::from(*body.get(p)?);
    p = p.checked_add(1)?.checked_add(sid)?;
    let cs = usize::from(be16(body.get(p..p.checked_add(2)?)?)?);
    p = p.checked_add(2)?.checked_add(cs)?;
    let comp = usize::from(*body.get(p)?);
    p = p.checked_add(1)?.checked_add(comp)?;
    let ext_len = usize::from(be16(body.get(p..p.checked_add(2)?)?)?);
    p = p.checked_add(2)?;
    let end = p.checked_add(ext_len)?.min(body.len());
    while p.checked_add(4)? <= end {
        let typ = be16(body.get(p..p.checked_add(2)?)?)?;
        let len_start = p.checked_add(2)?;
        let len_end = p.checked_add(4)?;
        let len = usize::from(be16(body.get(len_start..len_end)?)?);
        p = p.checked_add(4)?;
        let ext = body.get(p..p.checked_add(len)?.min(end))?;
        if typ == 0 {
            return sni_in_ext(ext)
                .map(|(start, n)| (4usize.saturating_add(p).saturating_add(start), n));
        }
        p = p.checked_add(len)?;
    }
    None
}

fn sni_in_ext(ext: &[u8]) -> Option<(usize, usize)> {
    let list_len = usize::from(be16(ext.get(..2)?)?);
    let end = 2usize.checked_add(list_len)?.min(ext.len());
    let mut p = 2usize;
    while p.checked_add(3)? <= end {
        let typ = *ext.get(p)?;
        let len_start = p.checked_add(1)?;
        let len_end = p.checked_add(3)?;
        let len = usize::from(be16(ext.get(len_start..len_end)?)?);
        p = p.checked_add(3)?;
        let name = ext.get(p..p.checked_add(len)?.min(end))?;
        if typ == 0 {
            return Some((p, name.len()));
        }
        p = p.checked_add(len)?;
    }
    None
}

fn be16(bytes: &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes([*bytes.first()?, *bytes.get(1)?]))
}

fn be24(bytes: &[u8]) -> Option<usize> {
    Some(
        (usize::from(*bytes.first()?) << 16)
            | (usize::from(*bytes.get(1)?) << 8)
            | usize::from(*bytes.get(2)?),
    )
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Итог одного направления: сколько байт прошло и чем кончилось.
/// Первый ответ сервера после ClientHello.
enum Answer {
    Data(Vec<u8>),
    /// Ни байта за [`SILENCE`].
    Silent,
    /// Закрыли или оборвали, не ответив.
    Closed(Option<String>),
}

fn first_answer(up: &TcpStream) -> Answer {
    if up.set_read_timeout(Some(SILENCE)).is_err() {
        return Answer::Data(Vec::new());
    }
    let mut buf = vec![0u8; PUMP_BUF];
    let mut reader = up;
    match reader.read(&mut buf) {
        Ok(0) => Answer::Closed(None),
        Ok(n) => {
            let _ = up.set_read_timeout(None);
            buf.truncate(n);
            Answer::Data(buf)
        }
        Err(err) if is_timeout(&err) => Answer::Silent,
        Err(err) => Answer::Closed(Some(err.to_string())),
    }
}

fn is_timeout(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// ClientHello, похожий на тот, что шлёт usque (Go): TLS 1.3 и 1.2, те же шифры,
/// ALPN `h2`. Ключ — x25519 из случайных байт: дальше ответа сервера проверка не
/// идёт. Добит расширением padding до `size` байт записи, чтобы DPI видел ту же
/// картину, что и с usque (два TCP-сегмента).
pub(super) fn client_hello(sni: &str, size: usize) -> Vec<u8> {
    fn ext(out: &mut Vec<u8>, typ: u16, data: &[u8]) {
        out.extend_from_slice(&typ.to_be_bytes());
        out.extend_from_slice(&u16::try_from(data.len()).unwrap_or(0).to_be_bytes());
        out.extend_from_slice(data);
    }
    let random = |n: usize| -> Vec<u8> {
        (0..n.div_ceil(8))
            .flat_map(|_| random_u64().to_le_bytes())
            .take(n)
            .collect()
    };
    let name = sni.as_bytes();
    let name_len = u16::try_from(name.len()).unwrap_or(0);
    let mut server_name = Vec::new();
    server_name.extend_from_slice(&(name_len.saturating_add(3)).to_be_bytes());
    server_name.push(0);
    server_name.extend_from_slice(&name_len.to_be_bytes());
    server_name.extend_from_slice(name);
    let mut key_share = vec![0, 36, 0x00, 0x1d, 0, 32];
    key_share.extend_from_slice(&random(32));

    let mut exts = Vec::new();
    ext(&mut exts, 0, &server_name);
    ext(&mut exts, 11, &[1, 0]); // ec_point_formats
    ext(&mut exts, 0xff01, &[0]); // renegotiation_info
    ext(&mut exts, 23, &[]); // extended_master_secret
    ext(&mut exts, 18, &[]); // signed_certificate_timestamp
    ext(&mut exts, 5, &[1, 0, 0, 0, 0]); // status_request
    ext(&mut exts, 10, &[0, 6, 0x00, 0x1d, 0x00, 0x17, 0x00, 0x18]); // x25519, P-256, P-384
    ext(
        &mut exts,
        13,
        &[
            0, 20, 8, 4, 4, 3, 8, 7, 8, 5, 8, 6, 4, 1, 5, 1, 6, 1, 5, 3, 6, 3,
        ],
    );
    ext(&mut exts, 16, b"\x00\x0c\x02h2\x08http/1.1"); // ALPN
    ext(&mut exts, 43, &[4, 3, 4, 3, 3]); // TLS 1.3, 1.2
    ext(&mut exts, 51, &key_share);

    let ciphers: [u16; 13] = [
        0xc02b, 0xc02f, 0xc02c, 0xc030, 0xcca9, 0xcca8, 0xc009, 0xc013, 0xc00a, 0xc014, 0x1301,
        0x1302, 0x1303,
    ];
    let mut body = vec![3, 3];
    body.extend_from_slice(&random(32));
    body.push(32);
    body.extend_from_slice(&random(32));
    body.extend_from_slice(&26u16.to_be_bytes());
    for c in ciphers {
        body.extend_from_slice(&c.to_be_bytes());
    }
    body.extend_from_slice(&[1, 0]);
    // Запись = 5 + заголовок handshake 4 + body + длина расширений 2 + расширения.
    let bare = 5 + 4 + body.len() + 2 + exts.len();
    if size >= bare + 4 {
        ext(&mut exts, 21, &vec![0; size - bare - 4]);
    }
    body.extend_from_slice(&u16::try_from(exts.len()).unwrap_or(0).to_be_bytes());
    body.extend_from_slice(&exts);

    let body_len = u32::try_from(body.len()).unwrap_or(0).to_be_bytes();
    let mut out = vec![0x16, 3, 1];
    out.extend_from_slice(&u16::try_from(body.len() + 4).unwrap_or(0).to_be_bytes());
    out.push(1);
    out.extend_from_slice(&body_len[1..]);
    out.extend_from_slice(&body);
    out
}

/// Чем кончилось «постучаться» к endpoint WARP с одним SNI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Knock {
    /// Сервер ответил: рукопожатие TLS или TLS-alert. Имя по дороге не глушат.
    Answer { alert: bool, after: Duration },
    /// ClientHello ушёл, а ответа нет: так провайдеры глушат по имени.
    Silent,
    /// Соединение оборвали или закрыли, не ответив.
    Closed(String),
    /// TCP не открылся.
    NoConnect(String),
}

/// Открывает TCP к `addr`, шлёт [`client_hello`] с `sni` и ждёт первый байт ответа.
pub(super) fn knock(addr: SocketAddr, sni: &str, timeout: Duration) -> Knock {
    let started = Instant::now();
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(stream) => stream,
        Err(err) => return Knock::NoConnect(err.to_string()),
    };
    let _ = stream.set_nodelay(true);
    if let Err(err) = stream.write_all(&client_hello(sni, USQUE_HELLO)) {
        return Knock::Closed(err.to_string());
    }
    let left = timeout
        .saturating_sub(started.elapsed())
        .max(Duration::from_millis(300));
    if let Err(err) = stream.set_read_timeout(Some(left)) {
        return Knock::Closed(err.to_string());
    }
    let mut first = [0u8; 1];
    match stream.read(&mut first) {
        Ok(0) => Knock::Closed("сервер закрыл соединение, не ответив".into()),
        Ok(_) if matches!(first[0], 0x15 | 0x16) => Knock::Answer {
            alert: first[0] == 0x15,
            after: started.elapsed(),
        },
        Ok(_) => Knock::Closed(format!("ответ не TLS (байт {:#04x})", first[0])),
        Err(err) if is_timeout(&err) => Knock::Silent,
        Err(err) => Knock::Closed(err.to_string()),
    }
}

#[derive(Default)]
struct Pumped {
    bytes: u64,
    error: Option<String>,
}

fn pump(mut from: TcpStream, mut to: TcpStream, initial: Vec<u8>) -> Pumped {
    let mut done = Pumped::default();
    if !initial.is_empty() {
        if let Err(err) = to.write_all(&initial) {
            let _ = to.shutdown(Shutdown::Write);
            done.error = Some(err.to_string());
            return done;
        }
        done.bytes = initial.len() as u64;
    }
    let mut buf = vec![0u8; PUMP_BUF];
    loop {
        match from.read(&mut buf) {
            Ok(0) => break,
            Err(err) => {
                done.error = Some(err.to_string());
                break;
            }
            Ok(n) => {
                if let Err(err) = to.write_all(&buf[..n]) {
                    done.error = Some(err.to_string());
                    break;
                }
                done.bytes += n as u64;
            }
        }
    }
    let _ = to.shutdown(Shutdown::Write);
    done
}

fn random_u64() -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish()
}

fn token() -> String {
    format!("{:016x}{:016x}", random_u64(), random_u64())
}

/// Base64 для `Proxy-Authorization` (RFC 4648, с паддингом).
fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        out.push(char::from(TABLE[usize::from(a >> 2)]));
        out.push(char::from(TABLE[usize::from(((a & 0x03) << 4) | (b >> 4))]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[usize::from(((b & 0x0f) << 2) | (c >> 6))]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[usize::from(c & 0x3f)]));
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    pub(super) fn hello(host: &str) -> Vec<u8> {
        let mut ext = Vec::new();
        let name = host.as_bytes();
        let mut sni = Vec::new();
        sni.extend_from_slice(&u16::try_from(name.len() + 3).unwrap().to_be_bytes());
        sni.push(0);
        sni.extend_from_slice(&u16::try_from(name.len()).unwrap().to_be_bytes());
        sni.extend_from_slice(name);
        ext.extend_from_slice(&0u16.to_be_bytes());
        ext.extend_from_slice(&u16::try_from(sni.len()).unwrap().to_be_bytes());
        ext.extend_from_slice(&sni);
        let mut body = Vec::new();
        body.extend_from_slice(&[0x03, 0x03]);
        body.extend_from_slice(&[0u8; 32]);
        body.push(0);
        body.extend_from_slice(&2u16.to_be_bytes());
        body.extend_from_slice(&[0x13, 0x01]);
        body.push(1);
        body.push(0);
        body.extend_from_slice(&u16::try_from(ext.len()).unwrap().to_be_bytes());
        body.extend_from_slice(&ext);
        let mut hs = Vec::new();
        hs.push(1);
        hs.extend_from_slice(&u32::try_from(body.len()).unwrap().to_be_bytes()[1..]);
        hs.extend_from_slice(&body);
        let mut record = vec![0x16, 0x03, 0x01];
        record.extend_from_slice(&u16::try_from(hs.len()).unwrap().to_be_bytes());
        record.extend_from_slice(&hs);
        record
    }

    #[test]
    fn finds_sni_and_splits_inside_it() {
        let rec = hello("consumer-masque.cloudflareclient.com");
        let payload = &rec[5..];
        let (start, len) = find_sni(payload).unwrap();
        assert_eq!(
            &payload[start..start + len],
            b"consumer-masque.cloudflareclient.com"
        );
        let pos = split_positions(payload, Strategy::Multi);
        assert_eq!(pos.len(), 3);
        assert!(pos.iter().all(|p| *p > 0 && *p < payload.len()));
        assert!(pos.iter().any(|p| *p >= start && *p <= start + len));
    }

    #[test]
    fn records_keep_all_payload() {
        let rec = hello("example.com");
        let payload = &rec[5..];
        let parts = records(
            payload,
            [rec[1], rec[2]],
            &split_positions(payload, Strategy::Multi),
        );
        assert!(parts.len() > 1);
        let mut joined = Vec::new();
        for part in &parts {
            assert_eq!(part[0], 0x16);
            assert_eq!(usize::from(be16(&part[3..5]).unwrap()), part.len() - 5);
            joined.extend_from_slice(&part[5..]);
        }
        assert_eq!(joined, payload);
    }

    #[test]
    fn non_tls_is_passed_through() {
        assert!(split_positions(b"GET / HTTP/1.1", Strategy::Split).is_empty());
    }

    #[test]
    fn parses_connect_and_auth() {
        let head =
            b"CONNECT cloudflareaccess.com:443 HTTP/1.1\r\nProxy-Authorization: Basic dTpw\r\n\r\n";
        assert_eq!(
            parse_connect(head),
            Some(("cloudflareaccess.com".into(), 443))
        );
        assert!(authorized(head, "Basic dTpw"));
        assert!(!authorized(head, "Basic other"));
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b"u:p"), "dTpw");
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn warp_hosts_are_mapped() {
        assert!(is_warp_host("cloudflareaccess.com"));
        assert!(is_warp_host("consumer-masque.cloudflareclient.com"));
        assert!(!is_warp_host("api.cloudflareclient.com"));
    }

    /// Поддельный ciadpi: принимает одно SOCKS5-соединение, запоминает запрос
    /// CONNECT и дальше работает эхом.
    fn fake_engine() -> (SocketAddr, thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greet = [0u8; 3];
            s.read_exact(&mut greet).unwrap();
            s.write_all(&[5, 0]).unwrap();
            let mut head = [0u8; 5];
            s.read_exact(&mut head).unwrap();
            let mut request = head.to_vec();
            let rest = match head[3] {
                1 => 4 - 1 + 2,
                3 => usize::from(head[4]) + 2,
                _ => 16 - 1 + 2,
            };
            let mut tail = vec![0u8; rest];
            s.read_exact(&mut tail).unwrap();
            request.extend_from_slice(&tail);
            s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80]).unwrap();
            let mut buf = [0u8; 4096];
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if s.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            request
        });
        (addr, handle)
    }

    #[test]
    fn other_hosts_go_through_the_engine_by_name() {
        let (engine, seen) = fake_engine();
        let slot = no_engine();
        let proxy = Proxy::start(vec![], Arc::clone(&slot)).unwrap();
        // Движок появился уже после запуска релея — как после смены стратегии.
        *slot.lock().unwrap() = Some(engine);
        let url = proxy.url();
        let creds = url
            .strip_prefix("http://")
            .and_then(|u| u.split_once('@'))
            .map(|(c, _)| c.to_owned())
            .unwrap();
        let mut c = TcpStream::connect(proxy.addr()).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            c,
            "CONNECT api.cloudflareclient.com:443 HTTP/1.1\r\nProxy-Authorization: Basic {}\r\n\r\n",
            base64(creds.as_bytes())
        )
        .unwrap();
        let mut reply = [0u8; 39];
        c.read_exact(&mut reply).unwrap();
        assert!(reply.starts_with(b"HTTP/1.1 200"));
        let hello = hello("api.cloudflareclient.com");
        c.write_all(&hello).unwrap();
        // С ciadpi релей ClientHello не режет: эхо — ровно то, что ушло.
        let mut back = vec![0u8; hello.len()];
        c.read_exact(&mut back).unwrap();
        assert_eq!(back, hello);
        drop(c);
        let request = seen.join().unwrap();
        assert_eq!(request[3], 3, "имя, а не адрес: его разрешит ciadpi");
        assert_eq!(&request[5..5 + 24], b"api.cloudflareclient.com");
        assert_eq!(&request[request.len() - 2..], &443u16.to_be_bytes());
    }

    #[test]
    fn client_hello_looks_like_usque() {
        let rec = client_hello("www.google.com", USQUE_HELLO);
        assert_eq!(rec.len(), USQUE_HELLO, "размер как у usque");
        assert_eq!(rec[0], 0x16);
        assert_eq!(usize::from(be16(&rec[3..5]).unwrap()), rec.len() - 5);
        assert_eq!(rec[5], 1, "ClientHello");
        assert_eq!(be24(&rec[6..9]).unwrap(), rec.len() - 9);
        assert_eq!(sni_of(&rec).as_deref(), Some("www.google.com"));
        // Каждый раз свои случайные байты.
        assert_ne!(rec, client_hello("www.google.com", USQUE_HELLO));
        // Меньше «голого» размера не добиваем.
        let bare = client_hello("vk.com", 0);
        assert!(bare.len() < USQUE_HELLO);
        assert_eq!(sni_of(&bare).as_deref(), Some("vk.com"));
    }

    /// Поддельный endpoint: читает ClientHello и делает `then` с соединением.
    fn endpoint(then: fn(&mut TcpStream)) -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf);
                    then(&mut s);
                });
            }
        });
        addr
    }

    fn answer(s: &mut TcpStream) {
        let _ = s.write_all(&[0x16, 3, 3, 0, 2, 2, 0]);
        thread::sleep(Duration::from_secs(3));
    }

    fn silence(_: &mut TcpStream) {
        thread::sleep(Duration::from_secs(5));
    }

    fn hang_up(s: &mut TcpStream) {
        let _ = s.shutdown(Shutdown::Both);
    }

    #[test]
    fn knock_tells_answer_from_silence() {
        let wait = Duration::from_millis(800);
        let started = Instant::now();
        assert!(matches!(
            knock(endpoint(answer), "www.google.com", wait),
            Knock::Answer { alert: false, .. }
        ));
        assert!(started.elapsed() < wait, "ответ ждали до таймаута");
        let started = Instant::now();
        assert_eq!(knock(endpoint(silence), "x.example", wait), Knock::Silent);
        assert!(started.elapsed() < wait * 2, "тишину ждали дольше таймаута");
        assert!(matches!(
            knock(endpoint(hang_up), "x.example", wait),
            Knock::Closed(_)
        ));
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap();
        assert!(matches!(
            knock(free, "x.example", wait),
            Knock::NoConnect(_)
        ));
    }

    /// Клиент релея: CONNECT к WARP-имени, ответ 200, ClientHello.
    fn warp_client(proxy: &Proxy) -> TcpStream {
        let creds = proxy
            .url()
            .strip_prefix("http://")
            .and_then(|u| u.split_once('@'))
            .map(|(c, _)| c.to_owned())
            .unwrap();
        let mut c = TcpStream::connect(proxy.addr()).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            c,
            "CONNECT cloudflareaccess.com:443 HTTP/1.1\r\nProxy-Authorization: Basic {}\r\n\r\n",
            base64(creds.as_bytes())
        )
        .unwrap();
        let mut reply = [0u8; 39];
        c.read_exact(&mut reply).unwrap();
        assert!(reply.starts_with(b"HTTP/1.1 200"));
        c.write_all(&client_hello("www.google.com", USQUE_HELLO))
            .unwrap();
        c
    }

    /// Endpoint молчит после ClientHello — релей рвёт соединение сам через SILENCE,
    /// а не держит его, пока не оборвёт провайдер.
    #[test]
    fn relay_cuts_silent_warp_endpoint() {
        let proxy = Proxy::start(vec![endpoint(silence)], no_engine()).unwrap();
        let mut c = warp_client(&proxy);
        let started = Instant::now();
        let mut buf = [0u8; 64];
        let got = c.read(&mut buf);
        assert!(
            matches!(got, Ok(0)) || got.as_ref().is_err_and(|e| !is_timeout(e)),
            "ждали обрыва, а получили {got:?}"
        );
        assert!(
            started.elapsed() < SILENCE + Duration::from_secs(2),
            "обрыв только через {:?}",
            started.elapsed()
        );
    }

    /// Endpoint отвечает — ответ доходит до клиента целиком, как раньше.
    #[test]
    fn relay_passes_warp_answer() {
        let proxy = Proxy::start(vec![endpoint(answer)], no_engine()).unwrap();
        let mut c = warp_client(&proxy);
        let mut got = [0u8; 7];
        c.read_exact(&mut got).unwrap();
        assert_eq!(got, [0x16, 3, 3, 0, 2, 2, 0]);
    }

    // Слушатель спит в блокирующем accept: остановка должна его разбудить, дождаться
    // потока и закрыть порт, а не повиснуть.
    #[test]
    fn drop_wakes_listener_and_closes_port() {
        let proxy = Proxy::start(vec![], no_engine()).unwrap();
        let addr = proxy.addr();
        thread::sleep(Duration::from_millis(300));
        let started = std::time::Instant::now();
        drop(proxy);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "остановка зависла"
        );
        assert!(
            TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err(),
            "порт ещё слушают"
        );
    }
}

#[cfg(test)]
#[path = "dpi_stress.rs"]
mod stress;
