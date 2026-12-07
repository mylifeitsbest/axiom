//! Закрытая бета: заявка, её решение и ключ к бета-сборкам.
//!
//! Бета-сборки лежат не на GitHub, а на сервере статистики, и он отдаёт их только
//! копии Axiom, чью заявку одобрили. Заявку подают из «Настройки → Система»:
//! случайный ключ этой копии (128 бит, с пингами и отчётами не связан) уходит на
//! `POST {STATS_URL}/ba` вместе с тем, что человек написал. Пока заявка ждёт
//! решения, Axiom раз в минуту спрашивает о ней (`POST /bs`). Одобрили — бета
//! включается сама, ключ идёт в заголовке Authorization за бета-сборками
//! (`GET /b/<файл>`). Отозвали или отклонили — бета выключается, а бета-сборка
//! возвращается на обычную версию (см. `Updater::rollback`). Пока заявка ждёт
//! решения, бета-сборка остаётся (новых, пока не одобрят, не будет): откатись она
//! на выпуск без закрытой беты — одобрение там увидеть было бы нечем.
//!
//! Ключ и решение — в `beta.json` профиля.
//!
//! Кто был в бете, пока она была открытой, получает приглашение: окошко просит ник
//! в Telegram, чтобы добавить человека в группу бета-тестеров. Ник уходит заявкой
//! с пометкой «был в открытой бете». «Не надо» (или 3 дня без ответа) — откат;
//! включили бету на выпуске снова — приглашение ещё раз (`reinvite`).

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tao::event_loop::EventLoopProxy;

use super::UpdateEvent;
use crate::events::UserEvent;

const FILE: &str = "beta.json";
/// Как часто спрашивать о заявке, которая ждёт решения.
const ASK_EVERY: Duration = Duration::from_secs(60);
const WARMUP: Duration = Duration::from_secs(30);
/// Что можно написать в заявке (столько же принимает сервер).
pub const MAX_CONTACT: usize = 200;
pub const MAX_ABOUT: usize = 2000;
/// Ответ сервера о заявке — пара десятков байт.
const MAX_RESPONSE: u64 = 4096;
/// Сколько ждать ответа на приглашение, прежде чем откатиться и без него.
const INVITE_WAIT: u64 = 3 * 24 * 60 * 60;

/// Что решили по заявке этой копии.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Заявку не подавали (или сервер её не знает).
    #[default]
    None,
    Pending,
    Approved,
    Rejected,
    Revoked,
}

impl Status {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "none" => Self::None,
            "pending" => Self::Pending,
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            "revoked" => Self::Revoked,
            _ => return None,
        })
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    token: String,
    #[serde(default)]
    status: Status,
    /// Был в бете, пока она была открытой: ему — приглашение с ником в Telegram.
    #[serde(default)]
    former: bool,
    /// Когда приглашение показали впервые (секунды Unix, 0 — ещё не показывали).
    #[serde(default)]
    invited_at: u64,
    /// На приглашение ответили: отправили ник или «Не надо».
    #[serde(default)]
    invite_done: bool,
}

static STATE: Mutex<Option<(PathBuf, Saved)>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&Path, &mut Saved) -> T) -> Option<T> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.as_mut().map(|(root, saved)| f(root, saved))
}

/// Читает `beta.json`. Вызывается один раз при запуске.
pub fn load(root: &Path) {
    let mut saved: Saved = crate::storage::read_json(&root.join(FILE)).unwrap_or_default();
    if !valid_token(&saved.token) {
        saved = Saved::default();
    }
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((root.to_path_buf(), saved));
}

