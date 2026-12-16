//! Перенос паролей через CSV: экспорт контейнера и импорт из других браузеров
//! (Google, Chrome, Edge, Opera, Brave, Firefox, Bitwarden, Safari).

use std::{collections::HashMap, fs, io::Read, path::Path};

use anyhow::{Context, Result, bail};
use tempfile::NamedTempFile;
use url::Url;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{
    Entry, EntrySummary, MAX_ENTRIES, MAX_NOTE, MAX_PASSWORD, MAX_USERNAME, PasswordStore, VERSION,
    new_id, normalize_origin, now_secs,
};

/// Больше этого CSV не читаем: 10 000 записей — несколько мегабайт.
const MAX_CSV: u64 = 128 * 1024 * 1024;
/// Сколько пропущенных строк показать примером.
const EXAMPLES: usize = 5;

/// Итог импорта для человека: что добавилось, что пропущено и почему.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: usize,
    /// Тот же сайт, логин и пароль; в файле новая заметка — она и записана.
    pub updated: usize,
    /// Тот же сайт, логин и пароль уже сохранены.
    pub unchanged: usize,
    /// Тот же сайт и логин с другим паролем: сохранённая запись не тронута.
    pub conflicts: usize,
    /// Повторы сайта и логина внутри файла: в счёт идёт последняя строка.
    pub repeated: usize,
    pub skipped: usize,
    /// Первые пропущенные строки: номер строки таблицы (заголовок — первая) и причина.
    pub examples: Vec<(usize, &'static str)>,
}

impl ImportReport {
    fn skip(&mut self, row: usize, reason: Skip) {
        self.skipped += 1;
        if self.examples.len() < EXAMPLES {
            self.examples.push((row, reason.text()));
        }
    }

    pub fn summary(&self) -> String {
        let mut text = format!(
            "Добавлено {}, обновлено {}, пропущено {}.",
            self.added, self.updated, self.skipped
        );
        if self.unchanged > 0 {
            text.push_str(&format!(" Уже были сохранены: {}.", self.unchanged));
        }
        if self.conflicts > 0 {
            text.push_str(&format!(
                " С другим паролем — оставлены как были: {}.",
                self.conflicts
            ));
        }
        if self.repeated > 0 {
            text.push_str(&format!(
                " Повторы в файле: {} (взята последняя строка).",
                self.repeated
            ));
        }
        if !self.examples.is_empty() {
            let examples: Vec<String> = self
                .examples
                .iter()
                .map(|(row, reason)| format!("строка {row} — {reason}"))
                .collect();
            text.push_str(&format!(" Пропущены: {}", examples.join("; ")));
            let more = self.skipped - self.examples.len();
            if more > 0 {
                text.push_str(&format!(" и ещё {more}"));
            }
            text.push('.');
        }
        text
    }
}

/// Почему строку CSV не перенесли.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Skip {
    Android,
    NotWeb,
    NoAddress,
    BadAddress,
    EmptyPassword,
    TooLong,
    NotUtf8,
    Broken,
    Full,
}

impl Skip {
    fn text(self) -> &'static str {
        match self {
            Self::Android => "приложение Android, а не сайт",
            Self::NotWeb => "не адрес сайта",
            Self::NoAddress => "нет адреса сайта",
            Self::BadAddress => "неверный адрес сайта",
            Self::EmptyPassword => "пустой пароль",
            Self::TooLong => "слишком длинное поле",
            Self::NotUtf8 => "текст не в UTF-8",
            Self::Broken => "не удалось разобрать строку, дальше файл не читался",
            Self::Full => "в хранилище уже 10 000 записей",
        }
    }
}

/// Колонки файла. Названия — как в экспорте Chrome и Firefox (`url`, `username`,
/// `password`, `note`), Bitwarden (`login_uri`…, `notes`) и Safari (`URL`, `Notes`).
struct Columns {
    url: usize,
    username: usize,
    password: usize,
    note: Option<usize>,
    /// В `login_uri` Bitwarden перечисляет адреса через запятую: берём первый.
    uri_list: bool,
}

