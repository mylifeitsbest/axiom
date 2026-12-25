//! Пароли прямо из профиля браузера на Chromium (Chrome, Edge, Brave, Opera, Vivaldi,
//! Chromium) и из прежних версий Axiom, которые сохраняли пароли средствами WebView2.
//!
//! Chromium шифрует каждый пароль AES-256-GCM ключом из файла `Local State`, а сам
//! ключ — DPAPI учётной записи Windows (пароли `v10`): его открывает любая программа
//! этого пользователя, так переносят пароли Edge, Firefox и Opera. Chrome и Edge
//! шифруют пароли ещё и ключом, который выдаёт только служба самого браузера
//! (app-bound encryption, `v20` и подобные): эту защиту мы не обходим — такие пароли
//! только считаем, а перенести их можно файлом CSV из самого браузера. Firefox и
//! Яндекс Браузер — тоже только файлом.
//!
//! Базы браузера открываются только на чтение и без блокировок (`immutable`): браузер
//! может быть запущен, а его файлы мы не меняем и никуда не копируем.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use anyhow::{Result, anyhow};
use serde::Serialize;

use super::{normalize_origin, transfer::Login};
use crate::storage::import::{self, Browser};

/// Откуда переносить пароли.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Пароли, которые прежние версии Axiom сохраняли в профиле WebView2.
    Axiom,
    Browser(Browser),
}

impl Source {
    /// `axiom` или номер браузера, как его знает интерфейс (`chrome`, `opera_gx`…).
    pub fn parse(id: &str) -> Option<Self> {
        if id == "axiom" {
            return Some(Self::Axiom);
        }
        serde_json::from_value(serde_json::Value::String(id.to_owned()))
            .ok()
            .map(Self::Browser)
    }
}

/// Откуда можно перенести пароли — для интерфейса.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SourceInfo {
    pub id: String,
    pub name: &'static str,
    /// Для фраз «из …».
    pub from: &'static str,
    /// Сколько паролей Axiom прочитает сам; 0 — только файлом из браузера.
    pub direct: usize,
    /// Сколько паролей браузер защитил своим ключом: их переносят файлом.
    pub locked: usize,
    /// Сколько из читаемых (`direct`) ещё нет в хранилище — по сайту и логину.
    pub fresh: usize,
}

/// Прочитанные пароли и сколько осталось только у браузера.
pub(super) struct Read {
    pub logins: Vec<Login>,
    pub locked: usize,
}

/// Больше записей из одного браузера не читаем: в хранилище всё равно не больше 10 000.
const MAX_ROWS: usize = 20_000;
/// Больше профилей в папке браузера не смотрим.
const MAX_PROFILES: usize = 64;
/// Базы паролей профиля: обычная и «в аккаунте Google» (Chrome без синхронизации).
const LOGIN_FILES: [&str; 2] = ["Login Data", "Login Data For Account"];

/// Сколько паролей в источнике.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counted {
    direct: usize,
    locked: usize,
    fresh: usize,
}

/// Браузеры этого компьютера и прежний Axiom, если он сохранял пароли. `saved` —
/// сайты и логины, которые уже есть в хранилище. Пароли здесь не расшифровываются —
/// только считаются.
pub fn sources(profile_root: &Path, saved: &HashSet<(String, String)>) -> Vec<SourceInfo> {
    let mut list = Vec::new();
    if let Some(counted) = count(&axiom_root(profile_root), true, saved)
        && counted.direct + counted.locked > 0
    {
        list.push(SourceInfo {
            id: "axiom".into(),
            name: "Axiom",
            from: "прежних версий Axiom",
            direct: counted.direct,
            locked: counted.locked,
            fresh: counted.fresh,
        });
    }
    for found in import::detect() {
        let counted = import::chromium_root(found.id)
            .and_then(|root| count(&root, false, saved))
            .unwrap_or_default();
        list.push(SourceInfo {
            id: serde_json::to_value(found.id)
                .ok()
                .and_then(|id| id.as_str().map(str::to_owned))
                .unwrap_or_default(),
            name: found.name,
            from: found.from,
            direct: counted.direct,
            locked: counted.locked,
            fresh: counted.fresh,
        });
    }
    list
}

/// Пароли источника, расшифрованные там, где это позволяет браузер.
pub(super) fn read(source: Source, profile_root: &Path) -> Result<Read> {
    let (root, own) = match source {
        Source::Axiom => (axiom_root(profile_root), true),
        Source::Browser(browser) => (
            import::chromium_root(browser).ok_or_else(|| {
                anyhow!(
                    "Пароли {} Axiom сам не читает — перенесите их файлом CSV",
                    browser.from()
                )
            })?,
            false,
        ),
    };
    read_root(&root, own)
}

