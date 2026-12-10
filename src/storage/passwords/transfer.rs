use std::{collections::HashMap, fs::File, io::Read, path::Path};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use tempfile::NamedTempFile;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{
    Entry, EntryDraft, MAX_ENTRIES, PasswordStore, VERSION, new_id, normalize_origin, now_secs,
    validate_draft,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn csv_preserves_quoted_fields_and_rejects_invalid_batches() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let mut store = PasswordStore::new(profile.path());
        store.create("test master password")?;
        let container = store.containers()?[0].id.clone();
        let input = profile.path().join("input.csv");
        let output = profile.path().join("output.csv");
        let data =
            "url,username,password,note\r\nhttps://example.org,alice,\"a,\"\"b\",\"one\ntwo\"\r\n";
        fs::write(&input, format!("{data}invalid,bob,other,note\r\n"))?;
        assert!(store.transfer_csv(&container, &input, false).is_err());
        assert!(store.list(Some(&container), "")?.is_empty());
        fs::write(&input, data)?;
        for _ in 0..2 {
            store.transfer_csv(&container, &input, false)?;
        }
        store.transfer_csv(&container, &output, true)?;
        let mut reader = csv::Reader::from_path(&output)?;
        let rows: Vec<_> = reader.deserialize::<CsvRow>().collect::<Result<_, _>>()?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].password, "a,\"b");
        assert_eq!(rows[0].note, "one\ntwo");
        let original = fs::read(&output)?;
        assert!(store.transfer_csv(&container, &output, true).is_err());
        assert_eq!(fs::read(&output)?, original);
        store.lock();
        assert!(store.transfer_csv(&container, &input, false).is_err());
        assert!(
            store
                .transfer_csv(&container, &profile.path().join("locked.csv"), true)
                .is_err()
        );
        Ok(())
    }
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
struct CsvRow {
    url: String,
    username: String,
    password: String,
    #[serde(default)]
    note: String,
}

impl PasswordStore {
    pub fn transfer_csv(&mut self, container: &str, path: &Path, export: bool) -> Result<()> {
        self.require_unlocked()?;
        self.container_index(container)?;
        if !path.is_absolute()
            || !path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("csv"))
        {
            bail!("Укажите полный путь к файлу с расширением .csv");
        }
        if export {
            let parent = path
                .parent()
                .context("Укажите папку экспорта")?
                .canonicalize()?;
            if parent.starts_with(self.root.canonicalize()?) {
                bail!("Выберите папку вне хранилища паролей");
            }
            let mut file = NamedTempFile::new_in(parent)?;
            {
                let mut writer = csv::Writer::from_writer(file.as_file_mut());
                writer.write_record(["name", "url", "username", "password", "note"])?;
                for item in self.list(Some(container), "")? {
                    let entry = self.read_entry(container, &item.id)?;
                    writer.write_record([
                        &entry.origin,
                        &entry.origin,
                        &entry.username,
                        &entry.password,
                        &entry.note,
                    ])?;
                }
                writer.flush()?;
            }
            file.as_file().sync_all()?;
            file.persist_noclobber(path)
                .context("Не удалось создать CSV. Выберите новое имя файла")?;
        } else {
            self.import_csv(container, path)?;
        }
        self.touch();
        Ok(())
    }

    fn import_csv(&mut self, container: &str, path: &Path) -> Result<()> {
        const LIMIT: u64 = 128 * 1024 * 1024;
        let file = File::open(path).context("Не удалось открыть CSV")?;
        if !file.metadata()?.is_file() {
            bail!("Выберите обычный файл CSV");
        }
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            bail!("Файл CSV слишком большой");
        }
        let mut reader = csv::Reader::from_reader(bytes.as_slice());
        let headers = reader.headers()?;
        for field in ["url", "username", "password"] {
            if !headers.iter().any(|h| h == field) {
                bail!("В CSV отсутствует колонка {field}");
            }
        }
        let existing = self.list(None, "")?;
        let mut total = existing.len();
        let mut ids: HashMap<_, _> = existing
            .into_iter()
            .filter(|e| e.container == container)
            .map(|e| ((e.origin, e.username), (e.id, e.created_at)))
            .collect();
        let mut pending = HashMap::new();
        let now = now_secs();
        for (index, row) in reader.deserialize::<CsvRow>().enumerate() {
            if index >= MAX_ENTRIES {
                bail!("Слишком много строк в CSV");
            }
            let mut row = row.with_context(|| format!("Некорректная запись CSV №{}", index + 1))?;
            let draft = EntryDraft {
                id: None,
                container: container.to_owned(),
                origin: std::mem::take(&mut row.url),
                username: std::mem::take(&mut row.username),
                password: std::mem::take(&mut row.password),
                note: std::mem::take(&mut row.note),
            };
            validate_draft(&draft)?;
            let origin = normalize_origin(&draft.origin)?;
            let (id, created) = ids
                .entry((origin.clone(), draft.username.clone()))
                .or_insert_with(|| {
                    total += 1;
                    (new_id(), now)
                });
            if total > MAX_ENTRIES {
                bail!("Превышен предел записей хранилища");
            }
            pending.insert(
                id.clone(),
                Entry {
                    version: VERSION,
                    id: id.clone(),
                    container: container.to_owned(),
                    origin,
                    username: draft.username.clone(),
                    password: draft.password.clone(),
                    note: draft.note.clone(),
                    created_at: *created,
                    updated_at: now,
                },
            );
        }
        for (count, entry) in pending.values().enumerate() {
            self.write_entry(entry).with_context(|| {
                format!(
                    "Импорт прерван. Записано {count} из {}. Можно повторить импорт",
                    pending.len()
                )
            })?;
        }
        Ok(())
    }
}