impl Columns {
    fn find(headers: &csv::ByteRecord) -> Result<Self> {
        let names: Vec<String> = headers
            .iter()
            .map(|name| {
                String::from_utf8_lossy(name)
                    .trim_start_matches('\u{feff}')
                    .trim()
                    .to_lowercase()
            })
            .collect();
        let find = |aliases: &[&str]| {
            names
                .iter()
                .position(|name| aliases.contains(&name.as_str()))
        };
        let (Some(url), Some(username), Some(password)) = (
            find(&["url", "login_uri"]),
            find(&["username", "login_username"]),
            find(&["password", "login_password"]),
        ) else {
            bail!(
                "Это не похоже на файл паролей: нужны колонки url, username и password, \
                 как в экспорте Chrome, Firefox или Bitwarden"
            );
        };
        Ok(Self {
            url,
            username,
            password,
            note: find(&["note", "notes"]),
            uri_list: names[url] == "login_uri",
        })
    }
}

/// Строка файла, прошедшая проверки. Пароль и заметка затираются при сбросе.
#[derive(Zeroize, ZeroizeOnDrop)]
struct Row {
    password: String,
    /// `None` — в файле нет колонки заметок: сохранённую заметку не трогаем.
    note: Option<String>,
}

impl PasswordStore {
    /// Экспорт контейнера в новый CSV в формате Chrome. Мастер-пароль спрашивается
    /// заново: открытое хранилище ещё не повод выгрузить все пароли в файл.
    pub fn export_csv(&mut self, container: &str, path: &Path, master: &str) -> Result<usize> {
        self.require_unlocked()?;
        let index = self.container_index(container)?;
        check_csv_path(path)?;
        if fs::symlink_metadata(path).is_ok() {
            bail!("Такой файл уже есть. Укажите новое имя файла");
        }
        let parent = path
            .parent()
            .context("Укажите папку экспорта")?
            .canonicalize()
            .context("Папка для экспорта не найдена")?;
        if parent.starts_with(self.root.canonicalize()?) {
            bail!("Выберите папку вне хранилища паролей");
        }
        self.verify_master(master)
            .context("Экспорт отменён, файл не создан")?;

        let mut file = NamedTempFile::new_in(&parent)?;
        let mut count = 0;
        {
            let mut writer = csv::Writer::from_writer(file.as_file_mut());
            writer.write_record(["name", "url", "username", "password", "note"])?;
            for item in self.list(Some(container), "")? {
                let entry = self
                    .load_entry(index, &item.id)
                    .map_err(|_| anyhow::anyhow!("Запись изменилась во время экспорта"))?;
                // Значения пишутся как есть: «защита» от формул в таблицах
                // (апостроф в начале) испортила бы пароли.
                writer.write_record([
                    &entry.origin,
                    &entry.origin,
                    &entry.username,
                    &entry.password,
                    &entry.note,
                ])?;
                count += 1;
            }
            writer.flush()?;
        }
        file.as_file().sync_all()?;
        file.persist_noclobber(path)
            .context("Не удалось создать CSV. Выберите новое имя файла")?;
        self.touch();
        Ok(count)
    }

