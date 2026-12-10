//! Локальный менеджер паролей с отдельными зашифрованными контейнерами.
//!
//! На диске нет открытых адресов, логинов и названий контейнеров. Мастер-пароль
//! через Argon2id открывает случайный корневой ключ, тот — независимые ключи
//! контейнеров, а ключами контейнеров зашифрованы отдельные файлы записей.
//! Ни один метод этого модуля не делает сетевых запросов.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::Rng;
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::{now_secs, private_dir, read_json, write_json};

mod transfer;

const VERSION: u8 = 1;
const ROOT_FILE: &str = "vault.json";
const ROOT_AAD: &[u8] = b"axiom-password-root-v1";
const DEFAULT_CONTAINER: &str = "Личные";
const AUTO_LOCK: Duration = Duration::from_secs(15 * 60);
const MAX_CONTAINERS: usize = 128;
const MAX_ENTRIES: usize = 10_000;
const MAX_MASTER: usize = 1024;
const MAX_ORIGIN: usize = 2048;
const MAX_USERNAME: usize = 1024;
const MAX_PASSWORD: usize = 4096;
const MAX_NOTE: usize = 8192;

#[derive(Zeroize, ZeroizeOnDrop)]
struct SecretKey([u8; 32]);

impl SecretKey {
    fn random() -> Self {
        let mut bytes = [0_u8; 32];
        rand::rng().fill(&mut bytes);
        Self(bytes)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Sealed {
    nonce: String,
    data: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Kdf {
    salt: String,
    memory_kib: u32,
    iterations: u32,
    lanes: u32,
}

impl Default for Kdf {
    fn default() -> Self {
        let mut salt = [0_u8; 16];
        rand::rng().fill(&mut salt);
        Self {
            salt: hex(&salt),
            // Интерактивная разблокировка: заметная задержка для перебора,
            // но без большого постоянного расхода памяти браузером.
            memory_kib: 19 * 1024,
            iterations: 2,
            lanes: 1,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct VaultFile {
    version: u8,
    kdf: Kdf,
    root: Sealed,
}

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct ContainerSecret {
    version: u8,
    name: String,
    key: [u8; 32],
    created_at: u64,
}

struct Container {
    id: String,
    name: String,
    key: SecretKey,
    created_at: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ContainerView {
    pub id: String,
    pub name: String,
    pub entries: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub configured: bool,
    pub unlocked: bool,
    pub auto_lock_minutes: u64,
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct EntryDraft {
    pub id: Option<String>,
    pub container: String,
    pub origin: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub note: String,
}

impl std::fmt::Debug for EntryDraft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EntryDraft")
            .field("id", &self.id)
            .field("container", &self.container)
            .field("origin", &self.origin)
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .field("note", &"[redacted]")
            .finish()
    }
}

#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Entry {
    version: u8,
    pub id: String,
    pub container: String,
    pub origin: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub note: String,
    pub created_at: u64,
    pub updated_at: u64,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Entry")
            .field("id", &self.id)
            .field("container", &self.container)
            .field("origin", &self.origin)
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .field("note", &"[redacted]")
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct EntrySummary {
    pub id: String,
    pub container: String,
    pub origin: String,
    pub username: String,
    pub created_at: u64,
    pub updated_at: u64,
}

impl From<&Entry> for EntrySummary {
    fn from(entry: &Entry) -> Self {
        Self {
            id: entry.id.clone(),
            container: entry.container.clone(),
            origin: entry.origin.clone(),
            username: entry.username.clone(),
            created_at: entry.created_at,
            updated_at: entry.updated_at,
        }
    }
}

/// Состояние одного хранилища профиля. Расшифрованные записи не кэшируются.
pub struct PasswordStore {
    root: PathBuf,
    root_key: Option<SecretKey>,
    containers: Vec<Container>,
    last_used: Option<Instant>,
}

impl PasswordStore {
    pub fn new(profile_root: &Path) -> Self {
        Self {
            root: profile_root.join("passwords"),
            root_key: None,
            containers: Vec::new(),
            last_used: None,
        }
    }

    pub fn status(&self) -> Status {
        Status {
            // Даже повреждённое или отложенное старое хранилище нельзя предложить
            // молча заменить новым: контейнеры откроются только прежним ключом.
            configured: self.root.join(ROOT_FILE).is_file()
                || self.root.join("vault.json.bad").is_file()
                || self.root.join("containers").exists(),
            unlocked: self.root_key.is_some(),
            auto_lock_minutes: AUTO_LOCK.as_secs() / 60,
        }
    }

    pub fn is_unlocked(&self) -> bool {
        self.root_key.is_some()
    }

    /// Создаёт новое хранилище. Существующее никогда не перезаписывается.
    pub fn create(&mut self, master: &str) -> Result<()> {
        validate_new_master(master)?;
        if self.root.exists() && fs::read_dir(&self.root)?.next().is_some() {
            bail!("Хранилище паролей уже создано или содержит данные прежнего хранилища");
        }
        private_dir(&self.root).context("не удалось создать папку паролей")?;

        let created: Result<()> = (|| {
            let root_key = SecretKey::random();
            let kdf = Kdf::default();
            let wrapping_key = derive_key(master, &kdf)?;
            let root = seal(&wrapping_key, ROOT_AAD, &root_key.0)?;
            write_json(
                &self.root.join(ROOT_FILE),
                &VaultFile {
                    version: VERSION,
                    kdf,
                    root,
                },
            )?;

            self.root_key = Some(root_key);
            self.last_used = Some(Instant::now());
            self.create_container(DEFAULT_CONTAINER)?;
            Ok(())
        })();
        if created.is_err() {
            // Папка была пустой до этой попытки: удаляем только незавершённое
            // новое хранилище, никогда не затрагивая прежние контейнеры.
            self.lock();
            let _ = fs::remove_dir_all(&self.root);
        }
        created
    }

    pub fn unlock(&mut self, master: &str) -> Result<()> {
        if master.is_empty() || master.len() > MAX_MASTER {
            bail!("Неверный мастер-пароль");
        }
        let vault = read_vault(&self.root.join(ROOT_FILE))?;
        if vault.version != VERSION {
            bail!("Эта версия хранилища паролей не поддерживается");
        }
        let wrapping_key = derive_key(master, &vault.kdf)?;
        let mut root_bytes = open(&wrapping_key, ROOT_AAD, &vault.root)
            .map_err(|_| anyhow!("Неверный мастер-пароль или повреждённое хранилище"))?;
        let root_array: [u8; 32] = match root_bytes.as_slice().try_into() {
            Ok(bytes) => bytes,
            Err(_) => {
                root_bytes.zeroize();
                bail!("Повреждён корневой ключ хранилища");
            }
        };
        let root_key = SecretKey(root_array);
        root_bytes.zeroize();

        // Не считаем хранилище открытым, пока не прочитаны все контейнеры:
        // иначе повреждение одного файла выглядело бы как потеря записей.
        let containers = read_containers(&self.root, &root_key)?;
        self.root_key = Some(root_key);
        self.containers = containers;
        self.last_used = Some(Instant::now());
        Ok(())
    }

    pub fn lock(&mut self) {
        self.root_key = None;
        self.containers.clear();
        self.last_used = None;
    }

    /// Возвращает `true`, если хранилище только что закрылось по таймеру.
    pub fn lock_if_idle(&mut self) -> bool {
        let expired = self
            .last_used
            .is_some_and(|last| last.elapsed() >= AUTO_LOCK);
        if expired {
            self.lock();
        }
        expired
    }

    pub fn containers(&mut self) -> Result<Vec<ContainerView>> {
        self.require_unlocked()?;
        let mut views = Vec::with_capacity(self.containers.len());
        for container in &self.containers {
            let items = fs::read_dir(self.entries_dir(&container.id))
                .context("не удалось прочитать записи контейнера")?;
            let mut entries = 0;
            for item in items {
                let item = item.context("не удалось прочитать записи контейнера")?;
                if item.file_type()?.is_file()
                    && item
                        .file_name()
                        .to_str()
                        .and_then(|name| name.strip_suffix(".json"))
                        .is_some_and(valid_id)
                {
                    entries += 1;
                }
            }
            views.push(ContainerView {
                id: container.id.clone(),
                name: container.name.clone(),
                entries,
            });
        }
        self.touch();
        Ok(views)
    }

    pub fn create_container(&mut self, name: &str) -> Result<ContainerView> {
        self.require_unlocked()?;
        if self.containers.len() >= MAX_CONTAINERS {
            bail!("Достигнут предел: {MAX_CONTAINERS} контейнеров");
        }
        let name = validate_container_name(name)?;
        let id = new_id();
        let dir = self.root.join("containers").join(&id);
        private_dir(&dir.join("entries"))?;
        let secret = ContainerSecret {
            version: VERSION,
            name: name.clone(),
            key: SecretKey::random().0,
            created_at: now_secs(),
        };
        let key = SecretKey(secret.key);
        if let Err(err) = write_container(&self.root, self.root_key.as_ref(), &id, &secret) {
            let _ = fs::remove_dir_all(&dir);
            return Err(err);
        }
        let view = ContainerView {
            id: id.clone(),
            name,
            entries: 0,
        };
        self.containers.push(Container {
            id,
            name: secret.name.clone(),
            key,
            created_at: secret.created_at,
        });
        self.touch();
        Ok(view)
    }

    pub fn rename_container(&mut self, id: &str, name: &str) -> Result<()> {
        self.require_unlocked()?;
        let name = validate_container_name(name)?;
        let index = self.container_index(id)?;
        let (key, created_at) = {
            let container = &self.containers[index];
            (container.key.0, container.created_at)
        };
        let secret = ContainerSecret {
            version: VERSION,
            name: name.clone(),
            key,
            created_at,
        };
        write_container(&self.root, self.root_key.as_ref(), id, &secret)?;
        self.containers[index].name = name;
        self.touch();
        Ok(())
    }

    /// Удаляет контейнер вместе с его записями. Подтверждение пользователя —
    /// обязанность вызывающего интерфейса; другие контейнеры не затрагиваются.
    pub fn delete_container(&mut self, id: &str) -> Result<()> {
        self.require_unlocked()?;
        let index = self.container_index(id)?;
        fs::remove_dir_all(self.root.join("containers").join(id))
            .context("не удалось удалить контейнер паролей")?;
        self.containers.remove(index);
        self.touch();
        Ok(())
    }

    pub fn save(&mut self, draft: EntryDraft) -> Result<EntrySummary> {
        self.require_unlocked()?;
        validate_draft(&draft)?;
        let origin = normalize_origin(&draft.origin)?;
        self.container_index(&draft.container)?;

        // Повторное сохранение того же логина на том же сайте обновляет запись,
        // а не создаёт неотличимые дубликаты после каждого входа.
        let existing = self.list(None, "")?;
        if draft.id.as_deref().is_some_and(|id| !valid_id(id)) {
            bail!("Некорректный номер записи");
        }
        let duplicate = existing
            .iter()
            .find(|entry| {
                entry.container == draft.container
                    && Some(&entry.id) != draft.id.as_ref()
                    && entry.origin == origin
                    && entry.username == draft.username
            })
            .map(|entry| entry.id.clone());
        if draft.id.is_some() && duplicate.is_some() {
            bail!("Такой логин уже сохранён на этом сайте");
        }
        let id = draft.id.clone().or(duplicate).unwrap_or_else(new_id);
        let previous = existing
            .iter()
            .find(|entry| entry.container == draft.container && entry.id == id);
        if draft.id.is_some() && previous.is_none() {
            bail!("Изменяемая запись больше не существует");
        }
        if previous.is_none() && existing.len() >= MAX_ENTRIES {
            bail!("Достигнут предел: {MAX_ENTRIES} записей в хранилище");
        }
        let created_at = previous.map_or_else(now_secs, |entry| entry.created_at);
        let entry = Entry {
            version: VERSION,
            id: id.clone(),
            container: draft.container.clone(),
            origin,
            username: draft.username.clone(),
            password: draft.password.clone(),
            note: draft.note.clone(),
            created_at,
            updated_at: now_secs(),
        };
        self.write_entry(&entry)?;
        let summary = EntrySummary::from(&entry);
        self.touch();
        Ok(summary)
    }

    pub fn list(&mut self, container: Option<&str>, query: &str) -> Result<Vec<EntrySummary>> {
        self.require_unlocked()?;
        if query.len() > 256 {
            bail!("Слишком длинный поисковый запрос");
        }
        let ids: Vec<String> = match container {
            Some(id) => {
                self.container_index(id)?;
                vec![id.to_owned()]
            }
            None => self.containers.iter().map(|item| item.id.clone()).collect(),
        };
        let mut entries = Vec::new();
        for id in ids {
            let chunk = self.list_in_container(&id, query)?;
            if entries.len().saturating_add(chunk.len()) > MAX_ENTRIES {
                bail!("Слишком много записей в хранилище паролей");
            }
            entries.extend(chunk);
        }
        entries.sort_by(|a, b| {
            a.origin
                .cmp(&b.origin)
                .then_with(|| a.username.cmp(&b.username))
        });
        self.touch();
        Ok(entries)
    }

    /// Записи для автозаполнения: только точный scheme + host + port, без поддоменов.
    pub fn list_for_origin(&mut self, origin: &str) -> Result<Vec<EntrySummary>> {
        let origin = normalize_origin(origin)?;
        Ok(self
            .list(None, "")?
            .into_iter()
            .filter(|entry| entry.origin == origin)
            .collect())
    }

    /// Пароль возвращается только по отдельному явному запросу записи.
    pub fn get(&mut self, container: &str, id: &str) -> Result<Entry> {
        self.require_unlocked()?;
        let entry = self.read_entry(container, id)?;
        self.touch();
        Ok(entry)
    }

    pub fn delete(&mut self, container: &str, id: &str) -> Result<()> {
        self.require_unlocked()?;
        self.container_index(container)?;
        if !valid_id(id) {
            bail!("Некорректный номер записи");
        }
        let path = self.entry_path(container, id);
        if path.is_file() {
            fs::remove_file(path).context("не удалось удалить запись пароля")?;
        }
        self.touch();
        Ok(())
    }

    fn require_unlocked(&self) -> Result<()> {
        if self.root_key.is_some() {
            Ok(())
        } else {
            bail!("Сначала разблокируйте хранилище мастер-паролем")
        }
    }

    fn touch(&mut self) {
        self.last_used = Some(Instant::now());
    }

    fn container_index(&self, id: &str) -> Result<usize> {
        self.containers
            .iter()
            .position(|container| container.id == id)
            .ok_or_else(|| anyhow!("Контейнер паролей не найден"))
    }

    fn entries_dir(&self, container: &str) -> PathBuf {
        self.root.join("containers").join(container).join("entries")
    }

    fn entry_path(&self, container: &str, id: &str) -> PathBuf {
        self.entries_dir(container).join(format!("{id}.json"))
    }

    fn read_entry(&self, container: &str, id: &str) -> Result<Entry> {
        if !valid_id(id) {
            bail!("Некорректный номер записи");
        }
        let index = self.container_index(container)?;
        let sealed: Sealed = read_json(&self.entry_path(container, id))
            .ok_or_else(|| anyhow!("Запись пароля не найдена или повреждена"))?;
        let mut plaintext = open(
            &self.containers[index].key,
            &entry_aad(container, id),
            &sealed,
        )?;
        let parsed: Result<Entry> =
            serde_json::from_slice(&plaintext).context("повреждено содержимое записи пароля");
        plaintext.zeroize();
        let entry = parsed?;
        if entry.version != VERSION || entry.id != id || entry.container != container {
            bail!("Запись принадлежит другому контейнеру");
        }
        Ok(entry)
    }

    fn write_entry(&self, entry: &Entry) -> Result<()> {
        let index = self.container_index(&entry.container)?;
        let mut plaintext = serde_json::to_vec(entry)?;
        let sealed = seal(
            &self.containers[index].key,
            &entry_aad(&entry.container, &entry.id),
            &plaintext,
        );
        plaintext.zeroize();
        write_json(&self.entry_path(&entry.container, &entry.id), &sealed?)
    }

    fn list_in_container(&self, container: &str, query: &str) -> Result<Vec<EntrySummary>> {
        let query = query.to_lowercase();
        let mut result = Vec::new();
        let dir = self.entries_dir(container);
        let items = fs::read_dir(dir).context("не удалось прочитать папку записей")?;
        let mut seen = 0;
        for item in items {
            let item = item.context("не удалось прочитать запись в папке контейнера")?;
            let name = item.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".json") else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            if !item.file_type()?.is_file() {
                continue;
            }
            if seen >= MAX_ENTRIES {
                bail!("Слишком много записей в хранилище паролей");
            }
            seen += 1;
            let entry = self.read_entry(container, id)?;
            if query.is_empty()
                || entry.origin.to_lowercase().contains(&query)
                || entry.username.to_lowercase().contains(&query)
                || entry.note.to_lowercase().contains(&query)
            {
                result.push(EntrySummary::from(&entry));
            }
        }
        Ok(result)
    }
}

fn validate_new_master(master: &str) -> Result<()> {
    if master.chars().count() < 8 {
        bail!("Мастер-пароль должен содержать не меньше 8 символов");
    }
    if master.len() > MAX_MASTER {
        bail!("Мастер-пароль слишком длинный");
    }
    Ok(())
}

fn validate_container_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
        bail!("Введите название контейнера длиной до 80 символов");
    }
    Ok(name.to_owned())
}

fn validate_draft(draft: &EntryDraft) -> Result<()> {
    if draft.password.is_empty() {
        bail!("Пароль не может быть пустым");
    }
    if draft.origin.len() > MAX_ORIGIN
        || draft.username.len() > MAX_USERNAME
        || draft.password.len() > MAX_PASSWORD
        || draft.note.len() > MAX_NOTE
    {
        bail!("Одно из полей записи слишком длинное");
    }
    Ok(())
}

/// Только http(s) и точный origin. Логин/пароль в адресе не сохраняются.
pub fn normalize_origin(input: &str) -> Result<String> {
    let url = Url::parse(input)
        .map_err(|_| anyhow!("Введите полный адрес сайта с http:// или https://"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("Поддерживаются только обычные адреса http:// и https://");
    }
    let origin = url.origin().ascii_serialization();
    if origin.is_empty() || origin.len() > MAX_ORIGIN || origin == "null" {
        bail!("Не удалось определить сайт записи");
    }
    Ok(origin)
}

/// В отличие от обычных настроек, повреждённый корневой файл не переименовываем:
/// иначе следующий запуск мог бы принять старое хранилище за отсутствующее.
fn read_vault(path: &Path) -> Result<VaultFile> {
    const MAX_VAULT: u64 = 1 << 20;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .context("Хранилище паролей не найдено")?
        .take(MAX_VAULT + 1)
        .read_to_end(&mut bytes)
        .context("Не удалось прочитать хранилище паролей")?;
    if bytes.len() as u64 > MAX_VAULT {
        bail!("Хранилище паролей повреждено: слишком большой корневой файл");
    }
    let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(json).context("Хранилище паролей повреждено")
}

fn derive_key(master: &str, kdf: &Kdf) -> Result<SecretKey> {
    // Параметры из локального файла нельзя использовать без границ: испорченный
    // vault.json иначе мог бы запросить терабайты памяти до проверки пароля.
    if kdf.memory_kib != 19 * 1024 || kdf.iterations != 2 || kdf.lanes != 1 {
        bail!("Неподдерживаемые параметры ключа хранилища");
    }
    let salt = decode_hex(&kdf.salt)?;
    if salt.len() != 16 {
        bail!("Повреждена соль хранилища");
    }
    let params = Params::new(kdf.memory_kib, kdf.iterations, kdf.lanes, Some(32))
        .map_err(|_| anyhow!("Некорректные параметры ключа хранилища"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = SecretKey([0_u8; 32]);
    argon
        .hash_password_into(master.as_bytes(), &salt, &mut key.0)
        .map_err(|_| anyhow!("Не удалось вывести ключ хранилища"))?;
    Ok(key)
}

fn seal(key: &SecretKey, aad: &[u8], plaintext: &[u8]) -> Result<Sealed> {
    let cipher =
        Aes256Gcm::new_from_slice(&key.0).map_err(|_| anyhow!("Некорректный ключ шифрования"))?;
    let mut nonce = [0_u8; 12];
    rand::rng().fill(&mut nonce);
    let data = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| anyhow!("Не удалось зашифровать запись"))?;
    Ok(Sealed {
        nonce: hex(&nonce),
        data: hex(&data),
    })
}

fn open(key: &SecretKey, aad: &[u8], sealed: &Sealed) -> Result<Vec<u8>> {
    let nonce = decode_hex(&sealed.nonce)?;
    if nonce.len() != 12 {
        bail!("Повреждён nonce записи");
    }
    let data = decode_hex(&sealed.data)?;
    let cipher =
        Aes256Gcm::new_from_slice(&key.0).map_err(|_| anyhow!("Некорректный ключ шифрования"))?;
    cipher
        .decrypt(Nonce::from_slice(&nonce), Payload { msg: &data, aad })
        .map_err(|_| anyhow!("Не удалось расшифровать запись: неверный ключ или данные изменены"))
}

fn write_container(
    root: &Path,
    root_key: Option<&SecretKey>,
    id: &str,
    secret: &ContainerSecret,
) -> Result<()> {
    let root_key = root_key.ok_or_else(|| anyhow!("Хранилище закрыто"))?;
    let mut plaintext = serde_json::to_vec(secret)?;
    let sealed = seal(root_key, &container_aad(id), &plaintext);
    plaintext.zeroize();
    write_json(
        &root.join("containers").join(id).join("container.json"),
        &sealed?,
    )
}

fn read_containers(root: &Path, root_key: &SecretKey) -> Result<Vec<Container>> {
    let dir = root.join("containers");
    let items = fs::read_dir(dir).context("не удалось прочитать контейнеры паролей")?;
    let mut containers = Vec::new();
    for item in items {
        let item = item.context("не удалось прочитать контейнер паролей")?;
        let id = item.file_name().to_string_lossy().into_owned();
        if !valid_id(&id) {
            continue;
        }
        if !item.file_type()?.is_dir() {
            continue;
        }
        if containers.len() >= MAX_CONTAINERS {
            bail!("Слишком много контейнеров паролей");
        }
        let sealed: Sealed = read_json(&item.path().join("container.json"))
            .ok_or_else(|| anyhow!("Контейнер паролей повреждён"))?;
        let mut plaintext = open(root_key, &container_aad(&id), &sealed)?;
        let parsed: Result<ContainerSecret> =
            serde_json::from_slice(&plaintext).context("Повреждены метаданные контейнера");
        plaintext.zeroize();
        let secret = parsed?;
        if secret.version != VERSION {
            bail!("Эта версия контейнера паролей не поддерживается");
        }
        containers.push(Container {
            id,
            name: secret.name.clone(),
            key: SecretKey(secret.key),
            created_at: secret.created_at,
        });
    }
    containers.sort_by_key(|container| container.created_at);
    Ok(containers)
}

fn container_aad(id: &str) -> Vec<u8> {
    format!("axiom-password-container-v1:{id}").into_bytes()
}

fn entry_aad(container: &str, id: &str) -> Vec<u8> {
    format!("axiom-password-entry-v1:{container}:{id}").into_bytes()
}

fn new_id() -> String {
    let mut bytes = [0_u8; 16];
    rand::rng().fill(&mut bytes);
    hex(&bytes)
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    result
}

fn decode_hex(text: &str) -> Result<Vec<u8>> {
    let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() || text.len() > 2 * (MAX_NOTE + MAX_PASSWORD + MAX_ORIGIN + 64 * 1024)
    {
        bail!("Повреждены зашифрованные данные");
    }
    let mut result = Vec::with_capacity(text.len() / 2);
    for pair in pairs {
        let high = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| anyhow!("Повреждены зашифрованные данные"))?;
        let low = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| anyhow!("Повреждены зашифрованные данные"))?;
        result.push(((high << 4) | low) as u8);
    }
    Ok(result)
}

/// Генератор использует системный CSPRNG и обязательно включает каждый выбранный класс.
pub fn generate_password(
    length: usize,
    uppercase: bool,
    numbers: bool,
    symbols: bool,
) -> Result<String> {
    if !(8..=128).contains(&length) {
        bail!("Длина пароля — от 8 до 128 символов");
    }
    let mut groups = vec![b"abcdefghijkmnopqrstuvwxyz".as_slice()];
    if uppercase {
        groups.push(b"ABCDEFGHJKLMNPQRSTUVWXYZ");
    }
    if numbers {
        groups.push(b"23456789");
    }
    if symbols {
        groups.push(b"!@#$%^&*()-_=+[]{};:,.?");
    }
    let alphabet: Vec<u8> = groups.concat();
    let mut rng = rand::rng();
    let mut bytes: Vec<u8> = groups
        .iter()
        .map(|group| group[rng.random_range(0..group.len())])
        .collect();
    while bytes.len() < length {
        bytes.push(alphabet[rng.random_range(0..alphabet.len())]);
    }
    for index in (1..bytes.len()).rev() {
        let other = rng.random_range(0..=index);
        bytes.swap(index, other);
    }
    String::from_utf8(bytes).map_err(|_| anyhow!("Не удалось создать пароль"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let unique = format!(
            "axiom-passwords-{name}-{}-{}",
            std::process::id(),
            now_secs()
        );
        let root = std::env::temp_dir().join(unique);
        let _ = fs::remove_dir_all(&root);
        root
    }

    fn draft(container: &str, origin: &str, username: &str, password: &str) -> EntryDraft {
        EntryDraft {
            id: None,
            container: container.to_owned(),
            origin: origin.to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
            note: String::new(),
        }
    }

    #[test]
    fn encrypted_round_trip_and_wrong_master() {
        let root = root("round-trip");
        let profile = root.join("profile");
        let mut store = PasswordStore::new(&profile);
        store.create("correct horse").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let saved = store
            .save(draft(
                &container,
                "https://example.com/login",
                "alice",
                "secret",
            ))
            .unwrap();
        assert_eq!(saved.origin, "https://example.com");
        assert_eq!(store.list(None, "alice").unwrap().len(), 1);
        assert_eq!(store.get(&container, &saved.id).unwrap().password, "secret");

        let disk = fs::read_to_string(store.entry_path(&container, &saved.id)).unwrap();
        assert!(!disk.contains("secret"));
        assert!(!disk.contains("example.com"));
        assert!(!disk.contains("alice"));
        store.lock();
        assert!(store.list(None, "").is_err());
        assert!(store.unlock("wrong password").is_err());
        store.unlock("correct horse").unwrap();
        assert_eq!(store.get(&container, &saved.id).unwrap().password, "secret");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn containers_have_independent_records() {
        let root = root("containers");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let first = store.containers().unwrap()[0].id.clone();
        let second = store.create_container("Работа").unwrap().id;
        store
            .save(draft(&first, "https://example.com", "personal", "one"))
            .unwrap();
        store
            .save(draft(&second, "https://example.com", "work", "two"))
            .unwrap();
        assert_eq!(store.list(Some(&first), "").unwrap().len(), 1);
        assert_eq!(store.list(Some(&second), "").unwrap().len(), 1);
        store.delete_container(&first).unwrap();
        assert!(store.list(Some(&first), "").is_err());
        assert_eq!(store.list(Some(&second), "").unwrap()[0].username, "work");
        store.lock();
        store.unlock("master password").unwrap();
        assert_eq!(store.list(None, "").unwrap().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn duplicate_login_is_updated() {
        let root = root("duplicate");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let first = store
            .save(draft(&container, "https://example.com", "alice", "old"))
            .unwrap();
        let second = store
            .save(draft(&container, "https://example.com/a", "alice", "new"))
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(store.list(None, "").unwrap().len(), 1);
        assert_eq!(store.get(&container, &first.id).unwrap().password, "new");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn origin_matching_is_exact() {
        assert_eq!(
            normalize_origin("https://Example.COM:443/a?b=c").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            normalize_origin("http://example.com:8080/login").unwrap(),
            "http://example.com:8080"
        );
        assert!(normalize_origin("https://user:pass@example.com").is_err());
        assert!(normalize_origin("javascript:alert(1)").is_err());
        assert!(normalize_origin("file:///tmp/password").is_err());
    }

    #[test]
    fn modified_ciphertext_and_kdf_are_rejected() {
        let root = root("tamper");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let saved = store
            .save(draft(&container, "https://example.com", "alice", "secret"))
            .unwrap();
        let path = store.entry_path(&container, &saved.id);
        let mut sealed: Sealed = read_json(&path).unwrap();
        let at = sealed.data.len() - 1;
        let replacement = if sealed.data.as_bytes()[at] == b'0' {
            '1'
        } else {
            '0'
        };
        sealed.data.replace_range(at..=at, &replacement.to_string());
        write_json(&path, &sealed).unwrap();
        assert!(store.get(&container, &saved.id).is_err());

        store.lock();
        let vault_path = store.root.join(ROOT_FILE);
        let mut vault: VaultFile = read_json(&vault_path).unwrap();
        vault.kdf.memory_kib = u32::MAX;
        write_json(&vault_path, &vault).unwrap();
        assert!(store.unlock("master password").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_root_is_preserved_and_cannot_be_replaced() {
        let root = root("malformed-root");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        store.lock();
        let vault = store.root.join(ROOT_FILE);
        fs::write(&vault, b"{broken").unwrap();
        assert!(store.unlock("master password").is_err());
        assert_eq!(fs::read(&vault).unwrap(), b"{broken");
        assert!(store.status().configured);
        assert!(store.create("another password").is_err());
        assert!(store.root.join("containers").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn container_limit_is_enforced_before_writing() {
        let root = root("container-limit");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        store.containers = (0..MAX_CONTAINERS)
            .map(|_| Container {
                id: new_id(),
                name: "test".to_owned(),
                key: SecretKey::random(),
                created_at: 0,
            })
            .collect();
        assert!(store.create_container("Лишний").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_entries_directory_is_an_error_not_an_empty_list() {
        let root = root("missing-directory");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        fs::remove_dir_all(store.entries_dir(&container)).unwrap();
        assert!(store.list(None, "").is_err());
        assert!(store.containers().is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn generated_password_has_selected_classes() {
        let password = generate_password(32, true, true, true).unwrap();
        assert_eq!(password.chars().count(), 32);
        assert!(password.bytes().any(|byte| byte.is_ascii_lowercase()));
        assert!(password.bytes().any(|byte| byte.is_ascii_uppercase()));
        assert!(password.bytes().any(|byte| byte.is_ascii_digit()));
        assert!(password.bytes().any(|byte| !byte.is_ascii_alphanumeric()));
        assert!(generate_password(7, true, true, true).is_err());
    }
}