/// Профиль WebView2 вкладок прежних версий Axiom.
fn axiom_root(profile_root: &Path) -> PathBuf {
    profile_root.join("webview").join("EBWebView")
}

/// Папки профилей с базами паролей. У старой Opera профиль — сама папка данных.
/// `own` — профиль WebView2 Axiom: только профиль вкладок `Default`.
fn profiles(root: &Path, own: bool) -> Vec<PathBuf> {
    let has_logins = |dir: &Path| LOGIN_FILES.iter().any(|file| dir.join(file).is_file());
    if own {
        let dir = root.join("Default");
        return if has_logins(&dir) {
            vec![dir]
        } else {
            Vec::new()
        };
    }
    let mut dirs = Vec::new();
    if has_logins(root) {
        dirs.push(root.to_path_buf());
    }
    if let Ok(items) = std::fs::read_dir(root) {
        for item in items.flatten() {
            let name = item.file_name();
            let skip = ["System Profile", "Guest Profile"]
                .iter()
                .any(|other| name == *other);
            let dir = item.path();
            if !skip && item.file_type().is_ok_and(|kind| kind.is_dir()) && has_logins(&dir) {
                dirs.push(dir);
            }
            if dirs.len() >= MAX_PROFILES {
                break;
            }
        }
    }
    dirs.sort();
    dirs
}

/// Сколько паролей прочитаем сами, сколько из них новых для хранилища и сколько
/// защищено браузером. Без расшифровки: по метке версии в начале каждого пароля.
/// `None` — баз паролей нет.
fn count(root: &Path, own: bool, saved: &HashSet<(String, String)>) -> Option<Counted> {
    let profiles = profiles(root, own);
    if profiles.is_empty() {
        return None;
    }
    let mut counted = Counted::default();
    let mut seen = HashSet::new();
    for dir in profiles {
        for file in LOGIN_FILES {
            let Ok(rows) = query(&dir.join(file)) else {
                continue;
            };
            for row in rows {
                if !readable(&row.blob) {
                    counted.locked += 1;
                    continue;
                }
                counted.direct += 1;
                let key = (
                    normalize_origin(&row.address).unwrap_or_default(),
                    row.username.clone(),
                );
                if !saved.contains(&key) && seen.insert(key) {
                    counted.fresh += 1;
                }
            }
        }
    }
    Some(counted)
}

/// Пароль, который можно расшифровать ключом из `Local State` или самим DPAPI.
/// На Linux Chromium хранит ключ в связке ключей системы — его мы не читаем.
fn readable(blob: &[u8]) -> bool {
    cfg!(windows)
        && match version(blob) {
            Some(tag) => matches!(&tag, b"v10" | b"v11"),
            None => !blob.is_empty(),
        }
}

/// Метка версии шифрования: буква и две цифры (`v10`, `v20`, `a10`…).
fn version(blob: &[u8]) -> Option<[u8; 3]> {
    let tag: [u8; 3] = blob.get(..3)?.try_into().ok()?;
    (tag[0].is_ascii_lowercase() && tag[1].is_ascii_digit() && tag[2].is_ascii_digit())
        .then_some(tag)
}

/// Строка базы: сайт, логин и зашифрованный пароль (затирается при сбросе).
struct Row {
    address: String,
    username: String,
    blob: zeroize::Zeroizing<Vec<u8>>,
}

/// Логины из одной базы.
fn query(path: &Path) -> Result<Vec<Row>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let uri = url::Url::from_file_path(path)
        .map_err(|()| anyhow!("Не удалось открыть пароли браузера: необычный путь"))?;
    let connection = rusqlite::Connection::open_with_flags(
        format!("{uri}?immutable=1"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            | rusqlite::OpenFlags::SQLITE_OPEN_URI
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut statement = connection.prepare(
        "SELECT origin_url, username_value, password_value FROM logins \
         WHERE blacklisted_by_user = 0 AND length(password_value) > 0",
    )?;
    let mut rows = statement.query([])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        if result.len() >= MAX_ROWS {
            break;
        }
        result.push(Row {
            address: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
            username: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            blob: zeroize::Zeroizing::new(row.get::<_, Vec<u8>>(2)?),
        });
    }
    Ok(result)
}

