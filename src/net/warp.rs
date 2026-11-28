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
//! - Не подключается по QUIC (UDP 443 закрыт) — пробуем HTTP/2 (TCP 443) и обратно.
//! - HTTP/2 может идти через локальный DPI-релей (`src/net/dpi.rs`): он подменяет
//!   `cloudflareaccess.com` на endpoint WARP и режет ClientHello, чтобы обойти DPI
//!   без zapret, root и nfqueue. `AXIOM_DPI=off` выключает релей для проверок.
//! - IPv6 внутри туннеля по умолчанию выключен (`-S`): WARP у многих теряет IPv6-пакеты,
//!   и соединение с IPv6-адресом сайта не падает, а висит до таймаута. Без IPv6 usque
//!   сразу идёт по IPv4. DNS туннеля тогда тоже только по IPv4 (Quad9).

use std::{
    fs,
    io::{BufRead, BufReader, Read},
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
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
/// Регистрация — пара запросов к Cloudflare.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(90);
/// Подряд неудачных подключений, после которых пробуем другой транспорт.
const SWITCH_AFTER: u32 = 2;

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
/// Пока это локальный файл для теста; закреплённую загрузку добавим отдельно.
fn ciadpi(root: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ciadpi.exe"
    } else {
        "ciadpi"
    };
    std::env::var_os("AXIOM_CIADPI")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let path = dir(root).join(name);
            path.is_file().then_some(path)
        })
}

/// Поднимает ciadpi на случайном порту. Он делает fake/split, а наш релей
/// только подменяет authority на endpoint и ходит к нему через SOCKS ciadpi.
fn start_ciadpi(root: &Path) -> Option<(Child, SocketAddr)> {
    let exe = ciadpi(root)?;
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .ok()?
        .local_addr()
        .ok()?
        .port();
    let mut cmd = Command::new(exe);
    cmd.args(["-i", "127.0.0.1", "-p"])
        .arg(port.to_string())
        .args(["--fake", "-1", "--ttl", "8", "--fake-sni", "www.google.com"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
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
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("warp: ciadpi не запустился: {err}");
            return None;
        }
    };
    if let Some(stderr) = child.stderr.take() {
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                eprintln!("warp: ciadpi: {}", strip_time(&line));
            }
        });
    }
    eprintln!("warp: DPI-движок ciadpi 127.0.0.1:{port}");
    Some((child, SocketAddr::from((Ipv4Addr::LOCALHOST, port))))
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
pub fn install(root: &Path, step: &dyn Fn(Step)) -> Result<(), String> {
    let asset = ASSET
        .as_ref()
        .ok_or("WARP есть только для Windows и Linux на x64 и ARM64")?;
    let dir = dir(root);
    crate::storage::private_dir(&dir).map_err(|e| format!("не удалось создать папку WARP: {e}"))?;
    step(Step::Download);
    let zip = download(&dir, asset)?;
    let body = unzip(&zip, EXE).ok_or("в архиве usque нет программы")?;
    put_exe(&dir, &body)?;
    // ciadpi нужен для fake-стратегии; без него останется слабый TLS-split.
    if let Err(err) = install_ciadpi(&dir) {
        eprintln!("warp: ciadpi не поставлен ({err}) — останется TLS-split");
    }
    step(Step::Register);
    register(root)
}

fn download(dir: &Path, asset: &Asset) -> Result<Vec<u8>, String> {
    let url = format!(
        "https://github.com/Diniboy1123/usque/releases/download/v{VERSION}/{}",
        asset.file
    );
    fetch(&url, &dir.join("usque.zip.part"), asset.sha256, "usque")
}

fn install_ciadpi(dir: &Path) -> Result<(), String> {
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
    )?;
    let body = if asset.zip {
        unzip(&body, asset.member)
    } else {
        gunzip(&body).and_then(|tar| untar(&tar, asset.member))
    }
    .ok_or("в архиве ByeDPI нет программы")?;
    put_program(dir, CIADPI_EXE, &body)
}

