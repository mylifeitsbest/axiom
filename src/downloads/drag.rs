//! Перетаскивание скачанного файла из списка загрузок прямо на сайт или в папку.
//!
//! Список загрузок — разметка webview интерфейса, а HTML-перетаскивание оттуда
//! настоящий файл не несёт. Поэтому интерфейс только замечает, что мышь с зажатой
//! кнопкой ушла от строки, и присылает номер загрузки (`download_drag`), а
//! перетаскивание начинает Rust — системное, как из проводника. Сайт (поле выбора
//! файла, зона «перетащите сюда» в Google Диске, Gmail, Telegram) получает файл
//! так же, как из проводника; проводник, рабочий стол и другие программы — копию.
//! Перенести файл нельзя: он остаётся в «Загрузках».
//!
//! Путь берётся из списка загрузок по номеру и только у скачанного файла, который
//! ещё на месте; путь от интерфейса не принимается.

use std::path::Path;

use anyhow::{Result, bail};
use tao::window::Window;

/// Перетаскивать файл умеют Windows и Linux — интерфейс узнаёт это из списка загрузок.
pub const CAN_DRAG: bool = cfg!(any(windows, target_os = "linux"));

/// Начинает перетаскивание файла: кнопка мыши ещё зажата, интерфейс прислал
/// команду, как только мышь сдвинулась. Само перетаскивание идёт уже после
/// возврата: на Windows — из таймера потока интерфейса, на Linux — в цикле GTK.
pub fn start(path: &Path, window: &Window) -> Result<()> {
    if !path.is_file() {
        bail!("файл удалён или перемещён");
    }
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        win::start(path, window.hwnd());
    }
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        gtk_drag::start(path, window.gtk_window())?;
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = window;
    Ok(())
}

/// Windows: `SHDoDragDrop` с объектом данных оболочки — тем же, что даёт проводник
/// (CF_HDROP и список элементов). Его понимают и WebView2, и проводник, а картинку
/// файла под курсором оболочка рисует сама. Разрешены копия и ярлык, но не перенос.
///
/// `DoDragDrop` крутит свой цикл сообщений, пока кнопка зажата. Из обработчика
/// событий tao его звать нельзя: всё, что придёт за время перетаскивания, tao
/// отложил бы до конца, а его окно событий перерисовывалось бы вхолостую. Поэтому
/// перетаскивание стартует из таймера потока интерфейса (через 10 мс, уже вне
/// обработчика), и браузер живёт как обычно, пока файл тащат.
///
/// Мышь в этот момент захвачена webview интерфейса — кнопку нажали на нём. У
/// дочерних окон WebView2 и окна Axiom общая очередь ввода, поэтому захват
/// переходит к циклу `DoDragDrop` (а на случай, если не перейдёт, — пульс ниже).
///
/// Цикл `DoDragDrop` оживает только с первым сообщением мыши и состояние кнопок
/// берёт из него же: пока сообщений нет, он не спрашивает «продолжать?» и не
/// разбирает остальные сообщения потока. Поэтому, пока файл тащат, поток рядом
/// раз в 100 мс подкладывает `WM_MOUSEMOVE` с настоящим состоянием кнопки (см.
/// [`pulse`]). Обычно это лишь повторяет то, что цикл и так видит; но если бы
/// захват мыши не перешёл к нему, файл всё равно упал бы туда, где отпустили
/// кнопку, а не повесил бы окно Axiom.
#[cfg(windows)]
mod win {
    use std::{
        cell::{Cell, RefCell},
        os::windows::ffi::OsStrExt,
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::Duration,
    };

