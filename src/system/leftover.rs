//! Движок WebView2 прошлого запуска, который не закрылся (#67).
//!
//! Папку данных профиля WebView2 держит один браузерный процесс `msedgewebview2.exe`.
//! Если Axiom закрылся (обновление, перезапуск, вылет движка), а его движок ещё жив,
//! новый Axiom к нему не подключится, когда аргументы движка у них разные (прокси
//! WARP, тёмные сайты, новая версия — в 0.8.1, например, поменялся список выключенных
//! возможностей). WebView2 тогда отвечает 0x8007139F — ERROR_INVALID_STATE, «Группа
//! или ресурс не находятся в нужном состоянии» (бывает и с текстом «Класс не
//! зарегистрирован»), — и окно не открывается. В отчётах такой движок жил от секунд
//! до нескольких минут: люди запускали Axiom раз за разом и видели ту же ошибку.
//!
//! Такой движок ничей: профиль Axiom занимает один процесс (`instance`), и этот
//! процесс — мы. Поэтому процессы `msedgewebview2.exe`, которые работают с папкой
//! данных внутри нашего профиля и не запущены нами, закрываем.

use std::path::Path;

/// Ошибка WebView2 «занято движком с другими параметрами» (0x8007139F).
pub fn busy(err: &anyhow::Error) -> bool {
    format!("{err:#}")
        .to_ascii_uppercase()
        .contains("0X8007139F")
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Папка данных из командной строки процесса движка: значение `--user-data-dir`
/// (в кавычках или без), строчными буквами и с обратными косыми чертами.
fn user_data_dir(command_line: &str) -> Option<String> {
    const KEY: &str = "--user-data-dir=";
    let lower = command_line.to_lowercase();
    let at = lower.find(KEY)? + KEY.len();
    let rest = &lower[at..];
    let value = match rest.strip_prefix('"') {
        Some(quoted) => &quoted[..quoted.find('"')?],
        None => rest.split_whitespace().next()?,
    };
    Some(normalize(value))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn normalize(path: &str) -> String {
    path.to_lowercase()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_owned()
}

/// Движок работает с папкой внутри профиля `root` (`webview`, `webview-ai`, `ai-*`).
#[cfg_attr(not(windows), allow(dead_code))]
fn inside(command_line: &str, root: &Path) -> bool {
    let root = normalize(&root.to_string_lossy());
    user_data_dir(command_line).is_some_and(|dir| dir.starts_with(&format!("{root}\\")))
}

/// Закрыть оставшиеся движки профиля `root`. Сколько процессов закрыто.
#[cfg(windows)]
pub fn kill(root: &Path) -> usize {
    use crate::taskman::os;

    let all = os::list();
    let me = std::process::id();
    let ours: Vec<u32> = os::descendants(&all, me)
        .into_iter()
        .map(|i| all[i].pid)
        .collect();
    let mut targets: Vec<usize> = Vec::new();
    for (i, p) in all.iter().enumerate() {
        if !p.name.eq_ignore_ascii_case("msedgewebview2.exe") || ours.contains(&p.pid) {
            continue;
        }
        if command_line(p.pid).is_some_and(|cmd| inside(&cmd, root)) {
            // Вместе с потомками: страницы и видеокарта уйдут и сами, но не сразу.
            for j in os::descendants(&all, p.pid) {
                if !targets.contains(&j) && !ours.contains(&all[j].pid) {
                    targets.push(j);
                }
            }
            if !targets.contains(&i) {
                targets.push(i);
            }
        }
    }
    let killed = targets.iter().filter(|&&i| terminate(all[i].pid)).count();
    if killed > 0 {
        eprintln!("движок WebView2 прошлого запуска не закрылся сам — закрыли процессов: {killed}");
    }
    killed
}

#[cfg(not(windows))]
pub fn kill(_root: &Path) -> usize {
    0
}

/// Командная строка чужого процесса (того же пользователя). Нет прав — `None`.
#[cfg(windows)]
fn command_line(pid: u32) -> Option<String> {
    use std::ffi::c_void;
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process: HANDLE,
            class: u32,
            info: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

    // SAFETY: только открываем описатель процесса для чтения сведений.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // u64: в начале ответа — структура с указателем, ей нужно выравнивание.
    let mut buf: Vec<u64> = vec![0; 8 * 1024];
    let mut text = None;
    for _ in 0..2 {
        let bytes = buf.len() * 8;
        let mut needed = 0u32;
        // SAFETY: буфер наш, длина в байтах верная; система пишет только в него.
        let status = unsafe {
            NtQueryInformationProcess(
                process,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr().cast(),
                bytes as u32,
                &mut needed,
            )
        };
        if status >= 0 {
            // SAFETY: в начале буфера — UNICODE_STRING, строка лежит в том же буфере.
            let head = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<UnicodeString>()) };
            let start = head.buffer as usize;
            let len = usize::from(head.length);
            let base = buf.as_ptr() as usize;
            if start >= base && start + len <= base + bytes && start.is_multiple_of(2) {
                // SAFETY: строка внутри нашего буфера (проверено) и выровнена.
                let units = unsafe { std::slice::from_raw_parts(head.buffer, len / 2) };
                text = Some(String::from_utf16_lossy(units));
            }
            break;
        }
        if (needed as usize) <= bytes || needed as usize > 1024 * 1024 {
            break;
        }
        buf.resize((needed as usize).div_ceil(8) + 1, 0);
    }
    // SAFETY: описатель открыт выше и больше не нужен.
    unsafe {
        let _ = CloseHandle(process);
    }
    text
}

