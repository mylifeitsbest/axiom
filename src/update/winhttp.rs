use std::{
    ffi::c_void,
    io::{self, Read},
    ptr::null_mut,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{HSTRING, PCWSTR, w},
};

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(raw))
        }
    }

    fn set_option(&self, option: u32, value: u32) -> windows::core::Result<()> {
        unsafe { WinHttpSetOption(Some(self.0), option, Some(&value.to_ne_bytes())) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub(super) struct Response {
    request: Handle,
    _connection: Handle,
    _session: Handle,
    deadline: Instant,
    pub status: u32,
}

impl Response {
    pub fn get(url: &str, follow: bool, token: Option<&str>, seconds: u32) -> Result<Self> {
        let deadline = Instant::now() + Duration::from_secs(u64::from(seconds));
        let url = url::Url::parse(url)?;
        let host = url.host_str().context("в адресе обновления нет сервера")?;
        let secure = url.scheme() == "https";
        ensure!(
            secure || (cfg!(debug_assertions) && url.scheme() == "http" && host == "127.0.0.1"),
            "обновления доступны только по HTTPS"
        );
        let port = url.port_or_known_default().context("неизвестный порт")?;
        let host = HSTRING::from(host);
        let target = HSTRING::from(&url[url::Position::BeforePath..url::Position::AfterQuery]);
        let agent = HSTRING::from(format!("Axiom/{}", super::Version::current()));
        let mut status = 0u32;
        let mut length = size_of::<u32>() as u32;

        // Все операции синхронные, на рабочем потоке обновлений.
        unsafe {
            let session = Handle::new(WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            // В Windows 8 WinHTTP по умолчанию не предлагает TLS 1.2.
            session.set_option(
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
            )?;
            WinHttpSetTimeouts(session.0, 15_000, 15_000, 15_000, 15_000)?;
            let connection = Handle::new(WinHttpConnect(session.0, &host, port, 0))?;
            let flags = if secure {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS(0)
            };
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &target,
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            ))?;
            if !follow || token.is_some() {
                request.set_option(
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
                )?;
            }
            let auth = token.map(|token| {
                format!("Authorization: Bearer {token}\r\n")
                    .encode_utf16()
                    .collect::<Vec<_>>()
            });
            WinHttpSendRequest(request.0, auth.as_deref(), None, 0, 0, 0)?;
            WinHttpReceiveResponse(request.0, null_mut())?;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut length,
                null_mut(),
            )?;
            Ok(Self {
                request,
                _connection: connection,
                _session: session,
                deadline,
                status,
            })
        }
    }

    pub fn location(&self) -> Result<String> {
        ensure!(
            (300..400).contains(&self.status),
            "сервер не перенаправил запрос (HTTP {})",
            self.status
        );
        let mut buffer = vec![0u16; 8192];
        let mut length = (buffer.len() * size_of::<u16>()) as u32;
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                Some(buffer.as_mut_ptr().cast()),
                &mut length,
                null_mut(),
            )?;
        }
        Ok(String::from_utf16(
            &buffer[..length as usize / size_of::<u16>()],
        )?)
    }

    pub fn require_success(&self) -> Result<()> {
        ensure!(self.status == 200, "сервер вернул HTTP {}", self.status);
        Ok(())
    }

    pub fn body(self, limit: u64) -> Result<Vec<u8>> {
        let mut body = Vec::new();
        self.take(limit + 1).read_to_end(&mut body)?;
        ensure!(body.len() as u64 <= limit, "слишком большой ответ сервера");
        Ok(body)
    }
}

impl Read for Response {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut read = 0;
        unsafe {
            WinHttpReadData(
                self.request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len().min(u32::MAX as usize) as u32,
                &mut read,
            )
            .map_err(io::Error::other)?;
        }
        Ok(read as usize)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    use super::{Context, Response, Result};

    #[test]
    fn reads_location_and_follows_asset_redirect_without_curl() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = thread::spawn(move || -> Result<()> {
            for (path, response) in [
                (
                    "/latest",
                    "302 Found\r\nLocation: /releases/tag/v0.7.3\r\nContent-Length: 0\r\n\r\n",
                ),
                (
                    "/download",
                    "302 Found\r\nLocation: /asset\r\nContent-Length: 0\r\n\r\n",
                ),
                ("/asset", "200 OK\r\nContent-Length: 4\r\n\r\ndata"),
            ] {
                let (mut stream, _) = listener.accept()?;
                let mut lines = BufReader::new(&stream).lines();
                assert_eq!(
                    lines.next().context("нет строки запроса")??,
                    format!("GET {path} HTTP/1.1")
                );
                for line in lines {
                    if line?.is_empty() {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 {}",
                    response.replacen("\r\n", "\r\nConnection: close\r\n", 1)
                )?;
            }
            Ok(())
        });

        let latest = Response::get(&format!("{base}/latest"), false, None, 5)?;
        assert_eq!(latest.location()?, "/releases/tag/v0.7.3");
        let asset = Response::get(&format!("{base}/download"), true, None, 5)?;
        asset.require_success()?;
        assert_eq!(asset.body(4)?, b"data");
        server
            .join()
            .map_err(|_| anyhow::anyhow!("сервер завершился с ошибкой"))??;
        Ok(())
    }
}