    use windows::Win32::{
        Foundation::{
            DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND, LPARAM, S_OK,
            WPARAM,
        },
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, IDropSource, IDropSource_Impl},
            SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
            Threading::GetCurrentThreadId,
        },
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop},
            WindowsAndMessaging::{
                GetSystemMetrics, KillTimer, PostThreadMessageW, SM_SWAPBUTTON, SetTimer,
                USER_TIMER_MINIMUM, WM_MOUSEMOVE,
            },
        },
    };
    use windows_core::{BOOL, HRESULT, PCWSTR, implement};

    thread_local! {
        /// Файл, который ждёт таймера, и окно Axiom.
        static PENDING: RefCell<Option<(PathBuf, isize)>> = const { RefCell::new(None) };
        /// Перетаскивание уже идёт: второе поверх него не начинаем.
        static DRAGGING: Cell<bool> = const { Cell::new(false) };
    }

    pub fn start(path: &Path, hwnd: isize) {
        if DRAGGING.get() {
            return;
        }
        PENDING.replace(Some((path.to_path_buf(), hwnd)));
        // SAFETY: таймер потока (без окна) с колбэком нужной сигнатуры; снимается в колбэке.
        unsafe { SetTimer(None, 0, USER_TIMER_MINIMUM, Some(on_timer)) };
    }

    unsafe extern "system" fn on_timer(_: HWND, _: u32, id: usize, _: u32) {
        // SAFETY: тот самый таймер потока, что поставил `start`.
        let _ = unsafe { KillTimer(None, id) };
        let Some((path, hwnd)) = PENDING.take() else {
            return;
        };
        if DRAGGING.get() {
            return;
        }
        // Кнопку уже отпустили (короткий рывок мышью) — тащить нечего.
        if !primary_down() {
            if cfg!(debug_assertions) {
                eprintln!("перетаскивание файла: кнопка мыши уже отпущена");
            }
            return;
        }
        DRAGGING.set(true);
        let alive = pulse();
        let result = drag(&path, HWND(hwnd as _));
        alive.store(false, Ordering::Relaxed);
        DRAGGING.set(false);
        if cfg!(debug_assertions) {
            match result {
                // 1 — копия, 4 — ярлык, 0 — отменили или бросили туда, где файл не нужен.
                Ok(effect) => eprintln!("перетаскивание {}: эффект {}", path.display(), effect.0),
                Err(err) => eprintln!("перетаскивание файла не началось: {err}"),
            }
        }
    }

    /// Пока возвращённый флаг стоит, раз в 100 мс кладёт в очередь потока интерфейса
    /// `WM_MOUSEMOVE` с настоящим состоянием основной кнопки: по нему цикл
    /// `DoDragDrop` спрашивает «продолжать?» и, когда кнопку отпустили, бросает файл
    /// туда, где курсор (место сообщения система ставит сама). Сообщение без окна:
    /// вне перетаскивания его никто не получит.
    fn pulse() -> Arc<AtomicBool> {
        let alive = Arc::new(AtomicBool::new(true));
        // SAFETY: без указателей.
        let ui = unsafe { GetCurrentThreadId() };
        let flag = Arc::clone(&alive);
        let spawned = thread::Builder::new()
            .name("перетаскивание".into())
            .spawn(move || {
                while flag.load(Ordering::Relaxed) {
                    let keys = if primary_down() { MK_LBUTTON.0 } else { 0 };
                    // SAFETY: сообщение без указателей; поток интерфейса жив, пока флаг стоит.
                    let _ = unsafe {
                        PostThreadMessageW(ui, WM_MOUSEMOVE, WPARAM(keys as usize), LPARAM(0))
                    };
                    thread::sleep(Duration::from_millis(100));
                }
            });
        if spawned.is_err() {
            alive.store(false, Ordering::Relaxed);
        }
        alive
    }

    /// Зажата ли основная кнопка мыши. `GetAsyncKeyState` смотрит на физические
    /// кнопки, а у левши основная — правая.
    fn primary_down() -> bool {
        // SAFETY: запросы состояния системы, без указателей.
        unsafe {
            let vk = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                VK_RBUTTON
            } else {
                VK_LBUTTON
            };
            GetAsyncKeyState(i32::from(vk.0)) < 0
        }
    }

    fn drag(path: &Path, hwnd: HWND) -> windows_core::Result<DROPEFFECT> {
        let data = data_object(path)?;
        let source: IDropSource = DropSource::default().into();
        // SAFETY: поток интерфейса (OLE для него запустил tao), живые объекты;
        // возвращается, когда кнопку отпустили или нажали Esc.
        unsafe {
            SHDoDragDrop(
                Some(hwnd),
                &data,
                &source,
                DROPEFFECT_COPY | DROPEFFECT_LINK,
            )
        }
    }

    /// Объект данных оболочки для одного файла — такой же, как у проводника.
    pub(super) fn data_object(path: &Path) -> windows_core::Result<IDataObject> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: строка с нулём на конце живёт до конца вызовов.
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
            item.BindToHandler(None, &BHID_DataObject)
        }
    }

    /// Источник перетаскивания: файл бросается, когда кнопку отпустили; Esc — отмена.
    #[implement(IDropSource)]
    #[derive(Default)]
    struct DropSource {
        /// Кнопку видели зажатой.
        held: Cell<bool>,
    }

    impl IDropSource_Impl for DropSource_Impl {
        fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
            verdict(escape.as_bool(), keys.contains(MK_LBUTTON), &self.held)
        }

        fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    /// Ответ на вопрос OLE «продолжать?». Кнопку отпустили — файл бросается туда,
    /// где курсор. Но если зажатой её не видели вовсе (отпустили, пока перетаскивание
    /// запускалось), файл не бросается никуда: иначе он упал бы, куда попало.
    pub(super) fn verdict(escape: bool, held: bool, seen: &Cell<bool>) -> HRESULT {
        if escape {
            DRAGDROP_S_CANCEL
        } else if held {
            seen.set(true);
            S_OK
        } else if seen.get() {
            DRAGDROP_S_DROP
        } else {
            DRAGDROP_S_CANCEL
        }
    }
}

