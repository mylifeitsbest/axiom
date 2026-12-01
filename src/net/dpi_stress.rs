//! Жёсткие проверки DPI-релея: реальный TLS (curl ↔ openssl), разбор записей на
//! стороне сервера, фаззинг разборщиков, предел соединений.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    clippy::manual_is_multiple_of,
    clippy::manual_repeat_n
)]

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use super::*;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

fn creds(proxy: &Proxy) -> String {
    proxy
        .url()
        .strip_prefix("http://")
        .and_then(|u| u.split_once('@'))
        .map(|(c, _)| c.to_owned())
        .unwrap()
}

/// Самоподписанный openssl s_server на свободном порту.
fn tls_server(dir: &std::path::Path) -> (std::process::Child, u16) {
    let key = dir.join("key.pem");
    let cert = dir.join("cert.pem");
    if !cert.exists() {
        let ok = Command::new("openssl")
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            ])
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .args(["-subj", "/CN=test.local"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(ok.success());
    }
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let child = Command::new("openssl")
        .args(["s_server", "-www", "-quiet", "-accept"])
        .arg(port.to_string())
        .arg("-cert")
        .arg(&cert)
        .arg("-key")
        .arg(&key)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "s_server не поднялся");
        thread::sleep(Duration::from_millis(50));
    }
    (child, port)
}

/// Прослойка между релеем и сервером: записывает первые байты каждого соединения.
fn capture(to: u16) -> (u16, Arc<Mutex<Vec<Vec<u8>>>>) {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = Arc::clone(&seen);
    thread::spawn(move || {
        for c in l.incoming().flatten() {
            let seen = Arc::clone(&seen2);
            thread::spawn(move || {
                let s = TcpStream::connect(("127.0.0.1", to)).unwrap();
                let idx = {
                    let mut v = seen.lock().unwrap();
                    v.push(Vec::new());
                    v.len() - 1
                };
                let (mut cr, mut sw) = (c.try_clone().unwrap(), s.try_clone().unwrap());
                let seen3 = Arc::clone(&seen);
                let t = thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    loop {
                        match cr.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                {
                                    let mut v = seen3.lock().unwrap();
                                    if v[idx].len() < 8192 {
                                        v[idx].extend_from_slice(&buf[..n]);
                                    }
                                }
                                if sw.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = sw.shutdown(std::net::Shutdown::Write);
                });
                let (mut sr, mut cw) = (s, c);
                let _ = std::io::copy(&mut sr, &mut cw);
                let _ = cw.shutdown(std::net::Shutdown::Write);
                let _ = t.join();
            });
        }
    });
    (port, seen)
}

/// Разбирает поток на TLS-записи: (тип, полезная нагрузка).
fn parse_records(mut data: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    while data.len() >= 5 {
        let len = usize::from(u16::from_be_bytes([data[3], data[4]]));
        if data.len() < 5 + len {
            break;
        }
        out.push((data[0], data[5..5 + len].to_vec()));
        data = &data[5 + len..];
    }
    out
}

