//! Своя картинка фона окна («Внешний вид → Фон окна → Картинка»).
//!
//! Файл выбирают в настройках. Интерфейс сам уменьшает его до размера экрана и
//! пересжимает в JPEG — место съёмки, камера и прочие метаданные снимка при этом
//! теряются — и присылает кусками в base64 (`wallpaper_chunk`), а затем
//! `wallpaper_commit`. Картинка лежит в профиле (`wallpaper.jpg`) и отдаётся
//! только webview интерфейса по его протоколу; в сеть она не уходит.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Готовая картинка в профиле и адрес, по которому её берёт интерфейс.
const FILE: &str = "wallpaper.jpg";
/// Картинка, которая ещё приходит кусками.
const PART: &str = "wallpaper.part";
/// Больше не принимаем: интерфейс присылает картинку не крупнее 4K.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Сколько байт картинки приходит одним сообщением (в base64 — на треть больше).
pub const MAX_CHUNK: usize = 96 * 1024;

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Папка профиля — при запуске.
pub fn start(root: &Path) {
    let _ = ROOT.set(root.to_path_buf());
}

/// Почему картинка не принята — текст для человека.
const BROKEN: &str = "Картинка не сохранилась";
const TOO_BIG: &str = "Картинка слишком большая";

/// Кусок новой картинки: `offset` — сколько байт уже пришло. Ответ — сколько
/// байт теперь на диске.
pub fn write_chunk(offset: u64, data: &str) -> Result<u64, &'static str> {
    let root = ROOT.get().ok_or(BROKEN)?;
    let path = root.join(PART);
    let result = append(&path, offset, data);
    if result.is_err() {
        let _ = fs::remove_file(&path);
    }
    result
}

fn append(path: &Path, offset: u64, data: &str) -> Result<u64, &'static str> {
    let bytes = crate::reports::base64(data).ok_or(BROKEN)?;
    if offset == 0 {
        if !bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Err(BROKEN);
        }
    } else if fs::metadata(path).map(|m| m.len()).ok() != Some(offset) {
        return Err(BROKEN);
    }
    let size = offset + bytes.len() as u64;
    if size > MAX_BYTES {
        return Err(TOO_BIG);
    }
    let file = if offset == 0 {
        fs::File::create(path)
    } else {
        fs::OpenOptions::new().append(true).open(path)
    };
    file.and_then(|mut f| f.write_all(&bytes))
        .map_err(|_| BROKEN)?;
    Ok(size)
}

/// Все куски пришли: картинка заменяет прежнюю.
pub fn commit() -> Result<(), &'static str> {
    let root = ROOT.get().ok_or(BROKEN)?;
    let part = root.join(PART);
    let whole = fs::read(&part)
        .ok()
        .is_some_and(|b| b.starts_with(&[0xFF, 0xD8, 0xFF]) && b.ends_with(&[0xFF, 0xD9]));
    if !whole {
        let _ = fs::remove_file(&part);
        return Err(BROKEN);
    }
    fs::rename(&part, root.join(FILE)).map_err(|_| {
        let _ = fs::remove_file(&part);
        BROKEN
    })
}

/// Картинку убрали: файл из профиля удаляется.
pub fn clear() {
    if let Some(root) = ROOT.get() {
        let _ = fs::remove_file(root.join(PART));
        let _ = fs::remove_file(root.join(FILE));
    }
}

/// Картинка для интерфейса: `wallpaper.jpg` (с `?v=…` в адресе — чтобы новая
/// не бралась из кэша).
pub fn serve(path: &str) -> Option<(&'static str, Vec<u8>)> {
    if path.strip_prefix('/')? != FILE {
        return None;
    }
    let bytes = fs::read(ROOT.get()?.join(FILE)).ok()?;
    Some(("image/jpeg", bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(bytes: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in bytes.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for k in 0..=c.len() {
                out.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            }
        }
        out
    }

    #[test]
    fn chunks_commit_serve_clear() {
        let dir = std::env::temp_dir().join(format!("axiom-wallpaper-{}", std::process::id()));
        fs::create_dir_all(&dir).ok();
        start(&dir);
        let root = ROOT.get().cloned().unwrap_or_default();
        // Не JPEG — не принимается.
        assert!(write_chunk(0, &b64(b"\x89PNG\r\n")).is_err());
        let head = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2];
        let tail = [3, 4, 0xFF, 0xD9];
        assert_eq!(write_chunk(0, &b64(&head)), Ok(6));
        // Кусок не с того места — картинка сбрасывается.
        assert!(write_chunk(3, &b64(&tail)).is_err());
        assert_eq!(write_chunk(0, &b64(&head)), Ok(6));
        assert_eq!(write_chunk(6, &b64(&tail)), Ok(10));
        assert_eq!(commit(), Ok(()));
        let served = serve("/wallpaper.jpg").map(|(mime, b)| (mime, b.len()));
        assert_eq!(served, Some(("image/jpeg", 10)));
        assert!(serve("/wallpaper.part").is_none());
        assert!(serve("/../wallpaper.jpg").is_none());
        // Оборванная картинка (без конца JPEG) не заменяет готовую.
        assert_eq!(write_chunk(0, &b64(&head)), Ok(6));
        assert!(commit().is_err());
        assert!(serve("/wallpaper.jpg").is_some());
        clear();
        assert!(serve("/wallpaper.jpg").is_none());
        let _ = fs::remove_dir_all(root);
    }
}
