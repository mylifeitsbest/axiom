//! ИИ-агент помощника. Вопрос из чата помощника (ui/helper.js, ui/agent.js) уходит
//! модели через посредника на Cloudflare (`server/helper-ai`), ответ — что сказать
//! и какие действия выполнить в браузере — возвращается интерфейсу окна, которое
//! спрашивало. Действия выполняет интерфейс теми же командами, что и его кнопки.
//!
//! Запрос уходит только по вопросу человека и только пока включено «ИИ в помощнике»
//! (`helper_ai`, описано в PRIVACY.md); в окнах инкогнито — никогда. В запросе —
//! текст вопроса, найденные по нему настройки и, если модель попросила, названия
//! и сайты вкладок окна. Ключа модели в браузере нет: он у посредника.
//!
//! Сеть — системный curl в своём потоке, той же дорогой, что вкладки (напрямую
//! или через WARP/свой прокси, как стоит щит).

use std::{
    io::{Read, Write},
    process::Stdio,
    thread,
};

use serde_json::Value;
use tao::event_loop::EventLoopProxy;

use crate::{events::UserEvent, tabs::WinId};

/// Адрес посредника.
const ENDPOINT: &str = "https://axiom-agent.axiom-browser.workers.dev/v1/agent";
/// Самый большой запрос интерфейса: вопрос, контекст и до двух шагов «модель
/// попросила данные — вот они». Посредник принимает столько же.
pub const MAX_BODY: usize = 24 * 1024;
const MAX_REPLY: u64 = 32 * 1024;

/// Ответ посредника на вопрос `id` окна `win`.
#[derive(Debug)]
pub struct Reply {
    pub win: WinId,
    pub id: u32,
    /// Ответ модели (`say`, `do`, `need`) или почему его нет: `net` — не достучались,
    /// `limit` — у всех моделей кончился лимит, `slow` — слишком часто, `upstream`,
    /// `bad` — посредник не принял запрос.
    pub result: Result<Value, String>,
}

/// Адрес посредника. В debug его можно подменить локальным (`wrangler dev`).
fn endpoint() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("AXIOM_AGENT_URL")
        && (url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
    {
        return url;
    }
    ENDPOINT.to_string()
}

/// Спросить посредника в фоне; ответ придёт событием [`UserEvent::Agent`].
pub fn ask(win: WinId, id: u32, body: String, events: &EventLoopProxy<UserEvent>) {
    let events = events.clone();
    let spawned = thread::Builder::new().name("agent".into()).spawn(move || {
        let result = fetch(&endpoint(), &body);
        let _ = events.send_event(UserEvent::Agent(Reply { win, id, result }));
    });
    if let Err(err) = spawned {
        eprintln!("помощник: поток не запустился: {err}");
    }
}

fn fetch(url: &str, body: &str) -> Result<Value, String> {
    let mut cmd = crate::stats::curl();
    // Повторные ключи curl заменяют прежние: свои сроки (модель может думать,
    // а посредник — перебирать модели) и вывод ответа с кодом в конце.
    cmd.args([
        "--connect-timeout",
        "8",
        "--max-time",
        "45",
        "--max-redirs",
        "0",
        "-X",
        "POST",
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json",
        "--data-binary",
        "@-",
        "--write-out",
        "\n%{http_code}",
    ]);
    if url.starts_with("https://") {
        cmd.args(["--proto", "=https"]);
    } else {
        // Локальный посредник для проверки (только debug, см. `endpoint`).
        cmd.args(["--proto", "=http"]);
    }
    crate::net::route_curl(&mut cmd);
    cmd.arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|_| "net".to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        // Не записалось — curl отправит пустое тело, посредник ответит `bad`.
        let _ = stdin.write_all(body.as_bytes());
    }
    let mut out = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout.take(MAX_REPLY).read_to_end(&mut out);
    }
    let status = child.wait().map_err(|_| "net".to_string())?;
    if !status.success() {
        return Err("net".into());
    }
    parse(&String::from_utf8_lossy(&out))
}

/// Вывод curl: тело ответа, перевод строки, код HTTP.
fn parse(out: &str) -> Result<Value, String> {
    let (body, code) = out.rsplit_once('\n').ok_or("net")?;
    let code: u16 = code.trim().parse().map_err(|_| "net")?;
    let value: Option<Value> = serde_json::from_str(body).ok();
    if code == 200 {
        return match value {
            Some(v @ Value::Object(_)) => Ok(v),
            _ => Err("upstream".into()),
        };
    }
    // Ошибка посредника — одно слово из его списка, остальное — «не достучались».
    let error = value
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(Value::as_str)
        .filter(|e| ["limit", "slow", "upstream", "bad", "too_big"].contains(e))
        .unwrap_or(if code == 0 { "net" } else { "upstream" });
    Err(error.into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn answer_is_read_from_curl_output() {
        let v = parse("{\"say\":\"Открываю\",\"do\":[],\"need\":null}\n200").unwrap();
        assert_eq!(v["say"], "Открываю");
        assert_eq!(parse("{\"error\":\"limit\"}\n429").unwrap_err(), "limit");
        assert_eq!(parse("{\"error\":\"slow\"}\n429").unwrap_err(), "slow");
        assert_eq!(
            parse("<html>Bad gateway</html>\n502").unwrap_err(),
            "upstream"
        );
        assert_eq!(
            parse("{\"error\":\"<script>\"}\n400").unwrap_err(),
            "upstream"
        );
        assert_eq!(parse("\n000").unwrap_err(), "net");
        assert_eq!(parse("[1,2]\n200").unwrap_err(), "upstream");
        assert_eq!(parse("").unwrap_err(), "net");
    }

    #[test]
    fn release_build_asks_only_the_real_endpoint() {
        assert!(ENDPOINT.starts_with("https://"));
        assert!(ENDPOINT.ends_with("/v1/agent"));
    }
}