fn valid_token(t: &str) -> bool {
    t.len() == 32 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn status() -> Status {
    with(|_, s| s.status).unwrap_or_default()
}

/// Ключ к бета-сборкам — только у одобренной копии.
pub fn token() -> Option<String> {
    with(|_, s| (s.status == Status::Approved).then(|| s.token.clone())).flatten()
}

fn save(root: &Path, s: &Saved) {
    if let Err(err) = crate::storage::write_json(&root.join(FILE), s) {
        eprintln!("бета: не сохранено: {err:#}");
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Эта копия была в открытой бете и заявку ещё не подавала: пригласить.
pub fn mark_former() {
    with(|root, s| {
        if !s.former && s.status == Status::None && !s.invite_done {
            s.former = true;
            save(root, s);
        }
    });
}

/// Был в открытой бете (ему было приглашение).
pub fn is_former() -> bool {
    with(|_, s| s.former).unwrap_or(false)
}

/// Приглашение ждёт ответа: показать окошко.
pub fn invite_open() -> bool {
    with(|_, s| s.former && !s.invite_done && s.status == Status::None).unwrap_or(false)
}

/// Окошко показали: с этого момента идёт отсчёт до отката без ответа.
pub fn invite_shown() {
    with(|root, s| {
        if s.invited_at == 0 {
            s.invited_at = now();
            save(root, s);
        }
    });
}

/// Бета-сборке пора назад на выпуск: доступа к бете нет и ждать его не из чего.
pub fn rollback_wanted() -> bool {
    with(|_, s| wants_rollback(s, now())).unwrap_or(true)
}

fn wants_rollback(s: &Saved, now: u64) -> bool {
    match s.status {
        // Заявка ждёт решения — остаёмся: одобрение придёт сюда же.
        Status::Approved | Status::Pending => false,
        Status::Rejected | Status::Revoked => true,
        // Бывшему бета-тестеру сначала приглашение: «Не надо» или 3 дня с показа.
        Status::None => {
            !(s.former && !s.invite_done)
                || (s.invited_at > 0 && now.saturating_sub(s.invited_at) >= INVITE_WAIT)
        }
    }
}

/// Бету снова включили на выпуске после «Не надо»: приглашение — ещё раз.
pub fn reinvite() {
    with(|root, s| {
        if reopen_invite(s) {
            save(root, s);
        }
    });
}

fn reopen_invite(s: &mut Saved) -> bool {
    if !(s.former && s.invite_done && s.status == Status::None) {
        return false;
    }
    s.invite_done = false;
    s.invited_at = 0;
    true
}

/// «Не надо» в приглашении (или ник отправлен).
pub fn invite_answered() {
    with(|root, s| {
        if !s.invite_done {
            s.invite_done = true;
            save(root, s);
        }
    });
}

/// Ник в Telegram из того, что ввели: `@name`, `name` или ссылка `t.me/name`.
/// `None` — не похоже на ник (5–32 знака: латиница, цифры, `_`).
pub fn telegram(input: &str) -> Option<String> {
    let s = input.trim();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s
        .strip_prefix("t.me/")
        .or_else(|| s.strip_prefix("telegram.me/"))
        .unwrap_or(s);
    let name = s.strip_prefix('@').unwrap_or(s).trim_end_matches('/');
    let ok = (5..=32).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.as_bytes()[0].is_ascii_alphabetic();
    ok.then(|| format!("@{name}"))
}

/// Новое решение. `true` — оно другое, чем было.
pub fn set(status: Status) -> bool {
    with(|root, s| {
        if s.status == status || s.token.is_empty() {
            return false;
        }
        s.status = status;
        save(root, s);
        true
    })
    .unwrap_or(false)
}

/// Ключ этой копии; первый раз — новый (и сразу на диск: заявка уйдёт с ним).
fn own_token() -> Option<String> {
    with(|root, s| {
        if s.token.is_empty() {
            s.token = crate::instance::random_token();
            s.status = Status::None;
            if let Err(err) = crate::storage::write_json(&root.join(FILE), s) {
                eprintln!("бета: ключ заявки не сохранён: {err:#}");
            }
        }
        s.token.clone()
    })
    .filter(|t| valid_token(t))
}

/// Адрес на сервере. В debug — только подменённый локальный (`AXIOM_STATS_URL`):
/// отладочные запуски не ходят на боевой сервер.
pub(super) fn endpoint(path: &str) -> Option<String> {
    if cfg!(debug_assertions) && std::env::var_os("AXIOM_STATS_URL").is_none() {
        return None;
    }
    Some(format!("{}/{path}", crate::stats::base_url()))
}

/// «Отправить заявку»: в фоне, итог придёт событием `Beta`. `former` — ник из
/// приглашения бывшему бета-тестеру.
pub fn apply(contact: &str, about: &str, former: bool, events: &EventLoopProxy<UserEvent>) {
    let contact: String = contact.trim().chars().take(MAX_CONTACT).collect();
    let about: String = about.trim().chars().take(MAX_ABOUT).collect();
    let events = events.clone();
    thread::spawn(move || {
        let result = send_apply(&contact, &about, former).map_err(|e| format!("{e:#}"));
        if former && result.is_ok() {
            invite_answered();
        }
        let _ = events.send_event(UserEvent::Update(UpdateEvent::Beta(result, true)));
    });
}

fn send_apply(contact: &str, about: &str, former: bool) -> Result<Status> {
    if contact.is_empty() {
        bail!("напишите, как с вами связаться");
    }
    let url = endpoint("ba").ok_or_else(|| anyhow!("в отладочной сборке заявка не уходит"))?;
    let token = own_token().ok_or_else(|| anyhow!("не удалось сохранить ключ заявки"))?;
    let body = serde_json::json!({
        "t": token,
        "contact": contact,
        "about": about,
        "v": super::current_string(),
        "os": crate::stats::os_name(),
        "former": former,
    });
    let status = post_status(&url, &body)?;
    set(status);
    Ok(status)
}

/// Пока заявка ждёт решения, раз в минуту спрашиваем сервер. Один раз за запуск.
pub fn listen(events: EventLoopProxy<UserEvent>) {
    let spawned = thread::Builder::new().name("beta".into()).spawn(move || {
        thread::sleep(WARMUP);
        loop {
            if status() == Status::Pending
                && let Some(Ok(status)) = ask()
            {
                let _ = events.send_event(UserEvent::Update(UpdateEvent::Beta(Ok(status), false)));
            }
            thread::sleep(ASK_EVERY);
        }
    });
    if let Err(err) = spawned {
        eprintln!("бета: заявка не проверяется: {err}");
    }
}

/// Что решили по заявке. `None` — спрашивать не о чем.
fn ask() -> Option<Result<Status>> {
    let url = endpoint("bs")?;
    let token = with(|_, s| s.token.clone()).filter(|t| valid_token(t))?;
    Some(post_status(&url, &serde_json::json!({ "t": token })))
}

/// `POST` JSON; ответ сервера — `{"status": "..."}`.
fn post_status(url: &str, body: &serde_json::Value) -> Result<Status> {
    let body = serde_json::to_vec(body)?;
    let mut child = crate::stats::curl()
        .args(["-X", "POST", "-H", "Content-Type: application/json"])
        .args(["--data-binary", "@-", "--write-out", "\n%{http_code}"])
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("не удалось запустить curl")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&body)?;
    }
    let mut out = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        stdout.take(MAX_RESPONSE).read_to_end(&mut out)?;
    }
    let _ = child.wait();
    let (body, code) = split_code(&out);
    match code {
        200 => status_of(body).ok_or_else(|| anyhow!("сервер ответил непонятно")),
        429 => bail!("слишком много заявок с вашего адреса, попробуйте через час"),
        503 => bail!("сервер сейчас не принимает заявки, попробуйте позже"),
        0 => bail!("нет связи с сервером"),
        _ => bail!("сервер не принял заявку (код {code})"),
    }
}

