//! Регистрация в Windows по схеме «Registered Applications»:
//! <https://learn.microsoft.com/windows/win32/shell/default-programs>

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow};
use windows_registry::CURRENT_USER;

use super::{install_path, same_file};

const APP: &str = "Axiom";
const URL_PROGID: &str = "AxiomURL";
const HTML_PROGID: &str = "AxiomHTML";
const CLIENT_KEY: &str = r"Software\Clients\StartMenuInternet\Axiom";

/// Копирует себя в `%LOCALAPPDATA%\Programs\Axiom`, создаёт ярлык и регистрирует браузер.
pub fn install() -> Result<PathBuf> {
    let current = std::env::current_exe().context("не найден путь к axiom.exe")?;
    let target = install_path().ok_or_else(|| anyhow!("не найдена папка LOCALAPPDATA"))?;
    if !same_file(&current, &target) {
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir).context("не удалось создать папку установки")?;
        }
        fs::copy(&current, &target).context(
            "не удалось скопировать axiom.exe — закройте установленную копию и повторите",
        )?;
    }
    // fs::copy (CopyFileExW) переносит и потоки NTFS, с ними — метку «скачано из
    // интернета» (Zone.Identifier) с файла из «Загрузок». С ней Windows на каждом
    // запуске установленной копии спрашивала «Не удаётся проверить издателя».
    // Снимаем и тогда, когда «Установить» нажали в уже установленной копии.
    strip_web_mark(&target);
    reregister(&target)?;
    Ok(target)
}

/// Снимает с файла метку «скачано из интернета» (поток `Zone.Identifier`, Mark of the
/// Web). Метки нет — ничего не делает. Только для файлов, которые Axiom сам положил
/// в свою папку: установленной копии и её обновления.
pub fn strip_web_mark(path: &Path) {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    match fs::remove_file(&stream) {
        Ok(()) => eprintln!("снята метка «из интернета»: {}", path.display()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => eprintln!(
            "не удалось снять метку «из интернета» с {}: {err}",
            path.display()
        ),
    }
}

/// Регистрация и ярлык для установленного exe.
pub fn reregister(exe: &Path) -> Result<()> {
    register(exe)?;
    shortcut(exe)
}

/// Ссылки открывает именно этот exe (после `--uninstall` регистрации нет).
pub fn is_registered(exe: &Path) -> bool {
    let quoted = format!("\"{}\"", exe.display()).to_lowercase();
    CURRENT_USER
        .open(format!(r"Software\Classes\{URL_PROGID}\shell\open\command"))
        .and_then(|key| key.get_string(""))
        .is_ok_and(|command| command.to_lowercase().starts_with(&quoted))
}

fn register(exe: &std::path::Path) -> Result<()> {
    let exe = exe.display().to_string();
    let icon = format!("\"{exe}\",0");
    let open_url = format!("\"{exe}\" \"%1\"");

    for (progid, name) in [
        (URL_PROGID, "Axiom URL"),
        (HTML_PROGID, "Axiom HTML Document"),
    ] {
        let key = CURRENT_USER.create(format!(r"Software\Classes\{progid}"))?;
        key.set_string("", name)?;
        if progid == URL_PROGID {
            key.set_string("URL Protocol", "")?;
        }
        key.create("DefaultIcon")?.set_string("", &icon)?;
        key.create(r"shell\open\command")?
            .set_string("", &open_url)?;
        let app = key.create("Application")?;
        app.set_string("ApplicationName", APP)?;
        app.set_string("ApplicationIcon", &icon)?;
    }

    let client = CURRENT_USER.create(CLIENT_KEY)?;
    client.set_string("", APP)?;
    client.create("DefaultIcon")?.set_string("", &icon)?;
    client
        .create(r"shell\open\command")?
        .set_string("", format!("\"{exe}\""))?;

    let caps = client.create("Capabilities")?;
    caps.set_string("ApplicationName", APP)?;
    caps.set_string("ApplicationIcon", &icon)?;
    caps.set_string(
        "ApplicationDescription",
        "Лёгкий браузер: минимум памяти, DuckDuckGo и Google AI Mode",
    )?;
    caps.create("StartMenu")?
        .set_string("StartMenuInternet", APP)?;
    let urls = caps.create("URLAssociations")?;
    urls.set_string("http", URL_PROGID)?;
    urls.set_string("https", URL_PROGID)?;
    let files = caps.create("FileAssociations")?;
    for ext in [".htm", ".html", ".shtml", ".xht", ".xhtml"] {
        files.set_string(ext, HTML_PROGID)?;
    }

    CURRENT_USER
        .create(r"Software\RegisteredApplications")?
        .set_string(APP, format!(r"{CLIENT_KEY}\Capabilities"))?;
    Ok(())
}

fn start_menu_link() -> Option<PathBuf> {
    let base = directories::BaseDirs::new()?;
    Some(
        base.data_dir()
            .join(r"Microsoft\Windows\Start Menu\Programs")
            .join("Axiom.lnk"),
    )
}

/// Ярлык в меню «Пуск» — системным IShellLinkW прямо в процессе. Раньше его делал
/// скрытый PowerShell, а «неподписанная программа сразу после запуска тихо зовёт
/// PowerShell» — ровно то, за что поведенческие антивирусы (Kaspersky PDM) считают
/// программу трояном.
fn shortcut(exe: &std::path::Path) -> Result<()> {
    let link = start_menu_link().ok_or_else(|| anyhow!("не найдена папка меню «Пуск»"))?;
    write_link(exe, &link)
}

/// Ярлык `link` на `exe` со значком из него.
fn write_link(exe: &Path, link: &Path) -> Result<()> {
    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IPersistFile,
            },
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{HSTRING, Interface},
    };

    if let Some(dir) = link.parent() {
        fs::create_dir_all(dir).context("не удалось создать папку меню «Пуск»")?;
    }
    // SAFETY: COM на этом потоке: инициализируем сами (S_OK/S_FALSE — потом
    // CoUninitialize); уже открыт в другом режиме — пользуемся им как есть.
    let inited = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    // SAFETY: обычные вызовы живых COM-объектов; строки живут до конца вызовов.
    let result = unsafe {
        (|| -> windows::core::Result<()> {
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(exe.as_os_str()))?;
            shell.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
            shell.SetDescription(&HSTRING::from(APP))?;
            if let Some(dir) = exe.parent() {
                shell.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
            }
            shell
                .cast::<IPersistFile>()?
                .Save(&HSTRING::from(link.as_os_str()), true)
        })()
    };
    if inited {
        // SAFETY: парный вызов к успешному CoInitializeEx выше.
        unsafe { CoUninitialize() };
    }
    result.map_err(|err| anyhow!("не удалось создать ярлык в меню «Пуск»: {err}"))
}

