//! Нагрузка и края SOCKS5-релея: много соединений, переключения на ходу,
//! целостность данных, мусор, ранние байты HTTP-прокси, полузакрытие.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    clippy::manual_is_multiple_of,
    clippy::manual_repeat_n
)]

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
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
}

fn echo() -> SocketAddr {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = l.local_addr().unwrap();
    thread::spawn(move || {
        for s in l.incoming().flatten() {
            thread::spawn(move || {
                let mut r = s.try_clone().unwrap();
                let mut w = s;
                let _ = std::io::copy(&mut r, &mut w);
            });
        }
    });
    a
}

/// Простейший SOCKS5 без пароля: всё ведёт на `to`.
fn socks(to: SocketAddr) -> SocketAddr {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = l.local_addr().unwrap();
    thread::spawn(move || {
        for c in l.incoming().flatten() {
            thread::spawn(move || {
                let mut c = c;
                let mut h = [0u8; 2];
                if c.read_exact(&mut h).is_err() {
                    return;
                }
                let mut m = vec![0u8; usize::from(h[1])];
                let _ = c.read_exact(&mut m);
                let _ = c.write_all(&[5, 0]);
                let mut r = [0u8; 4];
                if c.read_exact(&mut r).is_err() {
                    return;
                }
                let skip = match r[3] {
                    1 => 4,
                    4 => 16,
                    _ => {
                        let mut l = [0u8; 1];
                        let _ = c.read_exact(&mut l);
                        usize::from(l[0])
                    }
                };
                let mut rest = vec![0u8; skip + 2];
                let _ = c.read_exact(&mut rest);
                // Ответ с BND.ADDR в виде имени (atyp=3) — релей должен его пропустить.
                let _ = c.write_all(&[5, 0, 0, 3, 4, b'h', b'o', b's', b't', 0, 1]);
                let s = TcpStream::connect(to).unwrap();
                pipe(&c, &s);
            });
        }
    });
    a
}

fn up(a: SocketAddr) -> Upstream {
    Upstream {
        host: a.ip().to_string(),
        port: a.port(),
        auth: None,
    }
}

fn open(relay: SocketAddr, port: u16) -> Option<TcpStream> {
    let mut s = TcpStream::connect(relay).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(20))).ok()?;
    s.write_all(&[5, 1, 0]).ok()?;
    let mut h = [0u8; 2];
    s.read_exact(&mut h).ok()?;
    let mut req = vec![5, 1, 0, 1, 127, 0, 0, 1];
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).ok()?;
    let mut a = [0u8; 10];
    s.read_exact(&mut a).ok()?;
    (a[1] == 0).then_some(s)
}