#[cfg(windows)]
fn read_root(root: &Path, own: bool) -> Result<Read> {
    let profiles = profiles(root, own);
    if profiles.is_empty() {
        anyhow::bail!("Сохранённых паролей не нашлось");
    }
    let key = windows::master_key(root);
    let mut read = Read {
        logins: Vec::new(),
        locked: 0,
    };
    let mut opened = false;
    for dir in profiles {
        for file in LOGIN_FILES {
            let rows = match query(&dir.join(file)) {
                Ok(rows) => rows,
                Err(err) => {
                    eprintln!("пароли: {} не прочитан: {err:#}", dir.join(file).display());
                    continue;
                }
            };
            opened = true;
            for row in rows {
                match windows::decrypt(key.as_deref(), &row.blob) {
                    Some(password) => read.logins.push(Login {
                        address: row.address.clone(),
                        username: row.username.clone(),
                        password: password.to_string(),
                        note: None,
                    }),
                    None => read.locked += 1,
                }
                if read.logins.len() >= MAX_ROWS {
                    return Ok(read);
                }
            }
        }
    }
    if !opened {
        anyhow::bail!("Не удалось открыть пароли браузера. Закройте его и повторите");
    }
    Ok(read)
}

#[cfg(not(windows))]
fn read_root(_root: &Path, _own: bool) -> Result<Read> {
    anyhow::bail!("Здесь пароли браузера переносятся файлом CSV")
}

#[cfg(windows)]
pub(super) mod windows {
    //! Ключ из `Local State` (DPAPI) и расшифровка паролей `v10`.

    use std::{ffi::c_void, path::Path, ptr};

    use aes_gcm::{
        Aes256Gcm, Nonce,
        aead::{Aead, KeyInit},
    };
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use zeroize::{Zeroize, Zeroizing};

    #[repr(C)]
    struct Blob {
        len: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *const c_void,
            prompt: *const c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    /// Окна с вопросами DPAPI не показывает: не открылось — значит, не открылось.
    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    /// Данные, защищённые DPAPI учётной записи Windows этого пользователя.
    pub(in crate::storage::passwords) fn unprotect(data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        let input = Blob {
            len: u32::try_from(data.len()).ok()?,
            data: data.as_ptr().cast_mut(),
        };
        let mut output = Blob {
            len: 0,
            data: ptr::null_mut(),
        };
        // SAFETY: входной буфер живёт до конца вызова и DPAPI его не меняет; выход
        // выделяет сама функция, его освобождает LocalFree ниже.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.data.is_null() {
            return None;
        }
        // SAFETY: DPAPI вернул буфер `output.len` байт; он наш до LocalFree.
        let bytes = unsafe { std::slice::from_raw_parts_mut(output.data, output.len as usize) };
        let copy = Zeroizing::new(bytes.to_vec());
        bytes.zeroize();
        // SAFETY: буфер выделен DPAPI через LocalAlloc и больше не используется.
        unsafe { LocalFree(output.data.cast()) };
        Some(copy)
    }