/// Убирает регистрацию и ярлык (`axiom.exe --uninstall`). Профиль не трогает.
pub fn uninstall() -> Result<()> {
    let _ = CURRENT_USER.remove_tree(CLIENT_KEY);
    let _ = CURRENT_USER.remove_tree(format!(r"Software\Classes\{URL_PROGID}"));
    let _ = CURRENT_USER.remove_tree(format!(r"Software\Classes\{HTML_PROGID}"));
    if let Ok(apps) = CURRENT_USER.create(r"Software\RegisteredApplications") {
        let _ = apps.remove_value(APP);
    }
    if let Some(link) = start_menu_link() {
        let _ = fs::remove_file(link);
    }
    Ok(())
}

/// Кому Windows на самом деле отдаёт https-ссылки. Ключи реестра не читаем: выбор
/// лежит в `UserChoice`, а в новых сборках Windows 11 — в `UserChoiceLatest`, ключи
/// расходятся, и какой из них сейчас в силе, знает только сама Windows.
pub fn is_default_browser() -> bool {
    const ASSOCSTR_PROGID: u32 = 20;
    crate::tabs::external::assoc_query("https", ASSOCSTR_PROGID)
        .is_some_and(|id| id.eq_ignore_ascii_case(URL_PROGID))
}

/// Открывает «Приложения по умолчанию» (на Windows 11 — сразу страницу Axiom).
/// Адрес отдаём самой Windows через `ShellExecute`, а не `explorer.exe`: Проводник
/// в Windows 11 26H2 не принимает `ms-settings:` с `?…` и открывает «Документы».
/// Может ждать, пока запустятся «Параметры», — звать не из потока окна.
pub fn open_default_apps() -> Result<()> {
    let uri = default_apps_uri(windows_build());
    if crate::tabs::external::shell_open(&uri) {
        Ok(())
    } else {
        Err(anyhow!("не удалось открыть параметры Windows"))
    }
}

/// Страницу одного приложения (`registeredAppUser` — имя из `RegisteredApplications`)
/// знает только Windows 11 (сборка 22000 и новее); Windows 10 — общий список.
fn default_apps_uri(build: Option<u32>) -> String {
    if build.is_some_and(|b| b >= 22_000) {
        format!("ms-settings:defaultapps?registeredAppUser={APP}")
    } else {
        "ms-settings:defaultapps".into()
    }
}

fn windows_build() -> Option<u32> {
    windows_registry::LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_string("CurrentBuild"))
        .ok()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_menu_link_is_written_in_process() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = std::env::current_exe()?;
        let link = dir.path().join("Programs").join("Axiom.lnk");
        write_link(&exe, &link)?;
        let bytes = fs::read(&link)?;
        // Заголовок .lnk: размер 0x4C и CLSID ShellLink.
        assert!(bytes.len() > 0x4C);
        assert_eq!(&bytes[..4], &[0x4C, 0, 0, 0]);
        Ok(())
    }

    #[test]
    fn web_mark_is_stripped() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("axiom.exe");
        fs::write(&file, b"exe")?;
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n")?;
        assert!(fs::metadata(&stream).is_ok());
        strip_web_mark(&file);
        assert!(fs::metadata(&stream).is_err());
        // Сам файл на месте, а снять метку ещё раз — не ошибка.
        assert_eq!(fs::read(&file)?, b"exe");
        strip_web_mark(&file);
        Ok(())
    }

    #[test]
    fn default_apps_page_by_build() {
        assert_eq!(
            default_apps_uri(Some(26_300)),
            "ms-settings:defaultapps?registeredAppUser=Axiom"
        );
        assert_eq!(
            default_apps_uri(Some(22_000)),
            "ms-settings:defaultapps?registeredAppUser=Axiom"
        );
        assert_eq!(default_apps_uri(Some(19_045)), "ms-settings:defaultapps");
        assert_eq!(default_apps_uri(None), "ms-settings:defaultapps");
    }
}