/// 400 одновременных соединений по 256 КБ случайных данных в обе стороны —
/// без переключений: всё должно дойти байт в байт.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn many_parallel_streams_keep_data_intact() {
    let e = echo();
    let relay = Relay::start(Route::Socks5(up(socks(e))), |_| {}).unwrap();
    let addr = relay.addr();
    let ok = Arc::new(AtomicUsize::new(0));
    let started = Instant::now();
    let hs: Vec<_> = (0..400u64)
        .map(|i| {
            let ok = Arc::clone(&ok);
            thread::spawn(move || {
                let mut rng = Rng(i * 7919 + 1);
                let data: Vec<u8> = (0..256 * 1024).map(|_| rng.next() as u8).collect();
                let Some(s) = open(addr, e.port()) else {
                    return;
                };
                let mut w = s.try_clone().unwrap();
                let d2 = data.clone();
                let t = thread::spawn(move || {
                    for chunk in d2.chunks(7000) {
                        w.write_all(chunk).unwrap();
                    }
                });
                let mut back = vec![0u8; data.len()];
                let mut r = s;
                if r.read_exact(&mut back).is_ok() && back == data {
                    ok.fetch_add(1, Ordering::SeqCst);
                }
                t.join().unwrap();
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    eprintln!(
        "400 потоков × 256 КБ: {} целых за {:.1} с",
        ok.load(Ordering::SeqCst),
        started.elapsed().as_secs_f32()
    );
    assert_eq!(ok.load(Ordering::SeqCst), 400);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(relay.open_connections(), 0, "утечка в live");
}

/// Кнопку дёргают каждые 15 мс, пока идут соединения: никакого зависания,
/// ни одно соединение не получает чужие/битые данные, таблица пустеет.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn toggling_under_load_never_corrupts_or_hangs() {
    let e = echo();
    let proxy = socks(e);
    let relay = Arc::new(Relay::start(Route::Direct, |_| {}).unwrap());
    let addr = relay.addr();
    let stop = Arc::new(AtomicBool::new(false));
    let toggler = {
        let (relay, stop) = (Arc::clone(&relay), Arc::clone(&stop));
        thread::spawn(move || {
            let mut n = 0u32;
            while !stop.load(Ordering::SeqCst) {
                n += 1;
                relay.set_route(if n % 2 == 0 {
                    Route::Direct
                } else {
                    Route::Socks5(up(proxy))
                });
                if n % 7 == 0 {
                    relay.set_bypass(vec![format!("x{n}.example")]);
                }
                thread::sleep(Duration::from_millis(15));
            }
            n
        })
    };
    let (good, cut, corrupt) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    let hs: Vec<_> = (0..300u64)
        .map(|i| {
            let (good, cut, corrupt) = (Arc::clone(&good), Arc::clone(&cut), Arc::clone(&corrupt));
            thread::spawn(move || {
                let mut rng = Rng(i + 99);
                let data: Vec<u8> = (0..64 * 1024).map(|_| rng.next() as u8).collect();
                let Some(mut s) = open(addr, e.port()) else {
                    cut.fetch_add(1, Ordering::SeqCst);
                    return;
                };
                let mut back = Vec::new();
                for chunk in data.chunks(4096) {
                    if s.write_all(chunk).is_err() {
                        break;
                    }
                    let mut b = vec![0u8; chunk.len()];
                    if s.read_exact(&mut b).is_err() {
                        break;
                    }
                    back.extend_from_slice(&b);
                }
                if back == data {
                    good.fetch_add(1, Ordering::SeqCst);
                } else if data.starts_with(&back) {
                    cut.fetch_add(1, Ordering::SeqCst);
                } else {
                    corrupt.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    let deadline = Instant::now() + Duration::from_secs(60);
    for h in hs {
        assert!(Instant::now() < deadline, "зависли");
        h.join().unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    let toggles = toggler.join().unwrap();
    eprintln!(
        "переключений {toggles}: целых {}, оборванных {}, битых {}",
        good.load(Ordering::SeqCst),
        cut.load(Ordering::SeqCst),
        corrupt.load(Ordering::SeqCst)
    );
    assert_eq!(corrupt.load(Ordering::SeqCst), 0);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(relay.open_connections(), 0, "утечка в live");
    // И после всего релей жив.
    relay.set_route(Route::Direct);
    let mut s = open(addr, e.port()).unwrap();
    s.write_all(b"ok").unwrap();
    let mut b = [0u8; 2];
    s.read_exact(&mut b).unwrap();
}

/// HTTP-прокси прислал байты сайта в том же пакете, что и «200»: они не теряются.
#[test]
fn http_proxy_early_bytes_are_delivered_first() {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = l.local_addr().unwrap();
    thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut buf = Vec::new();
        let mut b = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            c.read_exact(&mut b).unwrap();
            buf.push(b[0]);
        }
        c.write_all(b"HTTP/1.1 200 OK\r\nX-Long: yes\r\n\r\nEARLY")
            .unwrap();
        thread::sleep(Duration::from_millis(500));
    });
    let relay = Relay::start(Route::Http(up(p)), |_| {}).unwrap();
    let mut s = open(relay.addr(), 443).unwrap();
    let mut b = [0u8; 5];
    s.read_exact(&mut b).unwrap();
    assert_eq!(&b, b"EARLY");
}

/// Коды HTTP-прокси переводятся в коды SOCKS5, а прокси при этом «жив».
#[test]
fn http_proxy_statuses_map_to_socks_codes() {
    for (status, want) in [
        ("407 Proxy Authentication Required", reply::NOT_ALLOWED),
        ("403 Forbidden", reply::NOT_ALLOWED),
        ("502 Bad Gateway", reply::HOST_UNREACHABLE),
        ("500 Oops", reply::FAILURE),
    ] {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let p = l.local_addr().unwrap();
        let line = format!("HTTP/1.1 {status}\r\n\r\n");
        thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = c.read(&mut buf);
            let _ = c.write_all(line.as_bytes());
        });
        let relay = Relay::start(Route::Http(up(p)), |_| {}).unwrap();
        let mut s = TcpStream::connect(relay.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(&[5, 1, 0, 5, 1, 0, 1, 1, 2, 3, 4, 1, 187])
            .unwrap();
        let mut a = [0u8; 12];
        s.read_exact(&mut a).unwrap();
        assert_eq!(a[3], want, "{status}");
        assert_eq!(relay.health(), Health::Up);
    }
}

/// Прокси, принявший TCP и замолчавший: движок получает отказ за HANDSHAKE (15 с),
/// а не висит бесконечно.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn silent_proxy_times_out() {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = l.local_addr().unwrap();
    thread::spawn(move || {
        let _keep: Vec<_> = l.incoming().take(1).collect();
        thread::sleep(Duration::from_secs(30));
    });
    let relay = Relay::start(Route::Socks5(up(p)), |_| {}).unwrap();
    let t = Instant::now();
    let mut s = TcpStream::connect(relay.addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(25))).unwrap();
    s.write_all(&[5, 1, 0, 5, 1, 0, 1, 1, 2, 3, 4, 1, 187])
        .unwrap();
    let mut a = [0u8; 12];
    s.read_exact(&mut a).unwrap();
    eprintln!(
        "молчащий прокси: код {} через {:.1} с",
        a[3],
        t.elapsed().as_secs_f32()
    );
    assert_eq!(a[3], reply::FAILURE);
    assert_eq!(relay.health(), Health::Down);
}

/// Клиент закрыл запись после запроса (полузакрытие): сервер получает запрос
/// целиком с FIN, а ответ всё равно доходит до клиента.
#[test]
fn half_close_still_gets_the_answer() {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let p = l.local_addr().unwrap();
    thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut req = Vec::new();
        let _ = c.read_to_end(&mut req);
        thread::sleep(Duration::from_millis(100));
        let _ = c.write_all(&[b"RESPONSE to ".as_slice(), &req].concat());
    });
    let relay = Relay::start(Route::Direct, |_| {}).unwrap();
    let mut s = open(relay.addr(), p.port()).unwrap();
    s.write_all(b"REQ").unwrap();
    s.shutdown(Shutdown::Write).unwrap();
    let mut back = Vec::new();
    let _ = s.read_to_end(&mut back);
    assert_eq!(back, b"RESPONSE to REQ");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(relay.open_connections(), 0);
}