/// Реальный curl (OpenSSL ClientHello) через релей без ciadpi: все 5 стратегий по
/// кругу дают рабочее TLS-соединение, а сервер получает правильно нарезанные записи.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn real_tls_through_every_strategy() {
    let dir = std::env::temp_dir().join(format!("axiom-dpi-tls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (mut server, port) = tls_server(&dir);
    let (cap, seen) = capture(port);
    let proxy = Proxy::start(vec![], no_engine()).unwrap();
    let url = format!("http://{}@{}", creds(&proxy), proxy.addr());
    let n = Strategy::ALL.len() * 2;
    for i in 0..n {
        let out = Command::new("curl")
            .args(["-q", "-sS", "-k", "--max-time", "10", "--noproxy", ""])
            .arg("--proxy")
            .arg(&url)
            .arg(format!("https://localhost:{cap}/"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "попытка {i} ({:?}): {}",
            Strategy::ALL[i % Strategy::ALL.len()],
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("s_server"));
    }
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), n);
    for (i, raw) in seen.iter().enumerate() {
        let strategy = Strategy::ALL[i % Strategy::ALL.len()];
        let recs = parse_records(raw);
        // Все ведущие записи до ChangeCipherSpec/следующего типа — handshake.
        let hs: Vec<_> = recs.iter().take_while(|(t, _)| *t == 0x16).collect();
        assert!(!hs.is_empty());
        let joined: Vec<u8> = hs.iter().flat_map(|(_, p)| p.clone()).collect();
        // Собранный handshake — один целый ClientHello.
        assert_eq!(joined[0], 1);
        let body =
            (usize::from(joined[1]) << 16) | (usize::from(joined[2]) << 8) | usize::from(joined[3]);
        assert!(joined.len() >= body + 4);
        let (sni_at, sni_len) = find_sni(&joined[..body + 4]).expect("SNI в ClientHello");
        assert_eq!(&joined[sni_at..sni_at + sni_len], b"localhost");
        // Где кончается первая запись относительно SNI.
        let first = hs[0].1.len();
        match strategy {
            Strategy::Plain => assert!(first >= body + 4, "plain: одна запись"),
            Strategy::Split | Strategy::Disorder => {
                assert!(
                    first > sni_at && first < sni_at + sni_len,
                    "{strategy:?}: разрез внутри SNI ({first} vs {sni_at}+{sni_len})"
                );
            }
            Strategy::Multi => {
                assert!(hs.len() >= 4, "multi: 4 записи, а их {}", hs.len());
                // Ни одна запись не содержит SNI целиком.
                let mut off = 0;
                for (_, p) in &hs {
                    let (a, b) = (off, off + p.len());
                    assert!(
                        !(a <= sni_at && b >= sni_at + sni_len),
                        "multi: SNI целиком в одной записи"
                    );
                    off = b;
                }
            }
            Strategy::SplitOne => assert_eq!(first, 6),
        }
    }
    let _ = server.kill();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Большой ClientHello (размером почти с запись) и выдача по байту не ломают разбор.
#[test]
fn drip_fed_client_hello() {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut all = Vec::new();
        let mut buf = [0u8; 65536];
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n]);
        }
        tx.send(all).unwrap();
    });
    let proxy = Proxy::start(vec![], no_engine()).unwrap();
    let mut c = TcpStream::connect(proxy.addr()).unwrap();
    c.set_nodelay(true).unwrap();
    let auth = base64(creds(&proxy).as_bytes());
    let head = format!(
        "CONNECT 127.0.0.1:{port} HTTP/1.1\r\nproxy-authorization:   basic {auth}  \r\n\r\n"
    );
    // Заголовок и начало ClientHello — одним пакетом, дальше по байту.
    let mut hello = super::tests::hello("example.org");
    // Раздуть ClientHello «паддингом» до ~16 КБ: расширение 21.
    let pad = 16000usize;
    {
        let mut ext = Vec::new();
        ext.extend_from_slice(&21u16.to_be_bytes());
        ext.extend_from_slice(&(pad as u16).to_be_bytes());
        ext.extend(std::iter::repeat(0u8).take(pad));
        hello.extend_from_slice(&ext);
        let rec_len = (hello.len() - 5) as u16;
        hello[3..5].copy_from_slice(&rec_len.to_be_bytes());
        let hs_len = hello.len() - 9;
        hello[6] = (hs_len >> 16) as u8;
        hello[7] = (hs_len >> 8) as u8;
        hello[8] = hs_len as u8;
        // длина списка расширений
        let ext_off = 9 + 2 + 32 + 1 + 2 + 2 + 1 + 1;
        let old = u16::from_be_bytes([hello[ext_off], hello[ext_off + 1]]) as usize;
        let new = (old + 4 + pad) as u16;
        hello[ext_off..ext_off + 2].copy_from_slice(&new.to_be_bytes());
    }
    let mut first = head.into_bytes();
    first.extend_from_slice(&hello[..3]);
    c.write_all(&first).unwrap();
    let mut reply = [0u8; 39];
    c.read_exact(&mut reply).unwrap();
    assert!(
        reply.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&reply)
    );
    for b in &hello[3..200] {
        c.write_all(&[*b]).unwrap();
    }
    c.write_all(&hello[200..]).unwrap();
    c.write_all(b"TAIL").unwrap();
    thread::sleep(Duration::from_millis(300));
    drop(c);
    let got = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let recs = parse_records(&got);
    let joined: Vec<u8> = recs
        .iter()
        .take_while(|(t, _)| *t == 0x16)
        .flat_map(|(_, p)| p.clone())
        .collect();
    assert_eq!(joined, hello[5..].to_vec(), "ClientHello собран не тот");
    assert!(got.ends_with(b"TAIL"));
}

