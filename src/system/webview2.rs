//! Windows: нет WebView2 — предложить его установить, а не закрыться молча.
//!
//! Страницы Axiom показывает через Microsoft Edge WebView2. В Windows 11 он есть
//! всегда, в Windows 10 обычно ставится вместе с Edge, но бывает, что его нет: Edge
//! удалили программой-«чистильщиком» или это урезанная сборка Windows. Тогда окно
//! не создавалось («The system cannot find the file specified»), Axiom закрывался,
//! ничего не показав, и человек запускал его снова и снова.
//!
//! Теперь ещё до окна: WebView2 не найден — спрашиваем, установить ли его. Да —
//! скачиваем загрузчик Microsoft (около 2 МБ, остальное он докачивает сам), запускаем
//! его с окном установки и, когда он закончит, открываемся как обычно. Загрузчик не
//! справился (отчёт №67: код 0x80040751 на Windows 10 21H2) — в журнал идут ошибки из
//! журнала Microsoft Edge Update, и мы предлагаем полный установщик (около 290 МБ,
//! ставит WebView2 целиком, без докачки). Нет или не вышло — объясняем, где взять
//! WebView2, и закрываемся с отчётом.

use std::{
    fmt,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};

/// Загрузчик WebView2 Runtime (Evergreen Bootstrapper) — ссылка со страницы Microsoft
/// о распространении WebView2; ведёт на файл `MicrosoftEdgeWebview2Setup.exe`.
const BOOTSTRAPPER: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
/// Полный установщик (Evergreen Standalone Installer, x64 — Axiom собран под x64);
/// ведёт на `MicrosoftEdgeWebView2RuntimeInstallerX64.exe`.
const STANDALONE: &str = "https://go.microsoft.com/fwlink/?linkid=2124701";
const STANDALONE_FILE: &str = "MicrosoftEdgeWebView2RuntimeInstallerX64.exe";
/// Страница WebView2 у Microsoft: там тот же загрузчик и полный установщик.
const PAGE: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";
/// Где взять полный установщик на странице [`PAGE`].
const PAGE_HINT: &str = "раздел «Evergreen Standalone Installer», x64";

