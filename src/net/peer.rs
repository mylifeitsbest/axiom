//! Кто подключился к релею на 127.0.0.1: пускаем только процессы того же
//! пользователя, что и Axiom.
//!
//! У движка нет пароля к SOCKS5 (Chromium его не умеет), поэтому релей проверяет
//! владельца соединения у системы. Граница — пользователь, а не процесс: программа
//! того же пользователя и так может прочитать ключи WARP из профиля и запустить
//! `usque` сама. А вот другой пользователь компьютера через Axiom в WARP не выйдет.
//!
//! Спросить систему не вышло — пускаем: лучше без защиты, чем без страниц.

use std::net::{SocketAddr, TcpStream};

/// Соединение открыл процесс того же пользователя (или это не выяснить).
pub fn allowed(stream: &TcpStream) -> bool {
    let (Ok(relay), Ok(peer)) = (stream.local_addr(), stream.peer_addr()) else {
        return true;
    };
    owner_matches(peer, relay).unwrap_or(true)
}

/// `Some(true/false)` — владелец найден; `None` — не нашли.
#[cfg(target_os = "linux")]
fn owner_matches(peer: SocketAddr, relay: SocketAddr) -> Option<bool> {
    let table = match (peer, relay) {
        (SocketAddr::V4(_), SocketAddr::V4(_)) => "/proc/net/tcp",
        _ => "/proc/net/tcp6",
    };
    let text = std::fs::read_to_string(table).ok()?;
    let uid = owner_uid(&text, peer, relay)?;
    // SAFETY: geteuid не имеет предусловий и не может завершиться ошибкой.
    Some(uid == unsafe { libc::geteuid() })
}

/// Строка `/proc/net/tcp`, где локальный адрес — `peer`, удалённый — `relay`
/// (сокет того, кто подключился), и её uid.
#[cfg(any(target_os = "linux", test))]
fn owner_uid(text: &str, peer: SocketAddr, relay: SocketAddr) -> Option<u32> {
    let (want_local, want_remote) = (proc_addr(peer)?, proc_addr(relay)?);
    text.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (local, remote, uid) = (fields.get(1)?, fields.get(2)?, fields.get(7)?);
        (local.eq_ignore_ascii_case(&want_local) && remote.eq_ignore_ascii_case(&want_remote))
            .then(|| uid.parse().ok())
            .flatten()
    })
}

/// Адрес так, как его пишет ядро: IPv4 — слово в порядке байт машины, порт — hex.
#[cfg(any(target_os = "linux", test))]
fn proc_addr(addr: SocketAddr) -> Option<String> {
    match addr {
        SocketAddr::V4(a) => Some(format!(
            "{:08X}:{:04X}",
            u32::from_ne_bytes(a.ip().octets()),
            a.port()
        )),
        SocketAddr::V6(a) => {
            let o = a.ip().octets();
            let words: String = o
                .chunks(4)
                .map(|c| format!("{:08X}", u32::from_ne_bytes([c[0], c[1], c[2], c[3]])))
                .collect();
            Some(format!("{words}:{:04X}", a.port()))
        }
    }
}

#[cfg(windows)]
fn owner_matches(peer: SocketAddr, relay: SocketAddr) -> Option<bool> {
    let pid = owner_pid(peer, relay)?;
    if pid == std::process::id() {
        return Some(true);
    }
    let (ours, theirs) = (user_sid(None)?, user_sid(Some(pid))?);
    Some(ours == theirs)
}

/// Процесс, которому принадлежит сокет `peer → relay` (IPv4).
#[cfg(windows)]
fn owner_pid(peer: SocketAddr, relay: SocketAddr) -> Option<u32> {
    use windows::Win32::{
        Foundation::NO_ERROR,
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        Networking::WinSock::AF_INET,
    };
    let (SocketAddr::V4(peer), SocketAddr::V4(relay)) = (peer, relay) else {
        return None;
    };
    let mut size = 0u32;
    // SAFETY: первый вызов только узнаёт размер таблицы.
    unsafe {
        let _ = GetExtendedTcpTable(
            None,
            std::ptr::from_mut(&mut size),
            false,
            u32::from(AF_INET.0),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        );
    }
    // Запас: между вызовами соединений может прибавиться.
    let mut buf = vec![0u64; (size as usize + 4096).div_ceil(8)];
    let mut size = u32::try_from(buf.len() * 8).ok()?;
    // SAFETY: буфер выровнен по 8 и не меньше `size` байт.
    let rc = unsafe {
        GetExtendedTcpTable(
            Some(buf.as_mut_ptr().cast()),
            std::ptr::from_mut(&mut size),
            false,
            u32::from(AF_INET.0),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    };
    if rc != NO_ERROR.0 {
        return None;
    }
    // SAFETY: система заполнила буфер таблицей MIB_TCPTABLE_OWNER_PID.
    let table = unsafe { &*buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>() };
    // SAFETY: строк ровно dwNumEntries, все внутри буфера.
    let rows: &[MIB_TCPROW_OWNER_PID] =
        unsafe { std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize) };
    let port = |p: u32| u16::from_be(p as u16);
    let ip = |a: u32| std::net::Ipv4Addr::from(a.to_ne_bytes());
    rows.iter()
        .find(|r| {
            ip(r.dwLocalAddr) == *peer.ip()
                && port(r.dwLocalPort) == peer.port()
                && ip(r.dwRemoteAddr) == *relay.ip()
                && port(r.dwRemotePort) == relay.port()
        })
        .map(|r| r.dwOwningPid)
}

/// SID пользователя процесса (`None` — свой) байтами.
#[cfg(windows)]
fn user_sid(pid: Option<u32>) -> Option<Vec<u8>> {
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };
    // SAFETY: описатели закрываются ниже; буфер выровнен и нужного размера.
    unsafe {
        let process = match pid {
            None => GetCurrentProcess(),
            Some(pid) => OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?,
        };
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, std::ptr::from_mut(&mut token));
        if pid.is_some() {
            let _ = CloseHandle(process);
        }
        opened.ok()?;
        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, std::ptr::from_mut(&mut size));
        let mut buf = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let got = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size,
            std::ptr::from_mut(&mut size),
        );
        let _ = CloseHandle(token);
        got.ok()?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let sid = user.User.Sid;
        let len = GetLengthSid(sid) as usize;
        Some(std::slice::from_raw_parts(sid.0.cast::<u8>(), len).to_vec())
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn owner_matches(_peer: SocketAddr, _relay: SocketAddr) -> Option<bool> {
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};

    use super::*;

    #[test]
    fn own_connection_is_allowed() {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let _c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        assert!(allowed(&s));
        #[cfg(target_os = "linux")]
        assert_eq!(
            owner_matches(s.peer_addr().unwrap(), s.local_addr().unwrap()),
            Some(true),
            "свой сокет должен находиться в /proc/net/tcp"
        );
    }

    #[test]
    fn reads_proc_net_tcp() {
        let peer: SocketAddr = "127.0.0.1:40000".parse().unwrap();
        let relay: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        let (l, r) = (proc_addr(peer).unwrap(), proc_addr(relay).unwrap());
        let text = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             0: {r} {l} 01 00000000:00000000 00:00000000 00000000  1000        0 1\n\
             1: {l} {r} 01 00000000:00000000 00:00000000 00000000  1001        0 2\n"
        );
        assert_eq!(owner_uid(&text, peer, relay), Some(1001));
        let other: SocketAddr = "127.0.0.1:40001".parse().unwrap();
        assert_eq!(owner_uid(&text, other, relay), None);
    }
}