/// Linux: GTK-перетаскивание с адресом `file://` (`text/uri-list`) — его понимают
/// WebKitGTK (сайт получает файл), Nautilus и другие файловые менеджеры. Источник —
/// окно браузера, а не webview интерфейса: у WebKitWebView свои обработчики
/// перетаскивания, и чужое им лучше не подсовывать. GTK тащит в своём главном
/// цикле, так что `start` сразу возвращается.
#[cfg(target_os = "linux")]
mod gtk_drag {
    use std::{
        cell::{Cell, RefCell},
        path::Path,
    };

    use anyhow::{Context, Result};
    use gtk::{gdk, glib, prelude::*};

    thread_local! {
        /// Адрес файла, который сейчас тащат: его отдаёт `drag-data-get`.
        static URI: RefCell<Option<String>> = const { RefCell::new(None) };
        /// Обработчик `drag-data-get` у окна уже подключён.
        static HOOKED: Cell<bool> = const { Cell::new(false) };
    }

    pub fn start(path: &Path, window: &gtk::ApplicationWindow) -> Result<()> {
        // Кнопку уже отпустили — тогда GTK ждал бы следующего щелчка и бросил
        // бы файл туда, где он придётся.
        let gdk_window = window.window().context("окно ещё не показано")?;
        let pointer = window
            .display()
            .default_seat()
            .and_then(|seat| seat.pointer())
            .context("не найдена мышь")?;
        let (_, _, _, mask) = gdk_window.device_position(&pointer);
        if !mask.contains(gdk::ModifierType::BUTTON1_MASK) {
            return Ok(());
        }
        let uri = glib::filename_to_uri(path, None)?;
        URI.replace(Some(uri.to_string()));
        if !HOOKED.replace(true) {
            window.connect_drag_data_get(|_, _, data, _, _| {
                URI.with_borrow(|uri| {
                    if let Some(uri) = uri {
                        data.set_uris(&[uri.as_str()]);
                    }
                });
            });
        }
        // Без флагов: файл примут и вкладки (тот же процесс), и другие программы.
        let targets = gtk::TargetList::new(&[gtk::TargetEntry::new(
            "text/uri-list",
            gtk::TargetFlags::empty(),
            0,
        )]);
        let event = gtk::current_event();
        window
            .drag_begin_with_coordinates(
                &targets,
                gdk::DragAction::COPY | gdk::DragAction::LINK,
                1,
                event.as_ref(),
                -1,
                -1,
            )
            .context("GTK не начал перетаскивание")?;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn drop_source_drops_only_after_a_press() {
        use std::cell::Cell;

        use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, S_OK};

        let seen = Cell::new(false);
        // Кнопку отпустили ещё до старта — не бросаем никуда.
        assert_eq!(win::verdict(false, false, &seen), DRAGDROP_S_CANCEL);
        let seen = Cell::new(false);
        assert_eq!(win::verdict(false, true, &seen), S_OK);
        assert_eq!(win::verdict(false, true, &seen), S_OK);
        // Отпустили после того, как тащили, — бросаем.
        assert_eq!(win::verdict(false, false, &seen), DRAGDROP_S_DROP);
        // Esc отменяет даже с зажатой кнопкой.
        assert_eq!(win::verdict(true, true, &seen), DRAGDROP_S_CANCEL);
    }

    /// Объект данных несёт сам файл (CF_HDROP) — его и читают WebView2 и проводник.
    #[test]
    fn data_object_carries_the_file() -> Result<()> {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

        use windows::Win32::{
            System::{
                Com::{
                    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, DVASPECT_CONTENT,
                    FORMATETC, TYMED_HGLOBAL,
                },
                Ole::{CF_HDROP, ReleaseStgMedium},
            },
            UI::Shell::{DragQueryFileW, HDROP},
        };

        let dir = tempfile::tempdir()?;
        let file = dir.path().join("отчёт за май (1).pdf");
        std::fs::write(&file, b"%PDF-1.4")?;

        let read = || -> windows_core::Result<Vec<PathBuf>> {
            let data = win::data_object(&file)?;
            let format = FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            // SAFETY: STGMEDIUM из GetData освобождается ReleaseStgMedium; буфер
            // DragQueryFileW — нужной длины.
            unsafe {
                let mut medium = data.GetData(&format)?;
                let drop = HDROP(medium.u.hGlobal.0);
                let mut paths = Vec::new();
                for i in 0..DragQueryFileW(drop, u32::MAX, None) {
                    let mut buf = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                    let len = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                    buf.truncate(len);
                    paths.push(OsString::from_wide(&buf).into());
                }
                ReleaseStgMedium(&mut medium);
                Ok(paths)
            }
        };
        // SAFETY: COM для потока теста; объекты оболочки живут только внутри `read`.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let found = read();
        if com.is_ok() {
            // SAFETY: парный к удачному CoInitializeEx.
            unsafe { CoUninitialize() };
        }
        let found = found?;

        assert_eq!(found.len(), 1);
        // Путь мог прийти длинным, а временная папка — короткой (8.3): сравниваем сами файлы.
        assert_eq!(
            found.first().and_then(|p| std::fs::canonicalize(p).ok()),
            std::fs::canonicalize(&file).ok()
        );
        Ok(())
    }
}
