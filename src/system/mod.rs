//! Установка в систему и браузер по умолчанию.
//!
//! Windows: копия exe в профиль, ярлык в «Пуске» и регистрация в HKCU — права
//! администратора не нужны. Сделать браузер основным Windows разрешает только
//! пользователю, поэтому открываем нужную страницу параметров.
//!
//! Linux: Axiom ставится пакетом (.deb, pacman), а основным браузером
//! становится через `xdg-settings`.

pub mod clipboard;
pub mod dialog;
pub mod gpu;
pub mod handoff;
pub mod leftover;
#[cfg(target_os = "linux")]
mod linux;
pub mod memory;
#[cfg(windows)]
pub mod mixer;
#[cfg(windows)]
mod refresh;
#[cfg(windows)]
pub mod webview2;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::strip_web_mark;

use std::path::PathBuf;

use serde::Serialize;

/// Этот процесс стал главным окном профиля: отмечаем версию в профиле
/// и в фоне подтягиваем устаревшую установленную копию (Windows).
/// Возвращает прежнюю версию, если Axiom с неё обновился.
pub fn started(paths: &crate::storage::Paths) -> Option<crate::update::Version> {
    let before = handoff::record(paths);
    #[cfg(windows)]
    refresh::spawn();
    before
}

/// Что интерфейс показывает в разделе «Система» и на экране приветствия.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub platform: &'static str,
    pub installed: bool,
    pub default_browser: bool,
    /// Браузеры, из которых можно перенести закладки и историю.
    pub browsers: Vec<crate::storage::import::Found>,
    /// Можно ли установить из самого приложения (на Linux — через пакетный менеджер).
    pub can_install: bool,
    pub version: &'static str,
    /// Что увидят сайты с каждым пресетом User-Agent (`default` — строка движка).
    pub agents: Vec<(crate::tabs::identity::Agent, String)>,
}

pub fn status() -> Status {
    Status {
        platform: std::env::consts::OS,
        installed: is_installed(),
        default_browser: is_default_browser(),
        browsers: crate::storage::import::detect(),
        can_install: cfg!(windows),
        version: crate::update::current_string(),
        agents: crate::tabs::identity::presets(),
    }
}

/// `%LOCALAPPDATA%\Programs\Axiom\axiom.exe`
#[cfg_attr(not(windows), allow(dead_code))]
pub fn install_path() -> Option<PathBuf> {
    let base = directories::BaseDirs::new()?;
    Some(
        base.data_local_dir()
            .join("Programs")
            .join("Axiom")
            .join("axiom.exe"),
    )
}

#[cfg(windows)]
pub fn is_installed() -> bool {
    let (Ok(current), Some(target)) = (std::env::current_exe(), install_path()) else {
        return false;
    };
    same_file(&current, &target)
}

/// На Linux «установлен» — значит лежит там, куда его кладёт пакет.
#[cfg(not(windows))]
pub fn is_installed() -> bool {
    std::env::current_exe().is_ok_and(|p| p.starts_with("/usr") || p.starts_with("/opt"))
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(windows)]
pub use self::windows::{install, is_default_browser, uninstall};

/// Делает Axiom браузером по умолчанию. `Ok(true)` — готово сразу,
/// `Ok(false)` — открыты системные параметры, выбор за пользователем.
#[cfg(windows)]
pub fn make_default() -> anyhow::Result<bool> {
    self::windows::open_default_apps()?;
    Ok(false)
}

#[cfg(target_os = "linux")]
pub use self::linux::{is_default_browser, make_default};

#[cfg(not(windows))]
pub fn install() -> anyhow::Result<PathBuf> {
    anyhow::bail!("на этой системе Axiom ставится через пакетный менеджер")
}

#[cfg(not(windows))]
pub fn uninstall() -> anyhow::Result<()> {
    anyhow::bail!("на этой системе Axiom удаляется через пакетный менеджер")
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn is_default_browser() -> bool {
    false
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn make_default() -> anyhow::Result<bool> {
    anyhow::bail!("выберите Axiom браузером по умолчанию в настройках системы")
}
