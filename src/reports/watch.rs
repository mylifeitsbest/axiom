//! Падения процессов движка: WebView2 `ProcessFailed`, WebKitGTK `web-process-terminated`.
//!
//! Адрес страницы в отчёт не попадает — только чей это webview и что случилось.

use wry::WebView;

/// Чей webview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Ui,
    Tab,
    Ai,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Ui => "интерфейс",
            Self::Tab => "вкладка",
            Self::Ai => "панель ИИ",
        }
    }
}

/// Подписывает webview на сообщения о падении его процессов.
#[cfg(windows)]
pub fn watch(webview: &WebView, source: Source) {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_REASON,
            ICoreWebView2ProcessFailedEventArgs2,
        },
        ProcessFailedEventHandler,
    };
    use windows::core::PWSTR;
    use windows_core::Interface;
    use wry::WebViewExtWindows;

    let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
        // SAFETY: args — живой COM-объект события, указатель на локальную переменную.
        unsafe { args.ProcessFailedKind(&mut kind)? };
        let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
        let mut code = 0i32;
        let mut about = String::new();
        if let Ok(args) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
            let mut text = PWSTR::null();
            // SAFETY: то же; строку освобождает take_pwstr.
            unsafe {
                let _ = args.Reason(&mut reason);
                let _ = args.ExitCode(&mut code);
                if args.ProcessDescription(&mut text).is_ok() && !text.is_null() {
                    about = webview2_com::take_pwstr(text);
                }
            }
        }
        let context_lost = gpu_context_lost(kind.0, code);
        let killed = killed_from_outside(kind.0, reason.0);
        let hung = page_hung(kind.0);
        let browser_exited = kind.0 == BROWSER_PROCESS_EXITED;
        let (kind, important) = kind_name(kind.0);
        let reason = reason_name(reason.0);
        let mut what = format!(
            "WebView2: {kind}, причина: {reason}, код выхода {:#x}",
            code as u32
        );
        if !about.is_empty() {
            what.push_str(&format!(" ({about})"));
        }
        if context_lost {
            what.push_str(" — видеодрайвер сбросил видеокарту, процесс GPU перезапустится сам");
        }
        // Служебные процессы (звук, сеть) перезапускаются сами; о них — только если упали.
        // Сброс видеокарты — тоже не сбой Axiom (отчёт №65): только строка в журнале.
        // И процесс страницы, снятый снаружи (диспетчер задач Windows, №70, №78),
        // и страница, которая просто долго не отвечает (№88).
        let report = !context_lost
            && !killed
            && !hung
            && (important || matches!(reason, "вылет" | "нехватка памяти" | "не запустился"));
        super::process_failed(source.name(), &what, report);
        if browser_exited {
            super::engine_lost();
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: ядро webview живёт столько же, сколько сам webview.
    if let Err(err) = unsafe { webview.webview().add_ProcessFailed(&handler, &mut token) } {
        eprintln!("сообщения о падении процессов WebView2 недоступны: {err}");
    }
}

/// `COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED`: умер браузерный процесс,
/// а с ним все webview этого окружения.
#[cfg(windows)]
const BROWSER_PROCESS_EXITED: i32 = 0;

/// Процесс GPU вышел сам с кодом 34 (`RESULT_CODE_GPU_EXIT_ON_CONTEXT_LOST` в
/// Chromium): видеодрайвер потерял устройство — сон и пробуждение, обновление
/// драйвера, смена монитора, — и Chromium перезапускает процесс GPU, страницы
/// восстанавливаются сами. Это не вылет.
#[cfg(windows)]
fn gpu_context_lost(kind: i32, code: i32) -> bool {
    /// `COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED`.
    const GPU_PROCESS: i32 = 6;
    const EXIT_ON_CONTEXT_LOST: i32 = 34;
    kind == GPU_PROCESS && code == EXIT_ON_CONTEXT_LOST
}

/// Процесс страницы или фрейма завершён снаружи
/// (`COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED`): например, «Снять задачу» в
/// диспетчере задач Windows — он завершает процесс с кодом 1. Axiom сам процессы
/// страниц не завершает, так что это не вылет: страница покажет ошибку, и её
/// можно обновить.
#[cfg(windows)]
fn killed_from_outside(kind: i32, reason: i32) -> bool {
    const RENDER_PROCESS: i32 = 1;
    const FRAME_RENDER_PROCESS: i32 = 3;
    const TERMINATED: i32 = 2;
    matches!(kind, RENDER_PROCESS | FRAME_RENDER_PROCESS) && reason == TERMINATED
}