#[test]
fn auth_is_required_and_strict() {
    let proxy = Proxy::start(vec![], no_engine()).unwrap();
    let ask = |head: &str| -> String {
        let mut c = TcpStream::connect(proxy.addr()).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(head.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = c.read_to_end(&mut out);
        String::from_utf8_lossy(&out)
            .lines()
            .next()
            .unwrap_or("")
            .to_string()
    };
    let good = base64(creds(&proxy).as_bytes());
    assert!(ask("CONNECT 127.0.0.1:1 HTTP/1.1\r\n\r\n").contains("407"));
    assert!(
        ask("CONNECT 127.0.0.1:1 HTTP/1.1\r\nProxy-Authorization: Basic AAAA\r\n\r\n")
            .contains("407")
    );
    // Заголовок в первой строке не считается.
    assert!(
        ask(&format!(
            "CONNECT 127.0.0.1:1 Proxy-Authorization: Basic {good}\r\n\r\n"
        ))
        .contains("407")
    );
    assert!(ask("GET http://x/ HTTP/1.1\r\n\r\n").contains("400"));
    assert!(ask("CONNECT [::1 HTTP/1.1\r\n\r\n").contains("400"));
    assert!(ask("CONNECT ::1:443 HTTP/1.1\r\n\r\n").contains("400"));
    assert!(ask("CONNECT :443 HTTP/1.1\r\n\r\n").contains("400"));
    // Правильный пароль, но мёртвый порт — 502, а не 200.
    let dead = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert!(
        ask(&format!(
            "CONNECT 127.0.0.1:{dead} HTTP/1.1\r\nProxy-Authorization: Basic {good}\r\n\r\n"
        ))
        .contains("502")
    );
    // Слишком длинный заголовок — просто закрыть.
    let long = format!("CONNECT a:1 HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(40_000));
    let mut c = TcpStream::connect(proxy.addr()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let _ = c.write_all(long.as_bytes());
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out);
    assert!(out.is_empty());
}

/// 64 молчащих соединения (например, зависший usque) занимают все места на
/// FIRST_TIMEOUT: следующее, уже настоящее, соединение сбрасывается сразу.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn connection_cap_is_reachable() {
    let proxy = Proxy::start(vec![], no_engine()).unwrap();
    let mut idle = Vec::new();
    for _ in 0..MAX_CONN {
        idle.push(TcpStream::connect(proxy.addr()).unwrap());
    }
    thread::sleep(Duration::from_millis(300));
    let mut c = TcpStream::connect(proxy.addr()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let _ = c.write_all(b"CONNECT 127.0.0.1:1 HTTP/1.1\r\n\r\n");
    let mut out = Vec::new();
    let r = c.read_to_end(&mut out);
    eprintln!(
        "65-е соединение: {r:?}, ответ {:?}",
        String::from_utf8_lossy(&out)
    );
    assert!(out.is_empty(), "ожидали сброс при переполнении");
    drop(idle);
    // После закрытия места освобождаются.
    thread::sleep(Duration::from_millis(500));
    let mut c = TcpStream::connect(proxy.addr()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    c.write_all(b"CONNECT 127.0.0.1:1 HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out);
    assert!(String::from_utf8_lossy(&out).contains("407"));
}

/// Мусор в слушатель: ни паники, ни утечки мест.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn garbage_does_not_kill_listener() {
    let proxy = Proxy::start(vec![], no_engine()).unwrap();
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let mut handles = Vec::new();
    for i in 0..300 {
        let addr = proxy.addr();
        let data = {
            let n = (rng.next() % 3000) as usize;
            rng.bytes(n)
        };
        let tail = i % 3 == 0;
        handles.push(thread::spawn(move || {
            if let Ok(mut c) = TcpStream::connect(addr) {
                let _ = c.write_all(&data);
                if tail {
                    let _ = c.write_all(b"\r\n\r\n");
                }
                let _ = c.shutdown(std::net::Shutdown::Write);
                c.set_read_timeout(Some(Duration::from_secs(12))).unwrap();
                let mut sink = Vec::new();
                let _ = c.read_to_end(&mut sink);
            }
        }));
        if handles.len() >= 40 {
            for h in handles.drain(..) {
                h.join().unwrap();
            }
        }
    }
    for h in handles {
        h.join().unwrap();
    }
    thread::sleep(Duration::from_millis(300));
    let mut c = TcpStream::connect(proxy.addr()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    c.write_all(b"CONNECT 127.0.0.1:1 HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out);
    assert!(String::from_utf8_lossy(&out).contains("407"));
}

/// Разборщики на случайных и испорченных данных: без паник и выходов за границы.
#[test]
fn fuzz_parsers() {
    let mut rng = Rng(0xdead_beef_cafe_f00d);
    let base = super::tests::hello("consumer-masque.cloudflareclient.com");
    let start = Instant::now();
    let mut iters = 0u64;
    while start.elapsed() < Duration::from_secs(2) {
        iters += 1;
        let data = if rng.next() % 2 == 0 {
            {
                let n = (rng.next() % 600) as usize;
                rng.bytes(n)
            }
        } else {
            let mut d = base.clone();
            for _ in 0..(1 + rng.next() % 6) {
                let i = (rng.next() as usize) % d.len();
                d[i] = rng.next() as u8;
            }
            let cut = (rng.next() as usize) % (d.len() + 1);
            d.truncate(cut.max(1));
            d
        };
        let payload = if data.len() > 5 {
            &data[5..]
        } else {
            &data[..]
        };
        if let Some((s, n)) = find_sni(payload) {
            assert!(s + n <= payload.len());
        }
        for st in Strategy::ALL {
            let pos = split_positions(payload, st);
            let parts = records(payload, [3, 1], &pos);
            let joined: Vec<u8> = parts.iter().flat_map(|p| p[5..].to_vec()).collect();
            assert_eq!(joined, payload);
        }
        let _ = parse_connect(&data);
        let _ = authorized(&data, "Basic x");
    }
    eprintln!("fuzz_parsers: {iters} итераций");
}