fn fetch(url: &str, part: &Path, sha256: &str, what: &str) -> Result<Vec<u8>, String> {
    let _ = fs::remove_file(part);
    let out = crate::update::curl()
        .args(["--fail", "--location", "--max-time", "300"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--max-filesize", &MAX_ZIP.to_string()])
        .arg("--output")
        .arg(part)
        .arg(url)
        .output()
        .map_err(|e| format!("не удалось запустить curl: {e}"))?;
    let body = fs::read(part);
    let _ = fs::remove_file(part);
    if !out.status.success() {
        return Err(match out.status.code() {
            Some(5 | 6 | 7 | 28 | 35 | 56) => "нет связи с GitHub — проверьте интернет".into(),
            _ => format!(
                "не удалось скачать {what}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    let body = body.map_err(|e| format!("скачанный архив не прочитан: {e}"))?;
    if !hex(&Sha256::digest(&body)).eq_ignore_ascii_case(sha256) {
        return Err(format!(
            "скачанный {what} не совпал с проверочной суммой — попробуйте ещё раз"
        ));
    }
    Ok(body)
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

/// `usque register -a`: бесплатный аккаунт WARP и ключ устройства в `config.json`.
fn register(root: &Path) -> Result<(), String> {
    let cfg = config(root);
    let _ = fs::remove_file(&cfg);
    // Регистрация идёт в api.cloudflareclient.com. Без zapret DPI может резать
    // и её, поэтому тот же локальный релей, что и для HTTP/2, ставим и сюда.
    let dpi = dpi::Proxy::start(h2_endpoints(root), None).ok();
    let mut cmd = command(root);
    if let Some(proxy) = &dpi {
        let url = proxy.url();
        eprintln!("warp: DPI-релей для регистрации {}", proxy.addr());
        cmd.env("HTTPS_PROXY", &url)
            .env("HTTP_PROXY", &url)
            .env("NO_PROXY", "");
    }
    cmd.arg("-c")
        .arg(&cfg)
        .args(["register", "-a"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("usque не запустился: {e}"))?;
    let reader = child.stderr.take().map(|mut err| {
        thread::spawn(move || {
            let mut text = String::new();
            let _ = err.read_to_string(&mut text);
            text
        })
    });
    let until = Instant::now() + REGISTER_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(200)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let log = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    for line in log.lines().filter(|l| !l.trim().is_empty()) {
        eprintln!("warp: {}", strip_time(line));
    }
    match status {
        Some(status) if status.success() && cfg.is_file() => Ok(()),
        None => Err("Cloudflare не ответил вовремя — попробуйте ещё раз".into()),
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
    } else if low.contains("no such host")
        || low.contains("timeout")
        || low.contains("connection refused")
        || low.contains("dial tcp")
    {
        "нет связи с Cloudflare — проверьте интернет".into()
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
fn command(root: &Path) -> Command {
    let mut cmd = Command::new(exe(root));
    cmd.current_dir(dir(root)).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: между fork и exec — только prctl, он безопасен для этого места.
        // Сигнал придёт, когда завершится поток, запустивший процесс: это поток
        // `Sidecar`, он живёт, пока жив процесс, и сам Axiom.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
    }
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

// ---------- работа ----------

/// Запущенный `usque socks`. Уничтожили — процесс остановлен.
pub struct Sidecar {
    upstream: Upstream,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    /// Локальный DPI-релей для HTTP/2; живёт, пока жив WARP.
    _dpi: Option<dpi::Proxy>,
    /// ByeDPI/ciadpi, если он нашёлся; убиваем вместе с WARP.
    _ciadpi: Option<Child>,
}

impl Sidecar {
    /// Поднимает `usque` в фоне; `notify` слышит, подключился ли туннель.
    pub fn start(
        root: &Path,
        ipv6: bool,
        notify: impl Fn(Tunnel) + Send + 'static,
    ) -> std::io::Result<Self> {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        let upstream = Upstream {
            host: Ipv4Addr::LOCALHOST.to_string(),
            port,
            auth: Some((token(), token())),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));
        // Откат без пересборки: AXIOM_DPI=off возвращает прежний путь (QUIC/HTTP2).
        let dpi_off = std::env::var("AXIOM_DPI").is_ok_and(|v| v.eq_ignore_ascii_case("off"));
        let engine = if dpi_off { None } else { start_ciadpi(root) };
        let engine_addr = engine.as_ref().map(|(_, addr)| *addr);
        let dpi = if dpi_off {
            None
        } else {
            match dpi::Proxy::start(h2_endpoints(root), engine_addr) {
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
        let dpi_url = dpi.as_ref().map(dpi::Proxy::url);
        let run = Run {
            root: root.to_path_buf(),
            ipv6,
            upstream: upstream.clone(),
            stop: Arc::clone(&stop),
            child: Arc::clone(&child),
            dpi_url,
        };
        thread::Builder::new()
            .name("axiom-warp".into())
            .spawn(move || run.supervise(&notify))?;
        Ok(Self {
            upstream,
            stop,
            child,
            _dpi: dpi,
            _ciadpi: engine.map(|(child, _)| child),
        })
    }

    pub fn upstream(&self) -> Upstream {
        self.upstream.clone()
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(mut child) = self._ciadpi.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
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

struct Run {
    root: PathBuf,
    /// IPv6 внутри туннеля (настройка «IPv6 через WARP»).
    ipv6: bool,
    upstream: Upstream,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    /// URL локального DPI-релея для HTTP/2; `None` — идём напрямую, как раньше.
    dpi_url: Option<String>,
}

impl Run {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Держит `usque` запущенным, пока прокси включён: упал — поднимаем снова
    /// с паузой, не подключается — пробуем другой транспорт.
    fn supervise(&self, notify: &dyn Fn(Tunnel)) {
        // С DPI-релеем сначала HTTP/2: только этот путь можно фрагментировать
        // без root. Если не выйдет — вернёмся к QUIC.
        let mut http2 = self.dpi_url.is_some();
        let mut pause = Duration::from_secs(1);
        while !self.stopped() {
            notify(Tunnel::Connecting);
            let Some(stderr) = self.spawn(http2) else {
                notify(Tunnel::Down);
                self.sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(30));
                continue;
            };
            let switch = self.watch(stderr, notify);
            if let Some(mut child) = lock(&self.child).take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if self.stopped() {
                break;
            }
            if switch {
                http2 = !http2;
                eprintln!(
                    "warp: не подключается — пробую {}",
                    if http2 {
                        "HTTP/2 (TCP, DPI-релей)"
                    } else {
                        "QUIC (UDP 443)"
                    }
                );
                self.sleep(Duration::from_secs(1));
            } else {
                notify(Tunnel::Down);
                self.sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(30));
            }
        }
    }

    fn spawn(&self, http2: bool) -> Option<ChildStderr> {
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
        if http2 {
            if let Some(url) = &self.dpi_url {
                // usque (Go) читает HTTPS_PROXY/HTTP_PROXY; NO_PROXY очищаем,
                // чтобы чужой NO_PROXY не увёл запрос мимо нашего релея.
                cmd.env("HTTPS_PROXY", url)
                    .env("HTTP_PROXY", url)
                    .env("NO_PROXY", "");
            }
            cmd.arg("--http2");
        }
        if !self.ipv6 {
            cmd.args(["-S", "-d", "9.9.9.9", "-d", "149.112.112.112"]);
        }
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

    /// Читает журнал `usque`, пока тот жив. `true` — пора сменить транспорт.
    fn watch(&self, stderr: ChildStderr, notify: &dyn Fn(Tunnel)) -> bool {
        let mut fails = 0;
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            let text = strip_time(&line);
            // Логин и пароль в журнал не пишет и сам usque; на всякий случай — не наше дело их повторять.
            eprintln!("warp: {text}");
            if text.contains("Connected to MASQUE server") {
                fails = 0;
                notify(Tunnel::Up);
            } else if text.contains("Failed to connect tunnel")
                || text.contains("Tunnel connection failed")
            {
                fails += 1;
                notify(Tunnel::Down);
                if fails >= SWITCH_AFTER && !self.stopped() {
                    return true;
                }
            }
        }
        false
    }

    /// Пауза, которую прерывает выключение.
    fn sleep(&self, total: Duration) {
        let until = Instant::now() + total;
        while !self.stopped() && Instant::now() < until {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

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
}