/// Ошибка, о которой человеку уже сказали своим окном: второго окна не нужно.
#[derive(Debug)]
pub struct Shown(&'static str);

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Человек уже видел окно об этой ошибке (см. [`Shown`]).
pub fn shown(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Shown>().is_some()
}

// Строки разбиты вручную: сам MessageBox переносит русский текст посреди слова.
const ASK: &str = "Axiom показывает страницы с помощью компонента\n\
Microsoft Edge WebView2, а в этой Windows его нет.\n\
Так бывает, если Microsoft Edge удалили.\n\n\
Установить WebView2 сейчас? Axiom скачает установщик\n\
с сайта Microsoft (около 2 МБ), дальше он сам докачает\n\
остальное. Когда установка закончится, Axiom откроется.";

/// WebView2 есть или его удалось поставить — можно строить окно.
pub fn ensure() -> Result<()> {
    if installed() {
        return Ok(());
    }
    eprintln!("WebView2 не найден — предлагаем установить");
    if !ask(ASK) {
        tell(&format!(
            "Без WebView2 Axiom не сможет открыться.\n\n\
             Установить его можно и позже со страницы Microsoft:\n\
             {PAGE}\n\
             (Ctrl+C скопирует этот текст.)"
        ));
        return Err(anyhow::Error::msg(Shown(
            "WebView2 не найден, от установки отказались",
        )));
    }
    let marks = edge_update_marks();
    let err = match install(BOOTSTRAPPER, "MicrosoftEdgeWebview2Setup.exe") {
        Ok(()) => return installed_now(),
        Err(err) => err,
    };
    eprintln!("WebView2 не установился: {err:#}");
    edge_update_log(&marks);
    let offline = format!(
        "Не получилось установить WebView2:\n{err:#}.\n\n\
         Попробовать полный установщик? Axiom скачает его\n\
         с сайта Microsoft (около 290 МБ) и запустит: он\n\
         ставит WebView2 целиком, ничего не докачивая."
    );
    let err = if ask(&offline) {
        eprintln!("пробуем полный установщик WebView2");
        let notice = "Скачиваю полный установщик WebView2 (около 290 МБ).\n\
                      Это может занять несколько минут.\n\n\
                      Окно можно закрыть: установка начнётся сама,\n\
                      когда файл скачается.";
        let marks = edge_update_marks();
        match install_with_notice(notice) {
            Ok(()) => return installed_now(),
            Err(second) => {
                eprintln!("полный установщик WebView2 тоже не помог: {second:#}");
                edge_update_log(&marks);
                anyhow!("загрузчик: {err:#}; полный установщик: {second:#}")
            }
        }
    } else {
        err
    };
    tell(&format!(
        "Не получилось установить WebView2:\n{err:#}.\n\n\
         Скачайте полный установщик со страницы Microsoft —\n\
         {PAGE_HINT}:\n\
         {PAGE}\n\
         (Ctrl+C скопирует этот текст.)\n\n\
         После установки запустите Axiom снова."
    ));
    Err(err.context(Shown("WebView2 не найден, установить не вышло")))
}

/// Axiom не смог открыть окно: сказать об этом человеку. Раньше процесс просто
/// исчезал — после двух минут ожидания WebView2 (отчёт №61, 0x800705B4) человек
/// не видел ничего и не знал, что делать.
pub fn tell_start_failed(err: &anyhow::Error) {
    let full = format!("{err:#}");
    let mut detail: String = full.chars().take(600).collect();
    if detail.len() < full.len() {
        detail.push('…');
    }
    let text = if detail.contains("WebView2") {
        format!(
            "Axiom не смог открыться: не запустился компонент\n\
             Microsoft Edge WebView2, которым он показывает страницы.\n\n\
             {detail}\n\n\
             Обычно помогает перезагрузить компьютер. Если нет —\n\
             переустановите WebView2: полный установщик на странице\n\
             Microsoft, {PAGE_HINT}:\n\
             {PAGE}\n\
             (Ctrl+C скопирует этот текст.)"
        )
    } else {
        format!(
            "Axiom не смог открыться:\n\n{detail}\n\n\
             Попробуйте запустить его ещё раз.\n\
             (Ctrl+C скопирует этот текст.)"
        )
    };
    tell(&text);
}

fn installed_now() -> Result<()> {
    let version = wry::webview_version().unwrap_or_default();
    eprintln!("WebView2 установлен: {version}");
    Ok(())
}

/// Полный установщик, пока он качается, — с окошком о том, что идёт: иначе человек
/// минутами не видел бы ничего.
fn install_with_notice(notice: &str) -> Result<()> {
    let (shown, rx) = mpsc::channel();
    let text = notice.to_owned();
    let window = thread::spawn(move || {
        // SAFETY: без аргументов, только номер этого потока.
        let _ = shown.send(unsafe { GetCurrentThreadId() });
        message(&text, MB_OK | MB_ICONINFORMATION);
    });
    // Файл скачан: окошко убираем до окна установщика.
    let hide = || {
        let Ok(thread_id) = rx.recv() else { return };
        let until = Instant::now() + Duration::from_secs(2);
        while !window.is_finished() && Instant::now() < until {
            // SAFETY: обратный вызов только посылает WM_CLOSE окнам того потока.
            unsafe { EnumThreadWindows(thread_id, close_window, 0) };
            thread::sleep(Duration::from_millis(50));
        }
    };
    install_downloaded(STANDALONE, STANDALONE_FILE, hide)
}

extern "system" fn close_window(hwnd: isize, _: isize) -> i32 {
    const WM_CLOSE: u32 = 0x0010;
    // SAFETY: окно потока, найденное EnumThreadWindows; сообщение без указателей.
    unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
    1
}

/// Журналы Microsoft Edge Update (им устроены оба установщика WebView2) — установка
/// на весь компьютер и (без прав администратора) только для себя — и сколько в них
/// было до запуска установщика.
fn edge_update_marks() -> Vec<(PathBuf, u64)> {
    const LOG: &str = r"Microsoft\EdgeUpdate\Log\MicrosoftEdgeUpdate.log";
    ["ProgramData", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| {
            let path = Path::new(&dir).join(LOG);
            let len = fs::metadata(&path).map_or(0, |m| m.len());
            (path, len)
        })
        .collect()
}

/// Что Edge Update записал, пока работал установщик: код установщика у Microsoft не
/// описан, а в журнале видно, на чём он встал. Только новые строки — в старых раз в
/// час повторяются ошибки, к установке отношения не имеющие.
fn edge_update_log(marks: &[(PathBuf, u64)]) {
    let mut wrote = false;
    for (path, before) in marks {
        let Some(text) = log_since(path, *before, 256 * 1024) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        wrote = true;
        let errors = error_lines(&text, 20);
        if errors.is_empty() {
            eprintln!("журнал Microsoft Edge Update, ошибок нет, последние строки:");
            for line in last_lines(&text, 10) {
                eprintln!("  {line}");
            }
            continue;
        }
        eprintln!("журнал Microsoft Edge Update, ошибки этой установки:");
        for line in errors {
            eprintln!("  {line}");
        }
    }
    if !wrote {
        eprintln!("Microsoft Edge Update ничего не записал в свой журнал");
    }
}

/// Журнал Edge Update с места `from` (не больше `max` байт с конца). Он в UTF-16
/// (с меткой FF FE в начале); старый или другой — в UTF-8. Стал короче, чем был, —
/// его начали заново, читаем с начала.
fn log_since(path: &Path, from: u64, max: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut head = [0u8; 2];
    file.read_exact(&mut head).ok()?;
    let utf16 = head == [0xFF, 0xFE];
    let from = if len < from { 0 } else { from };
    let start = from.max(len.saturating_sub(max));
    let start = if utf16 {
        // После метки и с чётного места: иначе символы UTF-16 разъедутся пополам.
        start.max(2) & !1
    } else {
        start
    };
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    if !utf16 {
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair));
    Some(
        char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
    )
}

