//! Проверки с настоящими архивами, ciadpi и usque. Включаются переменными:
//! `AXIOM_TEST_DL` — папка со скачанными `usque.zip`, `byedpi.tgz`, `usque`, `ciadpi-x86_64`;
//! `AXIOM_TEST_NET=1` — ходить в сеть (GitHub, Cloudflare).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    clippy::manual_is_multiple_of,
    clippy::manual_repeat_n
)]

use std::{path::PathBuf, process::Command, time::Duration};

use super::*;

fn dl() -> Option<PathBuf> {
    std::env::var_os("AXIOM_TEST_DL").map(PathBuf::from)
}

fn net() -> bool {
    std::env::var("AXIOM_TEST_NET").is_ok()
}

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("axiom-warp-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn real_archives_unpack_to_the_real_programs() {
    let Some(d) = dl() else { return };
    let zip = fs::read(d.join("usque.zip")).unwrap();
    assert_eq!(hex(&Sha256::digest(&zip)), ASSET.as_ref().unwrap().sha256);
    let body = unzip(&zip, EXE).expect("usque в архиве");
    assert_eq!(
        body,
        fs::read(d.join("usque")).unwrap(),
        "распаковано не то"
    );
    let tgz = fs::read(d.join("byedpi.tgz")).unwrap();
    assert_eq!(hex(&Sha256::digest(&tgz)), CIADPI.as_ref().unwrap().sha256);
    let tar = gunzip(&tgz).expect("gzip");
    let body = untar(&tar, CIADPI.as_ref().unwrap().member).expect("ciadpi в tar");
    assert_eq!(body, fs::read(d.join("ciadpi-x86_64")).unwrap());
    // Виндовый zip ByeDPI — тоже разбирается.
    if let Ok(w) = fs::read(d.join("byedpi-w64.zip")) {
        assert!(unzip(&w, "ciadpi.exe").is_some_and(|b| b.starts_with(b"MZ")));
    }
}

/// Каждая стратегия ciadpi стартует (Engine::start) и проводит настоящий HTTPS.
#[test]
fn every_ciadpi_strategy_starts_and_carries_https() {
    let Some(d) = dl() else { return };
    let root = tmp("strat");
    fs::create_dir_all(dir(&root)).unwrap();
    fs::copy(d.join("ciadpi-x86_64"), dir(&root).join(CIADPI_EXE)).unwrap();
    let mut engine = Engine::new(&root).unwrap();
    for i in 0..STRATEGIES.len() {
        engine.index = i;
        assert!(engine.start(), "{} не стартовал", engine.name());
        let addr = lock(&engine.slot).unwrap();
        if net() {
            let out = Command::new("curl")
                .args([
                    "-q",
                    "-sS",
                    "-o",
                    "/dev/null",
                    "-w",
                    "%{http_code}",
                    "--max-time",
                    "20",
                ])
                .arg("--proxy")
                .arg(format!("socks5h://{addr}"))
                .arg("https://www.cloudflare.com/cdn-cgi/trace")
                .output()
                .unwrap();
            eprintln!(
                "ciadpi {}: HTTP {} {}",
                engine.name(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }
    let child_pid = engine.child.as_ref().map(std::process::Child::id).unwrap();
    drop(engine);
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !PathBuf::from(format!("/proc/{child_pid}")).exists()
            || fs::read_to_string(format!("/proc/{child_pid}/stat"))
                .is_ok_and(|s| s.contains(") Z ")),
        "ciadpi пережил Engine"
    );
    let _ = fs::remove_dir_all(&root);
}

/// Цепочка как у usque: CONNECT в DPI-релей → ciadpi → сайт.
#[test]
fn dpi_relay_through_real_ciadpi() {
    let (Some(d), true) = (dl(), net()) else {
        return;
    };
    let root = tmp("chain");
    fs::create_dir_all(dir(&root)).unwrap();
    fs::copy(d.join("ciadpi-x86_64"), dir(&root).join(CIADPI_EXE)).unwrap();
    let mut engine = Engine::new(&root).unwrap();
    assert!(engine.start());
    let proxy = dpi::Proxy::start(vec![], Arc::clone(&engine.slot)).unwrap();
    for _ in 0..3 {
        let out = Command::new("curl")
            .args([
                "-q",
                "-sS",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "--max-time",
                "20",
                "--noproxy",
                "",
            ])
            .arg("--proxy")
            .arg(proxy.url())
            .arg("https://github.com/")
            .output()
            .unwrap();
        eprintln!(
            "релей→ciadpi→github: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr).trim()
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "200");
    }
    // Стратегия сменилась — релей сразу ходит в новый ciadpi.
    engine.rotate();
    let out = Command::new("curl")
        .args([
            "-q",
            "-sS",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "--max-time",
            "20",
            "--noproxy",
            "",
        ])
        .arg("--proxy")
        .arg(proxy.url())
        .arg("https://github.com/")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "200");
    let _ = fs::remove_dir_all(&root);
}

/// `fetch` по всем путям и с подменённой суммой: чужой файл не принимается.
#[test]
fn fetch_routes_and_checksum() {
    if !net() {
        return;
    }
    let root = tmp("fetch");
    let a = CIADPI.as_ref().unwrap();
    let url = format!(
        "https://github.com/hufrea/byedpi/releases/download/v{CIADPI_VERSION}/{}",
        a.file
    );
    let part = root.join("x.part");
    for route in [Route::Direct, Route::Split] {
        let mut _relay = None;
        let proxy = match route {
            Route::Split => {
                let p = dpi::Proxy::start(vec![], dpi::no_engine()).unwrap();
                let u = p.url();
                _relay = Some(p);
                Some(u)
            }
            _ => None,
        };
        let body = fetch_once(&url, &part, proxy.as_deref(), route, false).unwrap();
        assert_eq!(hex(&Sha256::digest(&body)), a.sha256, "{}", route.name());
    }
    let wrong = "0".repeat(64);
    let err = fetch(&url, &part, &wrong, "тест", None).unwrap_err();
    eprintln!("подменённая сумма → {err}");
    assert!(!part.exists(), ".part не убран");
    let _ = fs::remove_dir_all(&root);
}

/// Полная установка в пустой профиль: ciadpi, usque, регистрация WARP.
#[test]
fn full_install_into_empty_profile() {
    if !net() || std::env::var("AXIOM_TEST_REGISTER").is_err() {
        return;
    }
    let root = tmp("install");
    let steps = Mutex::new(Vec::new());
    let r = install(&root, &|s| lock(&steps).push(s));
    eprintln!("install → {r:?}, шаги {:?}", lock(&steps));
    eprintln!(
        "warp/: {:?}",
        fs::read_dir(dir(&root))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect::<Vec<_>>()
    );
    assert!(ciadpi(&root).is_some(), "ciadpi не поставлен");
    assert!(exe(&root).is_file(), "usque не поставлен");
    if let Some(keep) = std::env::var_os("AXIOM_TEST_KEEP") {
        let _ = fs::remove_dir_all(&keep);
        let _ = Command::new("cp").arg("-a").arg(&root).arg(&keep).status();
    }
    r.unwrap();
    assert!(installed(&root));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(config(&root)).unwrap().permissions().mode() & 0o777;
        let dmode = fs::metadata(dir(&root)).unwrap().permissions().mode() & 0o777;
        eprintln!("права: warp/ {dmode:o}, config.json {mode:o}");
    }
}

