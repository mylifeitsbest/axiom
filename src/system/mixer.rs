//! Подпись звука Axiom в микшере громкости Windows.
//!
//! Звук страниц выводит браузерный процесс WebView2 (`msedgewebview2.exe`, почему не
//! служебный — см. `tabs::webview::browser_args`), и микшер Windows, EarTrumpet и
//! другие подписывали его «Microsoft Edge WebView2» со значком WebView2. Имя и значок
//! звукового сеанса можно задать и из другого процесса: Axiom находит сеансы своих
//! дочерних процессов на всех устройствах вывода и ставит им имя «Axiom» и значок из
//! axiom.exe. Микшеры подхватывают это на лету.
//!
//! Сеанс появляется, когда процесс впервые выводит звук на устройство, а живёт, пока
//! жив процесс. Поэтому подписываем, когда вкладка начинает играть, и ещё пару раз
//! чуть позже — на случай, если сеанс появился не сразу.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::{HSTRING, Interface, PWSTR};

const NAME: &str = "Axiom";
/// Через сколько после начала звука подписывать сеансы (мс от предыдущего раза).
const PASSES: [u64; 3] = [0, 1_500, 4_000];

static ASKED: AtomicU64 = AtomicU64::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Вкладка начала играть звук: в фоне подписать сеансы Axiom в микшере.
pub fn label_soon() {
    ASKED.fetch_add(1, Ordering::AcqRel);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("mixer-label".into())
        .spawn(|| {
            loop {
                let seen = ASKED.load(Ordering::Acquire);
                for pause in PASSES {
                    std::thread::sleep(Duration::from_millis(pause));
                    if let Err(err) = label() {
                        eprintln!("микшер громкости: не удалось подписать звук: {err}");
                        break;
                    }
                }
                RUNNING.store(false, Ordering::Release);
                // Пока мы работали, заиграла ещё вкладка: пройти ещё раз.
                if ASKED.load(Ordering::Acquire) == seen || RUNNING.swap(true, Ordering::AcqRel) {
                    break;
                }
            }
        });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::Release);
    }
}

/// Один проход: все сеансы дочерних процессов Axiom на всех устройствах вывода.
fn label() -> windows::core::Result<()> {
    let me = std::process::id();
    let ours: HashSet<u32> = crate::taskman::os::tree(me)
        .into_iter()
        .map(|p| p.pid)
        .filter(|&pid| pid != me)
        .collect();
    if ours.is_empty() {
        return Ok(());
    }
    let name = HSTRING::from(NAME);
    // Значок по номеру ресурса (-1, его ставит build.rs): так его понимают и микшер
    // Windows, и EarTrumpet.
    let icon = std::env::current_exe()
        .ok()
        .map(|exe| format!("{},-1", exe.display()));

    // SAFETY: COM открыт на этом потоке до CoUninitialize, и все объекты COM
    // освобождаются раньше (живут внутри `pass`).
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = pass(&ours, &name, icon.as_deref());
        CoUninitialize();
        result
    }
}

/// SAFETY: вызывать на потоке с открытым COM.
unsafe fn pass(
    ours: &HashSet<u32>,
    name: &HSTRING,
    icon: Option<&str>,
) -> windows::core::Result<()> {
    // SAFETY: обычные вызовы COM; строки от системы освобождает `take`.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..outputs.GetCount()? {
            let Ok(device) = outputs.Item(i) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(session) = sessions.GetSession(j) else {
                    continue;
                };
                let Ok(session) = session.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if !session.GetProcessId().is_ok_and(|pid| ours.contains(&pid)) {
                    continue;
                }
                // Ставим, только если ещё не стоит: каждая смена будит все микшеры.
                if take(session.GetDisplayName()).as_deref() != Some(NAME) {
                    let _ = session.SetDisplayName(name, std::ptr::null());
                }
                if let Some(icon) = icon
                    && take(session.GetIconPath()).as_deref() != Some(icon)
                {
                    let _ = session.SetIconPath(&HSTRING::from(icon), std::ptr::null());
                }
            }
        }
        Ok(())
    }
}

/// Строка, которую выделила система (CoTaskMemAlloc): забрать и освободить.
///
/// SAFETY: `text` — строка от вызова COM, больше никем не используется.
unsafe fn take(text: windows::core::Result<PWSTR>) -> Option<String> {
    let text = text.ok()?;
    if text.is_null() {
        return None;
    }
    // SAFETY: строка с нулём на конце от системы; освобождаем один раз.
    unsafe {
        let out = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        out
    }
}