fn last_lines(text: &str, max: usize) -> Vec<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(max)..]
        .iter()
        .map(|line| line.chars().take(300).collect())
        .collect()
}

/// Последние `max` строк с ошибками: код HRESULT ошибки (`0x8…`) или слова error/fail.
fn error_lines(text: &str, max: usize) -> Vec<String> {
    let errors: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            let lower = line.to_lowercase();
            lower.contains("[0x8") || lower.contains("error") || lower.contains("fail")
        })
        .collect();
    errors[errors.len().saturating_sub(max)..]
        .iter()
        .map(|line| line.chars().take(300).collect())
        .collect()
}

fn installed() -> bool {
    // Только для проверки этого окна (debug-сборка): будто WebView2 нет.
    if cfg!(debug_assertions) && std::env::var_os("AXIOM_NO_WEBVIEW2").is_some() {
        return false;
    }
    wry::webview_version().is_ok()
}

/// Только для проверки окон установки (debug-сборка): установщики берутся с
/// подставного сервера `AXIOM_WEBVIEW2_URL=http://127.0.0.1:<порт>` (`/bootstrapper`,
/// `/standalone`), а не с сайта Microsoft.
fn test_server() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let base = std::env::var("AXIOM_WEBVIEW2_URL").ok()?;
    base.starts_with("http://127.0.0.1:")
        .then(|| base.trim_end_matches('/').to_string())
}

fn install(url: &str, name: &str) -> Result<()> {
    install_downloaded(url, name, || {})
}

