//! Axiom — лёгкий браузер на системном WebView.
//!
//! Архитектура: окна `tao`, в каждом служебный webview с интерфейсом (`ui/`)
//! и дочерние webview для вкладок и панели ИИ поверх области контента.
//! Интерфейс общается с Rust через IPC `wry`, сайты доступа к IPC не имеют.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// `eprintln!`, который не паникует. stderr направлен в журнал (`reports::journal`),
/// а стандартный `eprintln!` паникует, если запись не прошла: на полном диске
/// строка журнала роняла весь браузер, а отчёт о вылете уже не мог записаться.
/// Объявлен до модулей — и заменяет стандартный во всём крейте.
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr(), $($arg)*);
    }};
}

mod adblock;
mod agent;
mod ai_panel;
mod app;
mod downloads;
mod events;
mod instance;
mod ipc;
mod net;
mod reports;
mod settings;
mod stats;
mod storage;
mod suggest;
mod system;
mod tabs;
mod taskman;
mod translate;
mod ui;
mod update;

use anyhow::Result;
use tao::{
    event::Event,
    event_loop::{ControlFlow, EventLoopBuilder},
};

use crate::{app::App, events::UserEvent};

/// Дошли до окна, а не до служебной команды (`--install` и др.): о неудаче надо
/// сказать окном — консоли у release-сборки на Windows нет.
#[cfg_attr(not(windows), allow(dead_code))]
static OPENING_WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn main() {
    if let Err(err) = run() {
        report_fatal(&err);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    // `args_os`: `args()` паникует на имени файла не в UTF-8 (бывает на Linux).
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    // Служебные команды без окна — только первым аргументом. Windows подставляет
    // адрес ссылки в `"axiom.exe" "%1"` как есть, и ссылка с кавычкой внутри
    // (`https://x/" --uninstall "`) иначе добавила бы свои ключи.
    let command = args.first().map(String::as_str);
    if command == Some("--uninstall") {
        return system::uninstall();
    }
    if command == Some("--install") {
        let path = system::install()?;
        println!("Axiom установлен: {}", path.display());
        return Ok(());
    }
    if command == Some("--check-import") {
        return check_import();
    }
    OPENING_WINDOW.store(true, std::sync::atomic::Ordering::Relaxed);
    let updated = command == Some(update::UPDATED_FLAG);
    let relaunched = command == Some(RELAUNCH_FLAG);
    let handed_off = command == Some(system::handoff::FLAG);
    let urls: Vec<String> = args
        .into_iter()
        .filter(|a| !a.starts_with("--"))
        .map(absolute_file)
        .collect();

    let paths = storage::Paths::resolve()?;
    // До GTK и до первых потоков: переменные читают драйвер и процессы WebKit.
    // Тяжёлый режим, с которым Axiom раз за разом падает, уступает «Авто».
    #[cfg(target_os = "linux")]
    let gpu = system::gpu::apply(
        settings::Settings::load(&paths).gpu,
        reports::heavy_crashes(&paths.root),
    );
    // Профиль уже открывала более новая версия: адреса — ей, а профиль не трогаем.
    // `AXIOM_NO_HANDOFF` — для сборки из исходников на профиле, который уже открывала
    // установленная бета: проверить свою сборку, а не отдать запуск бете.
    if !updated
        && !handed_off
        && std::env::var_os(system::handoff::NO_HANDOFF).is_none()
        && system::handoff::to_newer(&paths, &urls)
    {
        return Ok(());
    }
    // Новую версию запустила старая: ждём, пока та закроется, иначе адреса ушли бы ей.
    if updated {
        update::finish();
    }
    // Если Axiom уже открыт — передаём ему адреса и выходим (открытый, но ещё
    // не готовый — ждём, а не открываем второе окно в том же профиле).
    let Some(claimed) = instance::claim(&paths, &urls) else {
        return Ok(());
    };
    // Профиль наш. WebView2 только что закрытого или вылетевшего Axiom может ещё
    // держать его папку — тогда окно не создалось бы («Требуемый ресурс занят»).
    update::wait_webview(&paths);
    // Журнал и отчёты об ошибках — первым делом: дальше всё, что пишется в stderr,
    // попадает в `axiom.log` (и в терминал, если запущен из него), а вылет оставит отчёт.
    #[cfg(target_os = "linux")]
    let heavy = gpu.mode.heavy();
    #[cfg(not(target_os = "linux"))]
    let heavy = false;
    reports::start(&paths.root, heavy);
    ui::wallpaper::start(&paths.root);
    #[cfg(target_os = "linux")]
    gpu.announce(&paths);
    // Без WebView2 окна не будет: спросить, установить ли его, а не закрыться молча.
    #[cfg(windows)]
    system::webview2::ensure()?;
    update::cleanup();
    stats::start(&paths.root);
    let updated_from = system::started(&paths);

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let mut app = App::new(&event_loop, paths, &urls, updated, updated_from, relaunched)?;
    events::spawn_ticker(event_loop.create_proxy());
    #[cfg(target_os = "linux")]
    quit_on_signals(event_loop.create_proxy());
    let registration = claimed.spawn(event_loop.create_proxy());

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        let flow = match event {
            Event::WindowEvent {
                window_id, event, ..
            } => app.on_window_event(window_id, &event),
            Event::UserEvent(user_event) => app.handle(user_event),
            Event::MainEventsCleared => {
                app.run_due_checks();
                app::Flow::Continue
            }
            // Выход из системы, перезагрузка, Restart Manager: tao присылает только
            // это событие и сразу завершает процесс — CloseRequested не будет.
            Event::LoopDestroyed => app::Flow::Exit,
            _ => app::Flow::Continue,
        };
        // Новые окна (вкладку вытянули из полосы, Ctrl+N) создаются только здесь.
        if flow == app::Flow::Continue {
            app.open_windows(target);
            if let Some(at) = app.next_deadline() {
                *control_flow = ControlFlow::WaitUntil(at);
            }
        }
        if flow == app::Flow::Exit {
            // Процессы движка, что умрут дальше, — часть закрытия, а не сбой.
            reports::closing();
            let restart = app.wants_restart();
            // Порт и токен на диске больше ни к чему, а адреса закрывающемуся окну
            // не отдаём: следующий запуск дождётся выхода и откроет окно сам.
            registration.release();
            app.shutdown();
            // Закрылись сами: следующий запуск не примет это за вылет.
            reports::finish();
            if restart {
                relaunch();
            }
            *control_flow = ControlFlow::Exit;
        }
    });
}