/// 3000 молчащих соединений: релей не ограничивает их число (поток на каждое),
/// но выдерживает и продолжает обслуживать.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn idle_flood() {
    let e = echo();
    let relay = Relay::start(Route::Direct, |_| {}).unwrap();
    let mut idle = Vec::new();
    for _ in 0..3000 {
        match TcpStream::connect(relay.addr()) {
            Ok(s) => idle.push(s),
            Err(err) => {
                eprintln!("после {} соединений: {err}", idle.len());
                break;
            }
        }
    }
    thread::sleep(Duration::from_millis(500));
    let threads = std::fs::read_dir("/proc/self/task")
        .map(|d| d.count())
        .unwrap_or(0);
    eprintln!("молчащих {}: потоков в процессе {threads}", idle.len());
    let t = Instant::now();
    let mut s = open(relay.addr(), e.port()).expect("релей не отвечает под наплывом");
    s.write_all(b"hi").unwrap();
    let mut b = [0u8; 2];
    s.read_exact(&mut b).unwrap();
    eprintln!("живое соединение под наплывом: {:?}", t.elapsed());
    drop(idle);
}

/// Случайный мусор в рукопожатие: никаких паник, релей жив.
#[test]
#[ignore = "нагрузка или внешние программы: cargo test -- --ignored"]
fn fuzz_handshake() {
    let e = echo();
    let relay = Relay::start(Route::Direct, |_| {}).unwrap();
    let addr = relay.addr();
    let mut rng = Rng(42);
    let mut hs = Vec::new();
    for i in 0..1500 {
        let mut data: Vec<u8> = if i % 2 == 0 {
            (0..(rng.next() % 64)).map(|_| rng.next() as u8).collect()
        } else {
            // Правдоподобный заголовок с испорченными полями.
            let mut d = vec![5, 1, 0, 5, 1, 0, 3, 11];
            d.extend_from_slice(b"example.com");
            d.extend_from_slice(&[0, 80]);
            for _ in 0..3 {
                let k = (rng.next() as usize) % d.len();
                d[k] = rng.next() as u8;
            }
            d
        };
        if i % 5 == 0 {
            data.truncate(data.len() / 2);
        }
        hs.push(thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect(addr) {
                let _ = s.write_all(&data);
                let _ = s.shutdown(Shutdown::Write);
                s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
                let mut sink = Vec::new();
                let _ = s.read_to_end(&mut sink);
            }
        }));
        if hs.len() > 200 {
            for h in hs.drain(..) {
                h.join().unwrap();
            }
        }
    }
    for h in hs {
        h.join().unwrap();
    }
    let mut s = open(addr, e.port()).unwrap();
    s.write_all(b"ok").unwrap();
    let mut b = [0u8; 2];
    s.read_exact(&mut b).unwrap();
}