/// Тело и код ответа из вывода curl с `--write-out "\n%{http_code}"`.
fn split_code(out: &[u8]) -> (&[u8], u16) {
    match out.iter().rposition(|&b| b == b'\n') {
        Some(i) => (
            &out[..i],
            String::from_utf8_lossy(&out[i + 1..])
                .trim()
                .parse()
                .unwrap_or(0),
        ),
        None => (
            &[],
            String::from_utf8_lossy(out).trim().parse().unwrap_or(0),
        ),
    }
}

fn status_of(body: &[u8]) -> Option<Status> {
    #[derive(Deserialize)]
    struct Reply {
        status: String,
    }
    let reply: Reply = serde_json::from_slice(body).ok()?;
    Status::parse(&reply.status)
}

/// Ответ сервера на файл беты.
pub(super) enum Got {
    Ok(Vec<u8>),
    /// Сервер не пустил: заявка ждёт, отклонена, отозвана или ключа он не знает.
    Denied(Status),
}

#[cfg(windows)]
pub(super) fn get(name: &str, token: &str, out: Option<&Path>, max_time: u32) -> Result<Got> {
    let url = endpoint(&format!("b/{name}")).ok_or_else(|| anyhow!("бета в отладочной сборке"))?;
    let mut response = match super::winhttp::Response::get(&url, false, Some(token), max_time) {
        Ok(response) => response,
        // WinHTTP не достучался — тот же запрос через curl.exe, если он есть.
        Err(err) if super::has_curl() => {
            return get_curl(&url, token, out, max_time)
                .map_err(|e| e.context(format!("WinHTTP: {err:#}")));
        }
        Err(err) => return Err(err),
    };
    match response.status {
        200 => match out {
            Some(path) => {
                std::io::copy(&mut response, &mut std::fs::File::create(path)?)?;
                Ok(Got::Ok(Vec::new()))
            }
            None => Ok(Got::Ok(response.body(1024 * 1024)?)),
        },
        401 | 403 => Ok(Got::Denied(
            status_of(&response.body(MAX_RESPONSE)?).unwrap_or(Status::None),
        )),
        404 => bail!("бета-версия ещё не опубликована"),
        code => bail!("сервер бета-версий вернул HTTP {code}"),
    }
}