    /// Ключ паролей браузера: `os_crypt.encrypted_key` из `Local State`.
    pub(super) fn master_key(root: &Path) -> Option<Zeroizing<[u8; 32]>> {
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("Local State")).ok()?).ok()?;
        let encoded = state.pointer("/os_crypt/encrypted_key")?.as_str()?;
        let wrapped = STANDARD.decode(encoded).ok()?;
        let key = unprotect(wrapped.strip_prefix(b"DPAPI")?)?;
        Some(Zeroizing::new(key.as_slice().try_into().ok()?))
    }

    /// Пароль `v10`/`v11` (AES-256-GCM ключом браузера) или старый, до Chrome 80
    /// (сам DPAPI). `None` — защищён ключом браузера или не расшифровался.
    pub(super) fn decrypt(key: Option<&[u8; 32]>, blob: &[u8]) -> Option<Zeroizing<String>> {
        let plain = match super::version(blob) {
            Some(tag) if matches!(&tag, b"v10" | b"v11") => {
                let cipher = Aes256Gcm::new_from_slice(key?).ok()?;
                let nonce = blob.get(3..15)?;
                let data = blob.get(15..)?;
                Zeroizing::new(cipher.decrypt(Nonce::from_slice(nonce), data).ok()?)
            }
            Some(_) => return None,
            None => unprotect(blob)?,
        };
        let text = std::str::from_utf8(&plain).ok()?;
        Some(Zeroizing::new(text.to_owned()))
    }

    pub(in crate::storage::passwords) fn protect(data: &[u8]) -> Option<Vec<u8>> {
        #[link(name = "crypt32")]
        unsafe extern "system" {
            fn CryptProtectData(
                input: *const Blob,
                description: *const u16,
                entropy: *const Blob,
                reserved: *const c_void,
                prompt: *const c_void,
                flags: u32,
                output: *mut Blob,
            ) -> i32;
        }
        let input = Blob {
            len: u32::try_from(data.len()).ok()?,
            data: data.as_ptr().cast_mut(),
        };
        let mut output = Blob {
            len: 0,
            data: ptr::null_mut(),
        };
        // SAFETY: как у CryptUnprotectData выше.
        let ok = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.data.is_null() {
            return None;
        }
        // SAFETY: как у CryptUnprotectData выше.
        let bytes =
            unsafe { std::slice::from_raw_parts(output.data, output.len as usize) }.to_vec();
        // SAFETY: буфер выделен DPAPI.
        unsafe { LocalFree(output.data.cast()) };
        Some(bytes)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn sources_are_parsed_by_interface_ids() {
        assert_eq!(Source::parse("axiom"), Some(Source::Axiom));
        assert_eq!(
            Source::parse("opera_gx"),
            Some(Source::Browser(Browser::OperaGx))
        );
        assert_eq!(Source::parse("netscape"), None);
    }

    #[test]
    fn version_tags_are_told_apart() {
        assert_eq!(version(b"v10abc"), Some(*b"v10"));
        assert_eq!(version(b"a10abc"), Some(*b"a10"));
        assert_eq!(version(b"\x01\x00\x00\x00"), None);
        assert_eq!(version(b"v1"), None);
        assert!(!readable(b"v20whatever"));
        assert!(!readable(b"a10whatever"));
        assert_eq!(readable(b"v10whatever"), cfg!(windows));
    }

    /// Профиль «браузера», собранный как у Chromium: `Local State` с ключом под DPAPI
    /// и `Login Data` с паролями всех видов.
    #[cfg(windows)]
    #[test]
    fn chromium_profile_is_read_and_protected_passwords_are_counted() {
        use aes_gcm::{
            Aes256Gcm, Nonce,
            aead::{Aead, KeyInit},
        };
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let root = tempfile::tempdir().unwrap();
        let key = [7_u8; 32];
        let mut wrapped = b"DPAPI".to_vec();
        wrapped.extend(windows::protect(&key).unwrap());
        std::fs::write(
            root.path().join("Local State"),
            serde_json::json!({ "os_crypt": { "encrypted_key": STANDARD.encode(wrapped) } })
                .to_string(),
        )
        .unwrap();
        let profile = root.path().join("Profile 1");
        std::fs::create_dir(&profile).unwrap();
        let db = rusqlite::Connection::open(profile.join("Login Data")).unwrap();
        db.execute_batch(
            "CREATE TABLE logins (origin_url TEXT, username_value TEXT, \
             password_value BLOB, blacklisted_by_user INTEGER)",
        )
        .unwrap();
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let nonce = [3_u8; 12];
        let mut v10 = b"v10".to_vec();
        v10.extend(nonce);
        v10.extend(
            cipher
                .encrypt(Nonce::from_slice(&nonce), "пароль-1".as_bytes())
                .unwrap(),
        );
        let old = windows::protect(b"old-secret").unwrap();
        let rows: [(&str, &str, &[u8], i64); 5] = [
            ("https://a.example/login", "alice", &v10, 0),
            ("https://b.example/", "bob", &old, 0),
            (
                "https://c.example/",
                "carol",
                b"v20sealed-by-the-browser",
                0,
            ),
            ("https://never.example/", "", b"", 1),
            ("https://d.example/", "dave", b"v10broken", 0),
        ];
        for (origin, user, blob, never) in rows {
            db.execute(
                "INSERT INTO logins VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![origin, user, blob, never],
            )
            .unwrap();
        }
        drop(db);

        let none = HashSet::new();
        let counted = count(root.path(), false, &none);
        assert_eq!(
            counted,
            Some(Counted {
                direct: 3,
                locked: 1,
                fresh: 3
            })
        );
        // Уже сохранённое в хранилище новым не считается.
        let saved = HashSet::from([("https://a.example".to_owned(), "alice".to_owned())]);
        assert_eq!(count(root.path(), false, &saved).map(|c| c.fresh), Some(2));
        let read = read_root(root.path(), false).unwrap();
        let got: Vec<(String, String, String)> = read
            .logins
            .iter()
            .map(|login| {
                (
                    login.address.clone(),
                    login.username.clone(),
                    login.password.clone(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (
                    "https://a.example/login".to_owned(),
                    "alice".to_owned(),
                    "пароль-1".to_owned()
                ),
                (
                    "https://b.example/".to_owned(),
                    "bob".to_owned(),
                    "old-secret".to_owned()
                ),
            ]
        );
        // v20 и испорченный v10 — только у браузера.
        assert_eq!(read.locked, 2);
        // Профиль Axiom — только `Default`.
        assert_eq!(count(root.path(), true, &none), None);
    }
}