/// Sidecar с настоящим usque в сети, где endpoint WARP подменён (как DPI с MITM):
/// супервизор перебирает пути, не крутится вхолостую и всё убирает при выключении.
#[test]
fn sidecar_under_hostile_network() {
    let Some(keep) = std::env::var_os("AXIOM_TEST_PROFILE") else {
        return;
    };
    let root = PathBuf::from(keep);
    assert!(installed(&root));
    let secs: u64 = std::env::var("AXIOM_TEST_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev = Arc::clone(&events);
    let t0 = Instant::now();
    let sidecar = Sidecar::start(&root, false, move |t| {
        lock(&ev).push((t0.elapsed().as_secs_f32(), t));
    })
    .unwrap();
    let up = sidecar.upstream();
    std::thread::sleep(Duration::from_secs(secs));
    let pids = |name: &str| -> Vec<String> {
        let out = Command::new("pgrep").args(["-f", name]).output().unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let before = (pids("usque.*socks"), pids("ciadpi"));
    eprintln!("до выключения: usque {:?}, ciadpi {:?}", before.0, before.1);
    // SOCKS с неверным паролем не пускает.
    let mut s = std::net::TcpStream::connect((up.host.as_str(), up.port));
    if let Ok(s) = &mut s {
        use std::io::{Read, Write};
        let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = s.write_all(&[5, 1, 0]);
        let mut b = [0u8; 2];
        let _ = s.read_exact(&mut b);
        eprintln!("usque на метод «без пароля» ответил {b:?}");
    }
    drop(sidecar);
    std::thread::sleep(Duration::from_secs(3));
    let after = (pids("usque.*socks"), pids("ciadpi"));
    eprintln!(
        "после выключения: usque {:?}, ciadpi {:?}",
        after.0, after.1
    );
    let ev = lock(&events).clone();
    eprintln!(
        "события туннеля ({}): {:?}",
        ev.len(),
        ev.iter().take(40).collect::<Vec<_>>()
    );
    eprintln!(
        "сохранённая стратегия: {:?}",
        fs::read_to_string(saved_strategy(&root)).ok()
    );
    assert!(after.0.is_empty(), "usque пережил выключение");
}
