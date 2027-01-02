use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

pub const MAIN: &str = "Основной";
fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= 40
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
}
fn base() -> io::Result<PathBuf> {
    let dir =
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("Нет LOCALAPPDATA"))?;
    Ok(PathBuf::from(dir).join("AxiomProfiles"))
}
fn list(root: &Path) -> io::Result<Vec<String>> {
    let mut names = vec![MAIN.to_owned()];
    if !root.exists() {
        return Ok(names);
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let filename = entry.file_name();
        if let Some(name) = filename
            .to_str()
            .and_then(|s| s.strip_prefix("P-"))
            .filter(|s| valid(s) && s.to_lowercase() != MAIN.to_lowercase())
        {
            names.push(name.to_owned());
        }
    }
    names[1..].sort();
    Ok(names)
}
pub fn state(current: &Path) -> io::Result<(Vec<String>, String)> {
    let root = base()?;
    let names = list(&root)?;
    let active = names
        .iter()
        .skip(1)
        .find(|n| root.join(format!("P-{n}")) == current)
        .cloned()
        .unwrap_or_else(|| {
            if std::env::var_os("AXIOM_PROFILE").is_some() {
                "Внешний профиль".into()
            } else {
                MAIN.into()
            }
        });
    Ok((names, active))
}
pub fn launch(current: &Path, name: &str, create: bool) -> io::Result<()> {
    if !valid(name) {
        return Err(io::Error::other(
            "Введите от 1 до 40 букв, цифр, пробелов, дефисов или подчёркиваний",
        ));
    }
    let (names, active) = state(current)?;
    let found = names
        .iter()
        .find(|n| n.to_lowercase() == name.to_lowercase());
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.env_remove("AXIOM_PROFILE");
    if create {
        if found.is_some() {
            return Err(io::Error::other("Профиль с таким именем уже есть"));
        }
        let root = base()?;
        std::fs::create_dir_all(&root)?;
        let dir = root.join(format!("P-{name}"));
        std::fs::create_dir(&dir)?;
        cmd.env("AXIOM_PROFILE", dir);
    } else {
        let selected = found.ok_or_else(|| io::Error::other("Профиль не найден"))?;
        if selected == &active {
            return Err(io::Error::other("Этот профиль уже открыт здесь"));
        }
        if selected != MAIN {
            cmd.env("AXIOM_PROFILE", base()?.join(format!("P-{selected}")));
        }
    }
    cmd.spawn()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert!(valid("Моя работа-2"));
        for bad in ["", "..", " x", "x ", "a/b", "a\\b", "C:", "a\n", "<b>"] {
            assert!(!valid(bad));
        }
        assert!(!valid(&"я".repeat(41)));
    }
    #[test]
    fn folders() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("axiom-test-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        for n in ["P-Работа", "Other", "P-основной"] {
            std::fs::create_dir(root.join(n))?;
        }
        assert_eq!(list(&root)?, vec![MAIN, "Работа"]);
        for n in ["P-Работа", "Other", "P-основной"] {
            std::fs::remove_dir(root.join(n))?;
        }
        std::fs::remove_dir(root)
    }
}
