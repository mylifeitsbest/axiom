//! Пароль в буфер обмена: ненадолго и мимо журнала буфера.
//!
//! Windows: вместе с текстом кладём форматы, по которым система и программы-мониторы
//! пропускают содержимое: `ExcludeClipboardContentFromMonitorProcessing`,
//! `CanIncludeInClipboardHistory` = 0 (журнал Win+V) и `CanUploadToCloudClipboard` = 0
//! (буфер на других устройствах). Через [`CLEAR_AFTER`] буфер очищается, если в нём
//! всё ещё этот пароль (номер изменения буфера тот же), и при выходе из Axiom тоже.
//!
//! Linux: буфер GTK с текстом и пометкой `x-kde-passwordManagerHint: secret` (её
//! понимает Klipper); через то же время очищается, если он всё ещё наш.

use std::time::Duration;

use tao::window::Window;

/// Через сколько пароль пропадает из буфера.
pub const CLEAR_AFTER: Duration = Duration::from_secs(30);

/// Кладёт пароль в буфер обмена (см. описание модуля); `false` — не получилось.
pub fn copy_secret(window: &Window, text: &str) -> bool {
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        imp::copy_secret(window.hwnd(), text)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = window;
        imp::copy_secret(text)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (window, text);
        false
    }
}

/// Выход из Axiom: пароль, который ещё лежит в буфере, убираем сразу.
pub fn clear_now() {
    #[cfg(windows)]
    imp::clear_now();
}

#[cfg(windows)]
mod imp {
    use std::{
        ffi::c_void,
        iter,
        sync::atomic::{AtomicU32, Ordering},
    };

    use zeroize::Zeroize;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, data: isize) -> isize;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
        fn GetClipboardSequenceNumber() -> u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
        fn GlobalLock(memory: isize) -> *mut c_void;
        fn GlobalUnlock(memory: isize) -> i32;
        fn GlobalFree(memory: isize) -> isize;
    }

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    /// DWORD 0: «нельзя».
    const NO: [u8; 4] = [0; 4];

    /// Номер изменения буфера сразу после того, как в нём оказался пароль; 0 — пароля
    /// там нет (или он уже не наш).
    static OURS: AtomicU32 = AtomicU32::new(0);

    pub fn copy_secret(owner: isize, text: &str) -> bool {
        let mut bytes: Vec<u8> = text
            .encode_utf16()
            .chain(iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let done = open(owner) && {
            // SAFETY: буфер открыт этим потоком до `CloseClipboard` ниже.
            let mut ok = unsafe { EmptyClipboard() } != 0 && put(CF_UNICODETEXT, &bytes);
            for name in [
                "ExcludeClipboardContentFromMonitorProcessing",
                "CanIncludeInClipboardHistory",
                "CanUploadToCloudClipboard",
            ] {
                ok = ok && put(format(name), &NO);
            }
            // SAFETY: как выше. Пароль без пометок в буфере не оставляем.
            unsafe {
                if !ok {
                    EmptyClipboard();
                }
                CloseClipboard();
            }
            ok
        };
        bytes.zeroize();
        if !done {
            return false;
        }
        // SAFETY: без аргументов, только читает номер.
        let seq = unsafe { GetClipboardSequenceNumber() };
        OURS.store(seq, Ordering::SeqCst);
        if seq != 0 {
            let _ = std::thread::Builder::new()
                .name("axiom-clipboard".into())
                .spawn(move || {
                    std::thread::sleep(super::CLEAR_AFTER);
                    clear_if_ours(seq);
                });
        }
        true
    }

    pub fn clear_now() {
        let seq = OURS.load(Ordering::SeqCst);
        if seq != 0 {
            clear_if_ours(seq);
        }
    }

    /// Буфер с тех пор никто не менял — в нём наш пароль: очищаем.
    fn clear_if_ours(seq: u32) {
        // SAFETY: без аргументов, только читает номер.
        if OURS.load(Ordering::SeqCst) != seq || unsafe { GetClipboardSequenceNumber() } != seq {
            return;
        }
        if open(0) {
            // SAFETY: буфер открыт этим потоком.
            unsafe {
                EmptyClipboard();
                CloseClipboard();
            }
        }
        let _ = OURS.compare_exchange(seq, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Буфер бывает ненадолго занят другой программой — несколько попыток.
    fn open(owner: isize) -> bool {
        for _ in 0..10 {
            // SAFETY: окно-владелец живое (или 0 — без владельца).
            if unsafe { OpenClipboard(owner) } != 0 {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    fn format(name: &str) -> u32 {
        let name: Vec<u16> = name.encode_utf16().chain(iter::once(0)).collect();
        // SAFETY: строка с нулём в конце живёт до конца вызова.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    /// Данные формата `format` в открытый буфер. Память после удачного
    /// `SetClipboardData` принадлежит системе.
    fn put(format: u32, bytes: &[u8]) -> bool {
        if format == 0 {
            return false;
        }
        // SAFETY: память выделена здесь же и не меньше `bytes`; при ошибке её
        // освобождаем сами, иначе её освободит система вместе с содержимым буфера.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
            if memory == 0 {
                return false;
            }
            let target = GlobalLock(memory);
            if target.is_null() {
                GlobalFree(memory);
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
            GlobalUnlock(memory);
            if SetClipboardData(format, memory) == 0 {
                GlobalFree(memory);
                return false;
            }
        }
        true
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::{cell::Cell, rc::Rc};

    use gtk::{SelectionData, TargetEntry, TargetFlags, gdk, glib};
    use zeroize::Zeroizing;

    const TEXT: u32 = 0;
    const HINT: u32 = 1;
    const HINT_TARGET: &str = "x-kde-passwordManagerHint";

    /// То, что отдаём в буфер. GTK держит его, пока буфер наш, и отпускает, когда
    /// там окажется что-то другое — тогда флаг `owned` опускается.
    struct Held {
        text: Zeroizing<String>,
        owned: Rc<Cell<bool>>,
    }

    impl Held {
        fn answer(&self, data: &SelectionData, info: u32) {
            if info == HINT {
                data.set(&gdk::Atom::intern(HINT_TARGET), 8, b"secret");
            } else {
                let _ = data.set_text(&self.text);
            }
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            self.owned.set(false);
        }
    }

    pub fn copy_secret(text: &str) -> bool {
        let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        let targets = [
            TargetEntry::new("UTF8_STRING", TargetFlags::empty(), TEXT),
            TargetEntry::new("text/plain;charset=utf-8", TargetFlags::empty(), TEXT),
            TargetEntry::new("STRING", TargetFlags::empty(), TEXT),
            TargetEntry::new("TEXT", TargetFlags::empty(), TEXT),
            TargetEntry::new(HINT_TARGET, TargetFlags::empty(), HINT),
        ];
        let owned = Rc::new(Cell::new(true));
        let held = Held {
            text: Zeroizing::new(text.to_owned()),
            owned: Rc::clone(&owned),
        };
        if !clipboard.set_with_data(&targets, move |_, data, info| held.answer(data, info)) {
            return false;
        }
        let seconds = u32::try_from(super::CLEAR_AFTER.as_secs()).unwrap_or(30);
        glib::timeout_add_seconds_local_once(seconds, move || {
            if owned.get() {
                clipboard.clear();
            }
        });
        true
    }
}