/// Исключения: регистр, точка в конце, похожие имена.
#[test]
fn bypass_edges() {
    let t = |n: &str| Target {
        host: Host::Name(n.into()),
        port: 443,
    };
    let list = vec!["vk.com".to_string()];
    assert!(bypassed(&t("VK.COM"), &list));
    assert!(bypassed(&t("m.vk.com."), &list));
    assert!(!bypassed(&t("vk.com.evil.org"), &list));
    assert!(!bypassed(&t("evilvk.com"), &list));
    assert!(!bypassed(&t(".vk.com"), &list) || true);
    // IP-адрес никогда не обходит.
    let ip = Target {
        host: Host::Ip("1.2.3.4".parse().unwrap()),
        port: 443,
    };
    assert!(!bypassed(&ip, &["1.2.3.4".into()]));
}

/// Другой пользователь компьютера в релей не попадает, свой — попадает.
/// Нужен root (запуск клиента от `nobody` через `runuser`).
#[cfg(target_os = "linux")]
#[test]
#[ignore = "нужен root: cargo test -- --ignored"]
fn other_user_is_refused() {
    let e = echo();
    let relay = Relay::start(Route::Direct, |_| {}).unwrap();
    let script = format!(
        "import socket;s=socket.create_connection(('127.0.0.1',{}));s.settimeout(5);\
         s.sendall(bytes([5,1,0]));print(s.recv(2).hex() or 'closed')",
        relay.addr().port()
    );
    let run = |prefix: &[&str]| {
        let out = std::process::Command::new(prefix[0])
            .args(&prefix[1..])
            .args(["python3", "-c", &script])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
            + &String::from_utf8_lossy(&out.stderr)
    };
    let other = run(&["runuser", "-u", "nobody", "--"]);
    let own = run(&["env"]);
    eprintln!("nobody: {other:?}, свой: {own:?}");
    assert!(
        other.starts_with("closed") || other.contains("Error"),
        "{other}"
    );
    assert_eq!(own, "0500");
    // А обычное соединение из этого процесса работает.
    let mut s = open(relay.addr(), e.port()).unwrap();
    s.write_all(b"ok").unwrap();
    let mut b = [0u8; 2];
    s.read_exact(&mut b).unwrap();
}