    /// Импорт CSV в контейнер. Строки, которые перенести нельзя, пропускаются и
    /// попадают в итог; уже сохранённые пароли импорт не меняет.
    pub fn import_csv(&mut self, container: &str, path: &Path) -> Result<ImportReport> {
        self.require_unlocked()?;
        let index = self.container_index(container)?;
        check_csv_path(path)?;
        let bytes = read_csv(path)?;
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(bytes.as_slice());
        let columns = Columns::find(reader.byte_headers()?)?;

        let existing = self.list(None, "")?;
        let mut total = existing.len();
        let saved: HashMap<(String, String), String> = existing
            .into_iter()
            .filter(|entry| entry.container == container)
            .map(|entry| ((entry.origin, entry.username), entry.id))
            .collect();

        let mut report = ImportReport::default();
        let mut rows: HashMap<(String, String), Row> = HashMap::new();
        let mut record = csv::ByteRecord::new();
        let mut number = 1;
        loop {
            number += 1;
            match reader.read_byte_record(&mut record) {
                Ok(true) => {}
                Ok(false) => break,
                // Из байтового буфера с `flexible` csv ошибок не возвращает;
                // если всё же вернул — не крутимся на одном месте.
                Err(_) => {
                    report.skip(number, Skip::Broken);
                    break;
                }
            }
            let (key, row) = match parse_row(&record, &columns) {
                Ok(parsed) => parsed,
                Err(reason) => {
                    report.skip(number, reason);
                    continue;
                }
            };
            if rows.contains_key(&key) {
                report.repeated += 1;
            } else if !saved.contains_key(&key) {
                if total >= MAX_ENTRIES {
                    report.skip(number, Skip::Full);
                    continue;
                }
                total += 1;
            }
            rows.insert(key, row);
        }

        let now = now_secs();
        let mut writes = Vec::new();
        for ((origin, username), row) in rows {
            let Some(id) = saved.get(&(origin.clone(), username.clone())) else {
                writes.push(Entry {
                    version: VERSION,
                    id: new_id(),
                    container: container.to_owned(),
                    origin,
                    username,
                    password: row.password.clone(),
                    note: row.note.clone().unwrap_or_default(),
                    created_at: now,
                    updated_at: now,
                });
                report.added += 1;
                continue;
            };
            // Сохранённая запись не читается (занята): её не трогаем.
            let Ok(current) = self.load_entry(index, id) else {
                report.conflicts += 1;
                continue;
            };
            if current.password != row.password {
                report.conflicts += 1;
                continue;
            }
            // Пустая заметка в файле (Chrome пишет колонку всегда) свою не стирает.
            match row.note.as_deref() {
                Some(note) if !note.is_empty() && note != current.note => {
                    writes.push(Entry {
                        version: VERSION,
                        id: current.id.clone(),
                        container: current.container.clone(),
                        origin: current.origin.clone(),
                        username: current.username.clone(),
                        password: current.password.clone(),
                        note: note.to_owned(),
                        created_at: current.created_at,
                        updated_at: now,
                    });
                    report.updated += 1;
                }
                _ => report.unchanged += 1,
            }
        }
        for (count, entry) in writes.iter().enumerate() {
            self.write_entry(entry).with_context(|| {
                format!(
                    "Импорт прерван. Записано {count} из {}. Можно повторить импорт",
                    writes.len()
                )
            })?;
            self.indexed(EntrySummary::from(entry));
        }
        self.touch();
        Ok(report)
    }
}

/// Сайт, логин и строка с паролем — или причина пропуска.
fn parse_row(record: &csv::ByteRecord, columns: &Columns) -> Result<((String, String), Row), Skip> {
    let text = |index: usize| {
        std::str::from_utf8(record.get(index).unwrap_or_default()).map_err(|_| Skip::NotUtf8)
    };
    let mut address = text(columns.url)?.trim();
    if columns.uri_list {
        address = address.split(',').next().unwrap_or_default().trim();
    }
    let username = text(columns.username)?;
    let password = text(columns.password)?;
    let note = columns.note.map(text).transpose()?;
    if address.is_empty() {
        return Err(Skip::NoAddress);
    }
    if password.is_empty() {
        return Err(Skip::EmptyPassword);
    }
    if username.len() > MAX_USERNAME
        || password.len() > MAX_PASSWORD
        || note.is_some_and(|note| note.len() > MAX_NOTE)
    {
        return Err(Skip::TooLong);
    }
    let origin = normalize_origin(address).map_err(|_| match Url::parse(address) {
        Ok(url) if url.scheme() == "android" => Skip::Android,
        Ok(url) if !matches!(url.scheme(), "http" | "https") => Skip::NotWeb,
        _ => Skip::BadAddress,
    })?;
    let row = Row {
        password: password.to_owned(),
        note: note.map(str::to_owned),
    };
    Ok(((origin, username.to_owned()), row))
}