#[cfg(not(windows))]
pub(super) fn get(name: &str, token: &str, out: Option<&Path>, max_time: u32) -> Result<Got> {
    let url = endpoint(&format!("b/{name}")).ok_or_else(|| anyhow!("бета в отладочной сборке"))?;
    get_curl(&url, token, out, max_time)
}

/// `GET /b/<имя>` с ключом в заголовке (через stdin curl, а не в командной строке:
/// её видят другие программы). С `out` — файл пишется туда, а не в память.
fn get_curl(url: &str, token: &str, out: Option<&Path>, max_time: u32) -> Result<Got> {
    let mut cmd = crate::stats::curl();
    cmd.args(["--max-time", &max_time.to_string(), "--config", "-"])
        .args(["--write-out", "\n%{http_code}"]);
    match out {
        Some(path) => cmd.arg("--output").arg(path),
        None => cmd.args(["--max-filesize", "1048576"]),
    };
    let mut child = cmd
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("не удалось запустить curl")?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(stdin, "header = \"Authorization: Bearer {token}\"")?;
    }
    let output = child.wait_with_output()?;
    let (body, code) = split_code(&output.stdout);
    match code {
        200 => Ok(Got::Ok(body.to_vec())),
        401 | 403 => Ok(Got::Denied(status_of(body).unwrap_or(Status::None))),
        0 => bail!("нет связи с сервером бета-версий"),
        404 => bail!("бета-версия ещё не опубликована"),
        _ => bail!("сервер бета-версий ответил {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_replies_are_read() {
        assert_eq!(
            split_code(b"{\"status\":\"approved\"}\n200"),
            (&b"{\"status\":\"approved\"}"[..], 200)
        );
        assert_eq!(split_code(b"\n403").1, 403);
        assert_eq!(split_code(b"").1, 0);
        assert_eq!(
            status_of(b"{\"status\":\"revoked\"}"),
            Some(Status::Revoked)
        );
        assert_eq!(status_of(b"{\"status\":\"admin\"}"), None);
        assert_eq!(status_of(b"nope"), None);
        assert!(valid_token(&"a".repeat(32)));
        assert!(!valid_token("../../etc"));
    }

    #[test]
    fn rollback_only_without_hope_of_access() {
        use Status::*;
        let now = 10 * INVITE_WAIT;
        let back = |status, former, invited_at, invite_done| {
            let s = Saved {
                token: "a".repeat(32),
                status,
                former,
                invited_at,
                invite_done,
            };
            wants_rollback(&s, now)
        };
        // Заявка ждёт решения — ни сразу, ни спустя дни: одобрение придёт сюда же.
        assert!(!back(Pending, true, 1, true));
        assert!(!back(Pending, false, 0, false));
        assert!(!back(Approved, false, 0, false));
        assert!(back(Rejected, true, 1, true));
        assert!(back(Revoked, false, 0, false));
        // Приглашение не показано или показано недавно — ждём ответа.
        assert!(!back(None, true, 0, false));
        assert!(!back(None, true, now - 60, false));
        // «Не надо», 3 дня без ответа или приглашения не было — откат.
        assert!(back(None, true, now - 60, true));
        assert!(back(None, true, now - INVITE_WAIT, false));
        assert!(back(None, false, 0, false));
    }

    #[test]
    fn reinvite_after_no_thanks() {
        let mut s = Saved {
            token: "a".repeat(32),
            status: Status::None,
            former: true,
            invited_at: 5,
            invite_done: true,
        };
        // «Не надо» — откат; бету включили снова — приглашение и ожидание ответа.
        assert!(wants_rollback(&s, 10));
        assert!(reopen_invite(&mut s));
        assert!(!s.invite_done && s.invited_at == 0);
        assert!(!wants_rollback(&s, 10 * INVITE_WAIT));
        // Заявка уже есть — её не трогаем.
        for status in [Status::Pending, Status::Approved, Status::Rejected] {
            let mut s = Saved {
                status,
                invite_done: true,
                ..s.clone()
            };
            assert!(!reopen_invite(&mut s));
        }
    }

    #[test]
    fn telegram_names() {
        for ok in [
            "@durov_1",
            "durov_1",
            " https://t.me/durov_1/ ",
            "t.me/durov_1",
        ] {
            assert_eq!(telegram(ok).as_deref(), Some("@durov_1"), "{ok}");
        }
        for bad in [
            "",
            "@abc",
            "@1abcdef",
            "@имя_пользователя",
            "@a b c d e",
            &"a".repeat(33),
        ] {
            assert_eq!(telegram(bad), None, "{bad}");
        }
    }
}