/// Ключ перезапуска самим Axiom ([`relaunch`]): вкладки возвращаются, даже если
/// «Восстанавливать вкладки» выключено — перезапуск не должен их терять.
const RELAUNCH_FLAG: &str = "--relaunch";

/// Запускает Axiom заново (поставили WARP: прокси движку дают только при запуске).
/// Новый процесс ждёт, пока этот отпустит замок профиля, и восстанавливает вкладки.
fn relaunch() {
    let spawned = std::env::current_exe()
        .and_then(|exe| std::process::Command::new(exe).arg(RELAUNCH_FLAG).spawn());
    if let Err(err) = spawned {
        eprintln!("не удалось запустить Axiom заново: {err}");
    }
}

/// Linux: SIGTERM (выключение компьютера, выход из сеанса, `kill`), SIGINT (Ctrl+C
/// в терминале) и SIGHUP (терминал закрыли) раньше убивали процесс на месте: вкладки
/// не сохранялись, а следующий запуск принимал это за вылет и слал отчёт. Теперь
/// Axiom закрывается как по крестику. Второй такой сигнал завершает процесс сразу:
/// источник снят, и GLib возвращает сигналу действие по умолчанию.
#[cfg(target_os = "linux")]
fn quit_on_signals(proxy: tao::event_loop::EventLoopProxy<UserEvent>) {
    let signals = [
        (libc::SIGTERM, "SIGTERM"),
        (libc::SIGINT, "SIGINT"),
        (libc::SIGHUP, "SIGHUP"),
    ];
    for (signal, name) in signals {
        let proxy = proxy.clone();
        gtk::glib::unix_signal_add(signal, move || {
            eprintln!("получен {name}: Axiom закрывается");
            // Закрыть попросила система: даже если она оборвёт процесс раньше, чем он
            // закроется сам (выход из сеанса), это не вылет.
            reports::closing_on_request();
            let _ = proxy.send_event(UserEvent::Quit);
            gtk::glib::ControlFlow::Break
        });
    }
}

/// `--check-import`: что будет перенесено из каждого найденного браузера, без записи.
fn check_import() -> Result<()> {
    let paths = storage::Paths::resolve()?;
    let found = storage::import::detect();
    if found.is_empty() {
        println!("Других браузеров не найдено");
    }
    for browser in found {
        let profile = if browser.profile.is_empty() {
            String::new()
        } else {
            format!(", профиль «{}»", browser.profile)
        };
        match storage::import::import(browser.id, &paths) {
            Ok(data) => println!(
                "{}{profile}: закладок {}, записей истории {}",
                browser.name,
                data.bookmarks.len(),
                data.history.len()
            ),
            Err(err) => println!("{}{profile}: ошибка: {err:#}", browser.name),
        }
    }
    Ok(())
}

/// `axiom page.html` из консоли: относительный путь превращаем в полный,
/// иначе уже запущенное окно (у него другая рабочая папка) приняло бы его за адрес сайта.
fn absolute_file(arg: String) -> String {
    let path = std::path::Path::new(&arg);
    if path.is_relative()
        && path.is_file()
        && let Ok(full) = std::path::absolute(path)
    {
        return full.display().to_string();
    }
    arg
}

/// Пишет фатальную ошибку в stderr и в файл рядом с профилем,
/// потому что в release-сборке на Windows консоли нет.
fn report_fatal(err: &anyhow::Error) {
    let text = format!("Axiom не смог запуститься: {err:#}");
    eprintln!("{text}");
    if let Ok(paths) = storage::Paths::resolve() {
        use std::io::Write;
        let _ = storage::create_private(&paths.root.join("last-error.log"))
            .and_then(|mut file| file.write_all(text.as_bytes()));
        // Окна не будет, и следующий запуск может упасть так же: отчёт — сразу.
        // Отправка идёт, пока человек читает окно об ошибке, а выход её дождётся.
        let auto = settings::Settings::load(&paths).crash_reports;
        let sending = std::thread::spawn(move || reports::fatal(&text, auto));
        #[cfg(windows)]
        if OPENING_WINDOW.load(std::sync::atomic::Ordering::Relaxed)
            && !system::webview2::shown(err)
        {
            system::webview2::tell_start_failed(err);
        }
        let _ = sending.join();
    }
}