/// Полный путь к `.csv`. На Windows — только обычный путь на диске (`C:\…`):
/// сетевые (`\\сервер\папка`) и служебные (`\\?\`, `\\.\`) пути не принимаем.
fn check_csv_path(path: &Path) -> Result<()> {
    let csv = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"));
    if !path.is_absolute() || !csv {
        bail!("Укажите полный путь к файлу с расширением .csv");
    }
    #[cfg(windows)]
    windows_plain_path(path)?;
    Ok(())
}

#[cfg(windows)]
fn windows_plain_path(path: &Path) -> Result<()> {
    use std::path::{Component, Prefix};

    let mut components = path.components();
    let disk = matches!(
        components.next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
    );
    // Двоеточие внутри имени — это поток NTFS (`файл:поток`), а не файл.
    let colon = components.any(|component| {
        matches!(component, Component::Normal(name) if name.to_string_lossy().contains(':'))
    });
    if !disk || colon {
        bail!(
            "Укажите путь на диске этого компьютера, например C:\\Users\\Имя\\passwords.csv. \
             Сетевые и служебные пути (начинаются с \\\\) не подходят"
        );
    }
    // CON, NUL, COM1… — устройства, а не файлы, даже с расширением.
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_uppercase())
        .unwrap_or_default();
    let base = stem.split('.').next().unwrap_or_default().trim_end();
    let numbered = |prefix: &str| {
        base.strip_prefix(prefix).is_some_and(|digit| {
            matches!(digit, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
        })
    };
    if matches!(base, "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        bail!(
            "Такие имена (CON, NUL, COM1…) Windows отдаёт устройствам. Выберите другое имя файла"
        );
    }
    Ok(())
}