#[cfg(windows)]
fn terminate(pid: u32) -> bool {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
    };
    // SAFETY: открываем процесс только для завершения и сразу закрываем описатель.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
            return false;
        };
        let done = TerminateProcess(process, 1).is_ok();
        let _ = CloseHandle(process);
        done
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const ROOT: &str = r"C:\Users\Ann\AppData\Local\Axiom\data";

    #[test]
    fn finds_the_folder_with_and_without_quotes() {
        let quoted = r#""C:\Program Files (x86)\Microsoft\EdgeWebView\Application\158.0\msedgewebview2.exe" --embedded-browser-webview=1 --webview-exe-name=axiom.exe --user-data-dir="C:\Users\Ann\AppData\Local\Axiom\data\webview\EBWebView" --noerrdialogs"#;
        assert_eq!(
            user_data_dir(quoted).as_deref(),
            Some(r"c:\users\ann\appdata\local\axiom\data\webview\ebwebview")
        );
        let bare = r"msedgewebview2.exe --type=renderer --user-data-dir=C:/Users/Ann/AppData/Local/Axiom/data/ai-1/EBWebView/ --lang=ru";
        assert_eq!(
            user_data_dir(bare).as_deref(),
            Some(r"c:\users\ann\appdata\local\axiom\data\ai-1\ebwebview")
        );
        assert_eq!(user_data_dir("msedgewebview2.exe --type=gpu-process"), None);
    }

    #[test]
    fn only_engines_of_our_profile() {
        let root = Path::new(ROOT);
        let ours =
            r#"x.exe --user-data-dir="C:\USERS\ANN\APPDATA\LOCAL\AXIOM\DATA\webview\EBWebView""#;
        assert!(inside(ours, root));
        // Другая программа на WebView2 и соседний профиль с похожим именем — не наши.
        let other = r#"x.exe --user-data-dir="C:\Users\Ann\AppData\Local\Teams\EBWebView""#;
        assert!(!inside(other, root));
        let twin =
            r#"x.exe --user-data-dir="C:\Users\Ann\AppData\Local\Axiom\data2\webview\EBWebView""#;
        assert!(!inside(twin, root));
        assert!(!inside("x.exe --no-sandbox", root));
        assert!(inside(ours, Path::new(&format!("{ROOT}\\"))));
    }

    #[test]
    fn busy_is_invalid_state() {
        let err = anyhow::anyhow!(
            "WebView2 error: WindowsError(Error {{ code: HRESULT(0x8007139F), message: \"Группа или ресурс не находятся в нужном состоянии\" }})"
        )
        .context("не удалось создать интерфейс");
        assert!(busy(&err));
        assert!(!busy(&anyhow::anyhow!("HRESULT(0x800705B4)")));
    }
}
