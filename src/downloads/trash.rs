//! «Удалить файлы» на странице загрузок: скачанные файлы уходят в корзину, а не
//! стираются насовсем. Windows — `SHFileOperation` с `FOF_ALLOWUNDO` (как «Удалить»
//! в Проводнике), Linux — `g_file_trash` из GIO (то же, что `gio trash`).
//!
//! Где корзины нет (сетевой диск, файл больше корзины), Windows не стирает молча,
//! а сама спрашивает, удалить ли файл насовсем (`FOF_WANTNUKEWARNING`).
//! Пути приходят только из списка загрузок Rust: интерфейс знает лишь номера.

use std::path::{Path, PathBuf};

/// Отправляет файлы в корзину и говорит по каждому, ушёл ли он с места
/// (в том же порядке). Может ждать диска и окна Windows с вопросом —
/// звать из фонового потока. `owner` — окно Axiom для такого вопроса (Windows).
pub fn trash(files: &[PathBuf], owner: isize) -> Vec<bool> {
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    to_bin(&files, owner);
    files
        .iter()
        .map(|f| std::fs::symlink_metadata(f).is_err())
        .collect()
}

/// Файл, который можно отправить в корзину: обычный файл, а не папка или ссылка.
pub fn is_file(path: &Path) -> bool {
    path.is_absolute() && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

#[cfg(windows)]
fn to_bin(files: &[&Path], owner: isize) {
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };

    /// `SHFILEOPSTRUCTW`: в 32-битной Windows упакована без выравнивания.
    #[cfg_attr(target_arch = "x86", repr(C, packed(1)))]
    #[cfg_attr(not(target_arch = "x86"), repr(C))]
    struct FileOp {
        hwnd: isize,
        func: u32,
        from: *const u16,
        to: *const u16,
        flags: u16,
        aborted: i32,
        mappings: *mut std::ffi::c_void,
        title: *const u16,
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHFileOperationW(op: *mut FileOp) -> i32;
    }
    const FO_DELETE: u32 = 3;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;
    const FOF_WANTNUKEWARNING: u16 = 0x4000;

    if files.is_empty() {
        return;
    }
    // Пути через нулевой символ, в конце — ещё один.
    let mut from: Vec<u16> = Vec::new();
    for file in files {
        from.extend(file.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let mut op = FileOp {
        hwnd: owner,
        func: FO_DELETE,
        from: from.as_ptr(),
        to: std::ptr::null(),
        flags: FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_WANTNUKEWARNING
            | FOF_SILENT
            | FOF_NOERRORUI,
        aborted: 0,
        mappings: std::ptr::null_mut(),
        title: std::ptr::null(),
    };
    // SAFETY: `from` с двумя нулями на конце живёт до конца вызова; COM — для этого
    // потока (корзине нужна оболочка Windows).
    let code = unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let code = SHFileOperationW(&mut op);
        if com.is_ok() {
            CoUninitialize();
        }
        code
    };
    if code != 0 {
        eprintln!("корзина: SHFileOperation вернула {code:#x}");
    }
}

#[cfg(target_os = "linux")]
fn to_bin(files: &[&Path], _owner: isize) {
    use gtk::gio::{self, prelude::FileExt};
    for file in files {
        if let Err(err) = gio::File::for_path(file).trash(gio::Cancellable::NONE) {
            eprintln!("корзина: {}: {err}", file.display());
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn to_bin(_files: &[&Path], _owner: isize) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_files() {
        let dir = std::env::temp_dir().join(format!("axiom-dl-trash-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("a.bin");
        let _ = std::fs::write(&file, b"x");
        assert!(is_file(&file));
        // Папку и несуществующий файл в корзину не отправляем, относительный путь — тоже.
        assert!(!is_file(&dir));
        assert!(!is_file(&dir.join("нет.bin")));
        assert!(!is_file(Path::new("a.bin")));
        let _ = std::fs::remove_dir_all(&dir);
        // Пустой список — ничего не делает.
        assert!(trash(&[], 0).is_empty());
    }
}