/// Весь файл в память, которую затрём после разбора. Только обычный файл:
/// канал (FIFO) или устройство повесили бы фоновый поток, а с ним и выход из браузера.
fn read_csv(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let not_regular = || anyhow::anyhow!("Выберите обычный файл CSV");
    let meta = fs::symlink_metadata(path).context("Не удалось открыть CSV")?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Файл подменили между проверкой и открытием: на канале open не повиснет,
        // а ссылку не откроет вовсе.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path).context("Не удалось открыть CSV")?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(not_regular());
    }
    if meta.len() > MAX_CSV {
        bail!("Файл CSV слишком большой");
    }
    // Буфер сразу нужного размера: при росте Vec старые куски с паролями
    // остались бы в памяти незатёртыми.
    let capacity = usize::try_from(meta.len()).unwrap_or_default() + 1;
    let mut bytes = Zeroizing::new(Vec::with_capacity(capacity));
    file.take(MAX_CSV + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CSV {
        bail!("Файл CSV слишком большой");
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::passwords::EntryDraft;

    fn store_with_container(profile: &Path) -> Result<(PasswordStore, String)> {
        let mut store = PasswordStore::new(profile);
        store.create("test master password")?;
        let container = store.containers()?[0].id.clone();
        Ok((store, container))
    }

    fn saved(store: &mut PasswordStore, container: &str) -> Result<Vec<(String, String, String)>> {
        let mut result = Vec::new();
        for item in store.list(Some(container), "")? {
            let entry = store.get(container, &item.id)?;
            result.push((
                entry.origin.clone(),
                entry.username.clone(),
                entry.password.clone(),
            ));
        }
        result.sort();
        Ok(result)
    }

    #[test]
    fn csv_round_trip_preserves_quoted_fields() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, container) = store_with_container(profile.path())?;
        let input = profile.path().join("input.csv");
        let output = profile.path().join("output.csv");
        fs::write(
            &input,
            "url,username,password,note\r\nhttps://example.org,alice,\"a,\"\"b\",\"one\ntwo\"\r\n",
        )?;
        let first = store.import_csv(&container, &input)?;
        assert_eq!((first.added, first.skipped), (1, 0));
        let again = store.import_csv(&container, &input)?;
        assert_eq!((again.added, again.unchanged), (0, 1));

        assert!(
            store
                .export_csv(&container, &output, "wrong master password")
                .is_err()
        );
        assert!(!output.exists());
        assert_eq!(
            store.export_csv(&container, &output, "test master password")?,
            1
        );
        let mut reader = csv::Reader::from_path(&output)?;
        let rows: Vec<csv::StringRecord> = reader.records().collect::<Result<_, _>>()?;
        assert_eq!(rows.len(), 1);
        assert_eq!(&rows[0][3], "a,\"b");
        assert_eq!(&rows[0][4], "one\ntwo");
        let original = fs::read(&output)?;
        assert!(
            store
                .export_csv(&container, &output, "test master password")
                .is_err()
        );
        assert_eq!(fs::read(&output)?, original);

        store.lock();
        assert!(store.import_csv(&container, &input).is_err());
        assert!(
            store
                .export_csv(
                    &container,
                    &profile.path().join("locked.csv"),
                    "test master password"
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn google_chrome_export_skips_what_cannot_be_imported() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, container) = store_with_container(profile.path())?;
        let input = profile.path().join("Google Passwords.csv");
        let long = "x".repeat(MAX_PASSWORD + 1);
        fs::write(
            &input,
            format!(
                "\u{feff}name,url,username,password,note\n\
                 example.com,https://example.com/login,alice,one,\n\
                 com.example.app,android://hash@com.example.app/,alice,two,\n\
                 accounts,chrome://settings,bob,three,\n\
                 empty,https://empty.example,bob,,\n\
                 broken,not a url,bob,four,\n\
                 long,https://long.example,bob,{long},\n\
                 example.com,https://example.com/other,carol,five,note for carol\n\
                 example.com,https://example.com/,carol,six,\n"
            ),
        )?;
        let report = store.import_csv(&container, &input)?;
        assert_eq!(report.added, 2);
        assert_eq!(report.skipped, 5);
        assert_eq!(report.repeated, 1);
        assert_eq!(
            report.examples,
            vec![
                (3, Skip::Android.text()),
                (4, Skip::NotWeb.text()),
                (5, Skip::EmptyPassword.text()),
                (6, Skip::BadAddress.text()),
                (7, Skip::TooLong.text()),
            ]
        );
        assert_eq!(
            saved(&mut store, &container)?,
            vec![
                ("https://example.com".into(), "alice".into(), "one".into()),
                ("https://example.com".into(), "carol".into(), "six".into()),
            ]
        );
        let summary = report.summary();
        assert!(summary.starts_with("Добавлено 2, обновлено 0, пропущено 5."));
        assert!(summary.contains("строка 3 — приложение Android, а не сайт"));
        Ok(())
    }

    #[test]
    fn firefox_export_keeps_saved_passwords_and_notes() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, container) = store_with_container(profile.path())?;
        let mut draft = EntryDraft {
            id: None,
            container: container.clone(),
            origin: "https://kept.example".into(),
            username: "alice".into(),
            password: "same".into(),
            note: "моя заметка".into(),
        };
        store.save(draft)?;
        draft = EntryDraft {
            id: None,
            container: container.clone(),
            origin: "https://changed.example".into(),
            username: "bob".into(),
            password: "saved".into(),
            note: String::new(),
        };
        store.save(draft)?;
        let input = profile.path().join("logins.csv");
        fs::write(
            &input,
            "\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\",\"timeCreated\",\"timeLastUsed\",\"timePasswordChanged\"\r\n\
             \"https://kept.example\",\"alice\",\"same\",,\"https://kept.example\",\"{1}\",\"1700000000000\",\"1700000000000\",\"1700000000000\"\r\n\
             \"https://changed.example\",\"bob\",\"other\",,\"https://changed.example\",\"{2}\",\"1700000000000\",\"1700000000000\",\"1700000000000\"\r\n\
             \"chrome://FirefoxAccounts\",\"sync@example.com\",\"x\",\"Firefox Accounts credentials\",,\"{3}\",\"1700000000000\",\"1700000000000\",\"1700000000000\"\r\n\
             \"https://new.example:8443\",\"\",\"fresh\",,\"https://new.example:8443\",\"{4}\",\"1700000000000\",\"1700000000000\",\"1700000000000\"\r\n",
        )?;
        let report = store.import_csv(&container, &input)?;
        assert_eq!(
            (
                report.added,
                report.unchanged,
                report.conflicts,
                report.skipped
            ),
            (1, 1, 1, 1)
        );
        assert!(
            report
                .summary()
                .contains("С другим паролем — оставлены как были: 1.")
        );
        assert_eq!(
            saved(&mut store, &container)?,
            vec![
                (
                    "https://changed.example".into(),
                    "bob".into(),
                    "saved".into()
                ),
                ("https://kept.example".into(), "alice".into(), "same".into()),
                (
                    "https://new.example:8443".into(),
                    String::new(),
                    "fresh".into()
                ),
            ]
        );
        let kept = store.list(None, "моя заметка")?;
        assert_eq!(kept.len(), 1);

        // Та же запись с заметкой из Chrome: заметка дописывается, пароль тот же.
        let chrome = profile.path().join("chrome.csv");
        fs::write(
            &chrome,
            "name,url,username,password,note\nkept,https://kept.example,alice,same,новая\n",
        )?;
        let report = store.import_csv(&container, &chrome)?;
        assert_eq!((report.updated, report.added), (1, 0));
        let id = &store.list(None, "новая")?[0].id;
        assert_eq!(store.get(&container, id)?.password, "same");
        Ok(())
    }

    #[test]
    fn bitwarden_export_is_understood() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, container) = store_with_container(profile.path())?;
        let input = profile.path().join("bitwarden.csv");
        fs::write(
            &input,
            "folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n\
             ,,login,Example,заметка,,0,\"https://example.com/login,https://example.org\",alice,secret,\n\
             ,,note,Just a note,text,,0,,,,\n",
        )?;
        let report = store.import_csv(&container, &input)?;
        assert_eq!((report.added, report.skipped), (1, 1));
        assert_eq!(
            saved(&mut store, &container)?,
            vec![(
                "https://example.com".into(),
                "alice".into(),
                "secret".into()
            )]
        );
        assert_eq!(store.list(None, "заметка")?.len(), 1);
        Ok(())
    }

    #[test]
    fn wrong_files_are_refused() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, container) = store_with_container(profile.path())?;
        let other = profile.path().join("other.csv");
        fs::write(&other, "a,b,c\n1,2,3\n")?;
        assert!(store.import_csv(&container, &other).is_err());
        assert!(
            store
                .import_csv(&container, Path::new("relative.csv"))
                .is_err()
        );
        let folder = profile.path().join("folder.csv");
        fs::create_dir(&folder)?;
        assert!(store.import_csv(&container, &folder).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_network_and_device_paths_are_refused() {
        for path in [
            r"\\host\share\x.csv",
            r"\\?\C:\Users\x.csv",
            r"\\?\UNC\host\share\x.csv",
            r"\\.\pipe\x.csv",
            r"\\.\C:\x.csv",
            r"C:\Users\file:stream.csv",
            r"C:\Users\nul.csv",
            r"C:\Users\COM1.csv",
            r"C:relative.csv",
        ] {
            assert!(check_csv_path(Path::new(path)).is_err(), "{path}");
        }
        assert!(check_csv_path(Path::new(r"C:\Users\Имя\passwords.csv")).is_ok());
        assert!(check_csv_path(Path::new(r"D:\console.csv")).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_fifo_is_refused_without_hanging() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, container) = store_with_container(profile.path())?;
        let fifo = profile.path().join("pipe.csv");
        let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes())?;
        // SAFETY: обычный вызов mkfifo с путём, оканчивающимся нулём.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(store.import_csv(&container, &fifo).is_err());
        let link = profile.path().join("link.csv");
        let target = profile.path().join("target.csv");
        fs::write(&target, "url,username,password\nhttps://a.example,a,b\n")?;
        std::os::unix::fs::symlink(&target, &link)?;
        assert!(store.import_csv(&container, &link).is_err());
        Ok(())
    }
}
