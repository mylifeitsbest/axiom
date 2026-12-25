//! Системные окна выбора папки и файла: папка загрузок, файл CSV для паролей.
//!
//! Окно модальное для окна браузера и держит главный поток, пока открыто: Windows
//! (IFileDialog) и GTK крутят свои сообщения внутри, так что окно браузера
//! перерисовывается, а щелчки до него не доходят — как в любом «Открыть…».

use std::path::{Path, PathBuf};

/// Перезапуск меняет профиль сети всего движка. Отмена оставляет текущий
/// маршрут и открытые вкладки на месте.
#[cfg(windows)]
pub fn proxy_restart(owner: &tao::window::Window, enable: bool) -> bool {
    use tao::platform::windows::WindowExtWindows;
    use windows::{
        Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{
                IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO, MessageBoxW,
            },
        },
        core::{HSTRING, w},
    };
    let action = if enable {
        "включить прокси Axiom"
    } else {
        "использовать сетевые настройки Windows"
    };
    let text = HSTRING::from(format!(
        "Перезапустить Axiom, чтобы {action}?\n\nВкладки восстановятся. Загрузки прервутся, несохранённый текст и вкладки инкогнито могут пропасть."
    ));
    // SAFETY: HWND жив до возврата из синхронного диалога, строки тоже.
    unsafe {
        MessageBoxW(
            Some(HWND(owner.hwnd() as _)),
            &text,
            w!("Смена прокси — Axiom"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) == IDYES
    }
}

/// Что выбирать.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// Папку.
    Folder,
    /// Существующий файл CSV.
    OpenCsv,
    /// Куда сохранить файл CSV.
    SaveCsv,
}

/// Окно выбора поверх окна браузера `owner`. `start` — с какой папки начать,
/// `name` — имя файла по умолчанию (для сохранения). `None` — человек закрыл окно.
#[cfg(windows)]
pub fn pick(
    owner: &tao::window::Window,
    what: Pick,
    title: &str,
    start: Option<&Path>,
    name: Option<&str>,
) -> Option<PathBuf> {
    use tao::platform::windows::WindowExtWindows;
    use windows::{
        Win32::{
            Foundation::HWND,
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
                FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog, IFileDialog,
                IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
        },
        core::{HSTRING, w},
    };

    let hwnd = HWND(owner.hwnd() as *mut _);
    // SAFETY: COM на главном потоке уже открыт (STA, WebView2); вызовы живых объектов,
    // строки живут до конца вызовов, PWSTR результата освобождаем CoTaskMemFree.
    unsafe {
        let dialog: IFileDialog = match what {
            Pick::SaveCsv => CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?,
            _ => CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?,
        };
        let mut options = dialog.GetOptions().ok()? | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
        match what {
            Pick::Folder => options |= FOS_PICKFOLDERS,
            Pick::SaveCsv => options |= FOS_OVERWRITEPROMPT,
            Pick::OpenCsv => {}
        }
        dialog.SetOptions(options).ok()?;
        let _ = dialog.SetTitle(&HSTRING::from(title));
        if what != Pick::Folder {
            let filters = [
                COMDLG_FILTERSPEC {
                    pszName: w!("Файлы CSV"),
                    pszSpec: w!("*.csv"),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("Все файлы"),
                    pszSpec: w!("*.*"),
                },
            ];
            let _ = dialog.SetFileTypes(&filters);
            let _ = dialog.SetDefaultExtension(w!("csv"));
        }
        if let Some(name) = name {
            let _ = dialog.SetFileName(&HSTRING::from(name));
        }
        if let Some(dir) = start.filter(|d| d.is_dir())
            && let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                &HSTRING::from(dir.as_os_str()),
                None,
            )
        {
            let _ = dialog.SetFolder(&item);
        }
        // Отмена — ERROR_CANCELLED, как и любая ошибка: выбора нет.
        dialog.Show(Some(hwnd)).ok()?;
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(raw.0 as *const _));
        path.filter(|p| p.is_absolute())
    }
}

/// Linux: GTK FileChooser поверх окна браузера.
#[cfg(target_os = "linux")]
pub fn pick(
    owner: &tao::window::Window,
    what: Pick,
    title: &str,
    start: Option<&Path>,
    name: Option<&str>,
) -> Option<PathBuf> {
    use gtk::prelude::*;
    use tao::platform::unix::WindowExtUnix;

    let action = match what {
        Pick::Folder => gtk::FileChooserAction::SelectFolder,
        Pick::OpenCsv => gtk::FileChooserAction::Open,
        Pick::SaveCsv => gtk::FileChooserAction::Save,
    };
    let accept = match what {
        Pick::Folder => "Выбрать",
        Pick::OpenCsv => "Открыть",
        Pick::SaveCsv => "Сохранить",
    };
    let dialog = gtk::FileChooserDialog::with_buttons(
        Some(title),
        Some(owner.gtk_window()),
        action,
        &[
            ("Отмена", gtk::ResponseType::Cancel),
            (accept, gtk::ResponseType::Accept),
        ],
    );
    dialog.set_modal(true);
    dialog.set_do_overwrite_confirmation(true);
    if what != Pick::Folder {
        let csv = gtk::FileFilter::new();
        csv.set_name(Some("Файлы CSV"));
        csv.add_pattern("*.csv");
        csv.add_pattern("*.CSV");
        dialog.add_filter(csv);
        let all = gtk::FileFilter::new();
        all.set_name(Some("Все файлы"));
        all.add_pattern("*");
        dialog.add_filter(all);
    }
    if let Some(dir) = start.filter(|d| d.is_dir()) {
        let _ = dialog.set_current_folder(dir);
    }
    if let Some(name) = name {
        dialog.set_current_name(name);
    }
    let picked = (dialog.run() == gtk::ResponseType::Accept)
        .then(|| dialog.filename())
        .flatten();
    dialog.close();
    picked.filter(|p| p.is_absolute())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn pick(
    _owner: &tao::window::Window,
    _what: Pick,
    _title: &str,
    _start: Option<&Path>,
    _name: Option<&str>,
) -> Option<PathBuf> {
    None
}