/// Страница не отвечает (`COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE`):
/// процесс жив (код выхода 0x103 — `STILL_ACTIVE`), сайт занят своим скриптом и
/// может отойти сам. Это не вылет Axiom — только строка в журнале.
#[cfg(windows)]
fn page_hung(kind: i32) -> bool {
    const RENDER_PROCESS_UNRESPONSIVE: i32 = 2;
    kind == RENDER_PROCESS_UNRESPONSIVE
}

/// Название вида процесса и важно ли его падение само по себе.
#[cfg(windows)]
fn kind_name(kind: i32) -> (&'static str, bool) {
    match kind {
        0 => ("упал браузерный процесс", true),
        1 => ("упал процесс страницы", true),
        2 => ("страница не отвечает", true),
        3 => ("упал процесс фрейма", true),
        4 => ("упал служебный процесс", false),
        5 => ("упал процесс песочницы", false),
        6 => ("упал процесс GPU", true),
        7 | 8 => ("упал процесс плагина", false),
        _ => ("упал неизвестный процесс", false),
    }
}

#[cfg(windows)]
fn reason_name(reason: i32) -> &'static str {
    match reason {
        1 => "завис",
        2 => "завершён",
        3 => "вылет",
        4 => "не запустился",
        5 => "нехватка памяти",
        6 => "профиль удалён",
        _ => "неизвестно",
    }
}

/// WebKitGTK: крейта webkit2gtk среди зависимостей нет, поэтому сигнал — по имени,
/// а причину (`WebKitWebProcessTerminationReason`) читаем как перечисление GObject.
#[cfg(target_os = "linux")]
pub fn watch(webview: &WebView, source: Source) {
    use gtk::glib::{self, prelude::*};
    use wry::WebViewExtUnix;

    let view = webview.webview();
    view.connect_local("web-process-terminated", false, move |values| {
        let reason = values
            .get(1)
            .and_then(glib::EnumValue::from_value)
            .map(|(_, v)| v.nick().to_string())
            .unwrap_or_default();
        // terminated-by-api — процесс завершили мы сами, это не сбой.
        if reason != "terminated-by-api" {
            let what = match reason.as_str() {
                "crashed" => "WebKitGTK: упал процесс страницы (вылет)".to_string(),
                "exceeded-memory-limit" => {
                    "WebKitGTK: процесс страницы превысил лимит памяти".to_string()
                }
                other => format!("WebKitGTK: процесс страницы завершился ({other})"),
            };
            super::process_failed(source.name(), &what, true);
        }
        None
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn watch(_webview: &WebView, _source: Source) {}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn gpu_reset_is_not_a_crash() {
        // Отчёт №65: процесс GPU, код выхода 0x22.
        assert!(gpu_context_lost(6, 0x22));
        // Тот же код у процесса страницы и другой код у GPU — по-прежнему сбой.
        assert!(!gpu_context_lost(1, 0x22));
        assert!(!gpu_context_lost(6, 0xC000_0005_u32 as i32));
    }

    #[test]
    fn page_killed_from_outside_is_not_a_crash() {
        // Отчёты №70, №78: процесс страницы, причина «завершён», код 0x1.
        assert!(killed_from_outside(1, 2));
        assert!(killed_from_outside(3, 2));
        // Вылет и нехватка памяти у страницы — по-прежнему в отчёт.
        assert!(!killed_from_outside(1, 3));
        assert!(!killed_from_outside(1, 5));
        // Браузерный процесс, снятый снаружи, — всё равно важно: окно мертво.
        assert!(!killed_from_outside(0, 2));
    }

    #[test]
    fn hung_page_is_not_a_crash() {
        // Отчёт №88: «страница не отвечает», причина «завис», код 0x103.
        assert!(page_hung(2));
        // Упавший процесс страницы и браузерный процесс — по-прежнему сбой.
        assert!(!page_hung(1));
        assert!(!page_hung(0));
    }
}
