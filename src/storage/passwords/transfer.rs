//! Перенос паролей: экспорт в CSV, импорт CSV из других браузеров и менеджеров
//! (Google, Chrome, Edge, Opera, Brave, Яндекс, Firefox, Bitwarden, Safari) и импорт
//! записей, прочитанных прямо из профиля браузера ([`super::browsers`]).

use std::{collections::HashMap, fs, io::Read, path::Path};

use anyhow::{Context, Result, bail};
use tempfile::NamedTempFile;
use url::Url;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{
    Entry, EntrySummary, MAX_ENTRIES, MAX_NOTE, MAX_PASSWORD, MAX_USERNAME, PasswordStore, VERSION,
    new_id, normalize_origin, now_secs,
};

/// Больше этого CSV не принимаем: 10 000 записей — несколько мегабайт.
pub const MAX_CSV: usize = 32 * 1024 * 1024;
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
    /// Повторы сайта и логина внутри файла (или в разных профилях браузера):
    /// в счёт идёт последняя строка.
    pub repeated: usize,
    pub skipped: usize,
    /// Первые пропущенные строки файла: номер строки таблицы (заголовок — первая) и причина.
    pub examples: Vec<(usize, &'static str)>,
    /// Пропуски записей браузера по причинам (у них нет номеров строк).
    pub reasons: Vec<(&'static str, usize)>,
    /// Пароли, которые браузер зашифровал ключом, выдаваемым только ему самому:
    /// их переносят файлом из самого браузера.
    pub locked: usize,
    /// Из файла CSV (итог называет строки) или из профиля браузера.
    pub from_file: bool,
}

impl ImportReport {
    fn skip(&mut self, row: usize, reason: Skip) {
        self.skipped += 1;
        let text = reason.text();
        if !self.from_file {
            match self.reasons.iter_mut().find(|(known, _)| *known == text) {
                Some((_, count)) => *count += 1,
                None => self.reasons.push((text, 1)),
            }
        } else if self.examples.len() < EXAMPLES {
            self.examples.push((row, text));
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
            text.push_str(&if self.from_file {
                format!(
                    " Повторы в файле: {} (взята последняя строка).",
                    self.repeated
                )
            } else {
                format!(" Повторы в профилях браузера: {}.", self.repeated)
            });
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
        if !self.reasons.is_empty() {
            let reasons: Vec<String> = self
                .reasons
                .iter()
                .map(|(reason, count)| format!("{reason} — {count}"))
                .collect();
            text.push_str(&format!(" Пропущены: {}.", reasons.join("; ")));
        }
        text
    }
}

/// Почему строку CSV или запись браузера не перенесли.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Skip {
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

/// Логин из файла или из профиля браузера, ещё не проверенный. Затирается при сбросе.
#[derive(Default, Zeroize, ZeroizeOnDrop)]
pub(super) struct Login {
    /// Адрес как есть: полный URL страницы входа или только сайт.
    pub address: String,
    pub username: String,
    pub password: String,
    /// `None` — заметок в источнике нет: сохранённую заметку не трогаем.
    pub note: Option<String>,
}

/// Строка, прошедшая проверки. Пароль и заметка затираются при сбросе.
#[derive(Zeroize, ZeroizeOnDrop)]
struct Row {
    password: String,
    note: Option<String>,
}

impl PasswordStore {
    /// Экспорт в новый CSV в формате Chrome: один контейнер или все (`None`).
    /// Перед выгрузкой сверяем секрет системного хранилища с текущим ключом.
    pub fn export_csv(
        &mut self,
        container: Option<&str>,
        path: &Path,
        master: &str,
    ) -> Result<usize> {
        self.require_unlocked()?;
        if let Some(container) = container {
            self.container_index(container)?;
        }
        check_csv_path(path)?;
        // Файл с таким именем человек сам разрешил заменить в окне «Сохранить»;
        // папку или ссылку на другой файл не заменяем.
        if fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_file()) {
            bail!("Сохранить сюда нельзя. Выберите другое имя файла");
        }
        let parent = path
            .parent()
            .context("Укажите папку экспорта")?
            .canonicalize()
            .context("Папка для экспорта не найдена")?;
        if parent.starts_with(self.root.canonicalize()?)
            || self
                .profile_root()
                .join("passwords")
                .canonicalize()
                .is_ok_and(|legacy| parent.starts_with(legacy))
        {
            bail!("Выберите папку вне хранилища паролей");
        }
        self.verify_master(master)
            .context("Экспорт отменён, файл не создан")?;

        let mut file = NamedTempFile::new_in(&parent)?;
        let mut count = 0;
        {
            let mut writer = csv::Writer::from_writer(file.as_file_mut());
            writer.write_record(["name", "url", "username", "password", "note"])?;
            for item in self.list(container, "")? {
                let index = self.container_index(&item.container)?;
                let entry = self
                    .load_entry(index, &item.id)
                    .map_err(|_| anyhow::anyhow!("Запись изменилась во время экспорта"))?;
                let name = Url::parse(&entry.origin)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .unwrap_or_else(|| entry.origin.clone());
                // Значения пишутся как есть: «защита» от формул в таблицах
                // (апостроф в начале) испортила бы пароли.
                writer.write_record([
                    &name,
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
        file.persist(path)
            .context("Не удалось сохранить CSV. Выберите другое имя файла")?;
        self.touch();
        Ok(count)
    }

    /// Импорт CSV в контейнер. Строки, которые перенести нельзя, пропускаются и
    /// попадают в итог; уже сохранённые пароли импорт не меняет.
    pub fn import_csv(&mut self, container: &str, bytes: &[u8]) -> Result<ImportReport> {
        self.require_unlocked()?;
        self.container_index(container)?;
        if bytes.len() > MAX_CSV {
            bail!("Файл CSV слишком большой");
        }
        let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(bytes);
        let columns = Columns::find(reader.byte_headers()?)?;
        let mut rows = Vec::new();
        let mut record = csv::ByteRecord::new();
        let mut number = 1;
        loop {
            number += 1;
            match reader.read_byte_record(&mut record) {
                Ok(true) => rows.push((number, csv_login(&record, &columns))),
                Ok(false) => break,
                // Из байтового буфера с `flexible` csv ошибок не возвращает;
                // если всё же вернул — не крутимся на одном месте.
                Err(_) => {
                    rows.push((number, Err(Skip::Broken)));
                    break;
                }
            }
        }
        // Байты полей с паролями остались в буфере записи — затираем.
        record.clear();
        self.merge(
            container,
            rows,
            ImportReport {
                from_file: true,
                ..ImportReport::default()
            },
        )
    }

    /// Импорт паролей прямо из профиля браузера или прежних версий Axiom
    /// ([`super::browsers`]).
    pub fn import_browser(
        &mut self,
        container: &str,
        source: super::browsers::Source,
    ) -> Result<ImportReport> {
        self.require_unlocked()?;
        self.container_index(container)?;
        let read = super::browsers::read(source, &self.profile_root())?;
        self.import_logins(container, read.logins, read.locked)
    }

    /// Импорт записей, прочитанных из профиля браузера. `locked` — сколько его
    /// паролей прочитать не удалось: они попадут в итог.
    pub(super) fn import_logins(
        &mut self,
        container: &str,
        logins: Vec<Login>,
        locked: usize,
    ) -> Result<ImportReport> {
        self.require_unlocked()?;
        self.container_index(container)?;
        let rows = logins
            .into_iter()
            .enumerate()
            .map(|(number, login)| (number + 1, Ok(login)))
            .collect();
        self.merge(
            container,
            rows,
            ImportReport {
                locked,
                ..ImportReport::default()
            },
        )
    }

    /// Общая часть импорта: проверка строк, сверка с сохранённым и запись.
    fn merge(
        &mut self,
        container: &str,
        rows: Vec<(usize, Result<Login, Skip>)>,
        mut report: ImportReport,
    ) -> Result<ImportReport> {
        let index = self.container_index(container)?;
        let existing = self.list(None, "")?;
        let mut total = existing.len();
        let saved: HashMap<(String, String), String> = existing
            .into_iter()
            .filter(|entry| entry.container == container)
            .map(|entry| ((entry.origin, entry.username), entry.id))
            .collect();

        let mut checked: HashMap<(String, String), Row> = HashMap::new();
        for (number, login) in rows {
            let (key, row) = match login.and_then(|login| check(&login)) {
                Ok(parsed) => parsed,
                Err(reason) => {
                    report.skip(number, reason);
                    continue;
                }
            };
            if checked.contains_key(&key) {
                report.repeated += 1;
            } else if !saved.contains_key(&key) {
                if total >= MAX_ENTRIES {
                    report.skip(number, Skip::Full);
                    continue;
                }
                total += 1;
            }
            checked.insert(key, row);
        }

        let now = now_secs();
        let mut writes = Vec::new();
        for ((origin, username), row) in checked {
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

/// Строка CSV как логин — или причина пропуска.
fn csv_login(record: &csv::ByteRecord, columns: &Columns) -> Result<Login, Skip> {
    let text = |index: usize| {
        std::str::from_utf8(record.get(index).unwrap_or_default()).map_err(|_| Skip::NotUtf8)
    };
    let mut address = text(columns.url)?.trim();
    if columns.uri_list {
        address = address.split(',').next().unwrap_or_default().trim();
    }
    Ok(Login {
        address: address.to_owned(),
        username: text(columns.username)?.to_owned(),
        password: text(columns.password)?.to_owned(),
        note: columns.note.map(text).transpose()?.map(str::to_owned),
    })
}

/// Сайт, логин и строка с паролем — или причина пропуска.
fn check(login: &Login) -> Result<((String, String), Row), Skip> {
    let address = login.address.trim();
    if address.is_empty() {
        return Err(Skip::NoAddress);
    }
    if login.password.is_empty() {
        return Err(Skip::EmptyPassword);
    }
    if login.username.len() > MAX_USERNAME
        || login.password.len() > MAX_PASSWORD
        || login
            .note
            .as_ref()
            .is_some_and(|note| note.len() > MAX_NOTE)
    {
        return Err(Skip::TooLong);
    }
    let origin = normalize_origin(address).map_err(|_| match Url::parse(address) {
        Ok(url) if url.scheme() == "android" => Skip::Android,
        Ok(url) if !matches!(url.scheme(), "http" | "https") => Skip::NotWeb,
        _ => Skip::BadAddress,
    })?;
    let row = Row {
        password: login.password.clone(),
        note: login.note.clone(),
    };
    Ok(((origin, login.username.clone()), row))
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
pub fn read_csv(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    check_csv_path(path)?;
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
    if meta.len() > MAX_CSV as u64 {
        bail!("Файл CSV слишком большой");
    }
    // Буфер сразу нужного размера: при росте Vec старые куски с паролями
    // остались бы в памяти незатёртыми.
    let capacity = usize::try_from(meta.len()).unwrap_or_default() + 1;
    let mut bytes = Zeroizing::new(Vec::with_capacity(capacity));
    file.take(MAX_CSV as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CSV {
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
        let first = store.import_csv(&container, &fs::read(&input)?)?;
        assert_eq!((first.added, first.skipped), (1, 0));
        let again = store.import_csv(&container, &fs::read(&input)?)?;
        assert_eq!((again.added, again.unchanged), (0, 1));

        assert!(
            store
                .export_csv(Some(&container), &output, "wrong master password")
                .is_err()
        );
        assert!(!output.exists());
        assert_eq!(
            store.export_csv(Some(&container), &output, "test master password")?,
            1
        );
        let rows: Vec<csv::StringRecord> = csv::Reader::from_path(&output)?
            .records()
            .collect::<Result<_, _>>()?;
        assert_eq!(rows.len(), 1);
        assert_eq!(&rows[0][3], "a,\"b");
        assert_eq!(&rows[0][4], "one\ntwo");
        // Тот же файл ещё раз: замену человек подтвердил в окне «Сохранить» —
        // файл заменяется целиком, а папку на его месте не заменить никогда.
        fs::write(&output, "старое содержимое, которое должно уйти")?;
        assert_eq!(
            store.export_csv(Some(&container), &output, "test master password")?,
            1
        );
        assert!(fs::read_to_string(&output)?.starts_with("name,url,username,password,note"));
        let folder = profile.path().join("folder.csv");
        fs::create_dir(&folder)?;
        assert!(
            store
                .export_csv(Some(&container), &folder, "test master password")
                .is_err()
        );

        store.lock();
        assert!(store.import_csv(&container, &fs::read(&input)?).is_err());
        assert!(
            store
                .export_csv(
                    Some(&container),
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
        let report = store.import_csv(&container, &fs::read(&input)?)?;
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
        let report = store.import_csv(&container, &fs::read(&input)?)?;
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
        let report = store.import_csv(&container, &fs::read(&chrome)?)?;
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
        let report = store.import_csv(&container, &fs::read(&input)?)?;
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
        assert!(store.import_csv(&container, b"a,b,c\n1,2,3\n").is_err());
        assert!(store.import_csv(&container, b"").is_err());
        assert!(
            store
                .import_csv(&container, &vec![b'x'; MAX_CSV + 1])
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn browser_logins_share_the_checks_and_count_reasons() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, container) = store_with_container(profile.path())?;
        let login = |address: &str, username: &str, password: &str| Login {
            address: address.into(),
            username: username.into(),
            password: password.into(),
            note: None,
        };
        let report = store.import_logins(
            &container,
            vec![
                login("https://example.com/login", "alice", "one"),
                login("android://hash@com.example/", "alice", "two"),
                login("android://hash@com.other/", "bob", "three"),
                login("https://empty.example/", "bob", ""),
                // Тот же логин в другом профиле браузера.
                login("https://example.com/", "alice", "one"),
            ],
            7,
        )?;
        assert_eq!((report.added, report.skipped, report.repeated), (1, 3, 1));
        assert_eq!(report.locked, 7);
        assert!(report.examples.is_empty());
        assert_eq!(
            report.reasons,
            vec![("приложение Android, а не сайт", 2), ("пустой пароль", 1)]
        );
        let summary = report.summary();
        assert!(
            summary.contains("приложение Android, а не сайт — 2"),
            "{summary}"
        );
        assert!(!summary.contains("строка"), "{summary}");
        Ok(())
    }

    #[test]
    fn export_of_all_containers_names_rows_by_site() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let (mut store, first) = store_with_container(profile.path())?;
        let second = store.create_container("Работа")?.id;
        for (container, origin) in [
            (&first, "https://a.example"),
            (&second, "https://b.example:8443"),
        ] {
            store.save(EntryDraft {
                id: None,
                container: container.clone(),
                origin: origin.into(),
                username: "u".into(),
                password: "p".into(),
                note: String::new(),
            })?;
        }
        let output = profile.path().join("all.csv");
        assert_eq!(store.export_csv(None, &output, "test master password")?, 2);
        let mut reader = csv::Reader::from_path(&output)?;
        let rows: Vec<csv::StringRecord> = reader.records().collect::<Result<_, _>>()?;
        let names: Vec<&str> = rows.iter().map(|row| &row[0]).collect();
        assert_eq!(names, ["a.example", "b.example"]);
        assert_eq!(&rows[1][1], "https://b.example:8443");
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
}