/// Скачать установщик `url` под именем `name`, после скачивания позвать `downloaded`
/// (как бы оно ни прошло), запустить установщик и дождаться WebView2.
fn install_downloaded(url: &str, name: &str, downloaded: impl FnOnce()) -> Result<()> {
    let dir = std::env::temp_dir().join(format!("axiom-webview2-{}", std::process::id()));
    fs::create_dir_all(&dir).context("не удалось создать временную папку")?;
    let setup = dir.join(name);
    let fetched = download(url, &setup);
    downloaded();
    let result = fetched.and_then(|()| run(&setup));
    let _ = fs::remove_dir_all(&dir);
    // Загрузчик закончил: WebView2 обычно виден сразу, но дадим ему пару секунд. Код
    // ошибки не мешает, если WebView2 всё же встал (или его уже поставили рядом).
    let wait = if result.is_ok() { 10 } else { 2 };
    let until = Instant::now() + Duration::from_secs(wait);
    while !installed() {
        if Instant::now() >= until {
            result?;
            bail!("установщик закончил, но WebView2 так и не появился");
        }
        thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

fn download(url: &str, to: &Path) -> Result<()> {
    // Загрузчику (2 МБ) хватит 5 минут, полному установщику (290 МБ) — получаса.
    let max_time = if url == STANDALONE { "1800" } else { "300" };
    let (url, proto) = match test_server() {
        Some(base) if url == STANDALONE => (format!("{base}/standalone"), "=http"),
        Some(base) => (format!("{base}/bootstrapper"), "=http"),
        // Только HTTPS, и после перенаправления на хранилище файлов Microsoft.
        None => (url.to_string(), "=https"),
    };
    let out = crate::update::curl()
        .args(["--proto", proto, "--proto-redir", proto])
        .args(["--fail", "--location", "--retry", "2"])
        .args(["--max-time", max_time])
        .arg("--output")
        .arg(to)
        .arg(url)
        .output()
        .context("не удалось запустить curl")?;
    if out.status.success() {
        return Ok(());
    }
    Err(match out.status.code() {
        Some(5 | 6 | 7 | 28 | 35) => anyhow!("нет связи с сайтом Microsoft"),
        _ => {
            let text = String::from_utf8_lossy(&out.stderr);
            anyhow!(
                "не удалось скачать установщик ({})",
                text.trim().trim_start_matches("curl: ")
            )
        }
    })
}

/// Запустить загрузчик с его окном установки и дождаться, пока он закончит.
fn run(setup: &Path) -> Result<()> {
    match Command::new(setup).arg("/install").status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => {
            let code = status.code().unwrap_or(-1);
            bail!(
                "установщик Microsoft завершился с кодом {:#010x}",
                code as u32
            )
        }
        // ERROR_ELEVATION_REQUIRED: установщик просит права администратора. Запуск
        // через оболочку покажет запрос UAC, но дождаться процесса так нельзя —
        // ждём самого WebView2 (установщик показывает своё окно с ходом установки).
        Err(err) if err.raw_os_error() == Some(740) => {
            elevated(setup)?;
            let until = Instant::now() + Duration::from_secs(15 * 60);
            while !installed() {
                if Instant::now() >= until {
                    bail!("установка WebView2 не закончилась за 15 минут");
                }
                thread::sleep(Duration::from_secs(1));
            }
            Ok(())
        }
        Err(err) => Err(anyhow!(err).context("не удалось запустить установщик")),
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn EnumThreadWindows(
        thread_id: u32,
        callback: extern "system" fn(isize, isize) -> i32,
        param: isize,
    ) -> i32;
    fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: isize,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}

const MB_OK: u32 = 0x0;
const MB_YESNO: u32 = 0x4;
const MB_ICONWARNING: u32 = 0x30;
const MB_ICONINFORMATION: u32 = 0x40;
/// Окна Axiom ещё нет: без этих флагов вопрос мог бы встать позади других окон.
const MB_SETFOREGROUND: u32 = 0x1_0000;
const MB_TOPMOST: u32 = 0x4_0000;
const IDYES: i32 = 6;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn message(text: &str, kind: u32) -> i32 {
    let (text, caption) = (wide(text), wide("Axiom"));
    // SAFETY: строки с нулём на конце живут до конца вызова; окна-владельца нет.
    unsafe {
        MessageBoxW(
            0,
            text.as_ptr(),
            caption.as_ptr(),
            kind | MB_SETFOREGROUND | MB_TOPMOST,
        )
    }
}

/// «Да» / «Нет»; `true` — «Да».
fn ask(text: &str) -> bool {
    message(text, MB_YESNO | MB_ICONINFORMATION) == IDYES
}

fn tell(text: &str) {
    message(text, MB_OK | MB_ICONWARNING);
}

/// Запуск с запросом прав администратора (`runas`), без ожидания процесса.
fn elevated(setup: &Path) -> Result<()> {
    const SW_SHOWNORMAL: i32 = 1;
    let (verb, file, args) = (
        wide("runas"),
        wide(&setup.display().to_string()),
        wide("/install"),
    );
    // SAFETY: строки с нулём на конце живут до конца вызова.
    let code = unsafe {
        ShellExecuteW(
            0,
            verb.as_ptr(),
            file.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Меньше 33 — код ошибки (так устроен ShellExecute); 5 — отказ в запросе UAC.
    match code {
        5 => bail!("установка отменена в запросе прав администратора"),
        c if c <= 32 => bail!("не удалось запустить установщик (код {c})"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_update_log_tail_reads_utf16_and_keeps_errors() -> std::io::Result<()> {
        let lines = [
            "[11/28/26 10:10:01.100][MicrosoftEdgeUpdate:msedgeupdate][1:2][Start][0x0]",
            "[11/28/26 10:10:02.200][MicrosoftEdgeUpdate:msedgeupdate][1:2][Метаустановщик][0x80040751]",
            "[11/28/26 10:10:02.300][MicrosoftEdgeUpdate:msedgeupdate][1:2][Install failed]",
            "[11/28/26 10:10:02.400][MicrosoftEdgeUpdate:msedgeupdate][1:2][Done][0x00000000]",
        ];
        let text = lines.join("\r\n");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let path = std::env::temp_dir().join(format!("axiom-edge-log-{}.log", std::process::id()));
        fs::write(&path, &bytes)?;
        // Весь файл и нечётный конец: середина символа UTF-16 не должна сбить чтение.
        let whole = log_since(&path, 0, 1 << 20);
        let cut = log_since(&path, 0, 301);
        // До установщика в журнале была первая строка: читаем только новые.
        let before = 2 + 2 * (lines[0].encode_utf16().count() + 2) as u64;
        let new = log_since(&path, before, 1 << 20);
        // Журнал начали заново — он короче, чем был: читаем с начала.
        let restarted = log_since(&path, 1 << 30, 1 << 20);
        let _ = fs::remove_file(&path);
        let whole = whole.unwrap_or_default();
        assert_eq!(whole, text);
        assert!(cut.is_some_and(|t| text.ends_with(t.trim_start_matches('\u{FFFD}'))));
        assert_eq!(new.as_deref(), Some(lines[1..].join("\r\n").as_str()));
        assert_eq!(restarted.as_deref(), Some(text.as_str()));
        assert_eq!(error_lines(&whole, 20), vec![lines[1], lines[2]]);
        assert_eq!(error_lines(&whole, 1), vec![lines[2]]);
        assert_eq!(last_lines(&whole, 2), vec![lines[2], lines[3]]);
        Ok(())
    }

    #[test]
    fn shown_errors_are_recognized_through_context() {
        let told =
            anyhow!("код 0x80040751").context(Shown("WebView2 не найден, установить не вышло"));
        assert!(shown(&told));
        assert_eq!(
            format!("{told:#}"),
            "WebView2 не найден, установить не вышло: код 0x80040751"
        );
        assert!(shown(&anyhow::Error::msg(Shown("отказались"))));
        assert!(!shown(&anyhow!("WebView2 error: 0x800705B4")));
        // Ошибка запуска, которую потом обернули ещё раз, — тоже уже сказана.
        assert!(shown(&told.context("ещё слой")));
    }
}
