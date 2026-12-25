//! Локальный менеджер паролей с отдельными зашифрованными контейнерами.
//!
//! На диске нет открытых адресов, логинов и названий контейнеров. Случайный секрет
//! из системного хранилища (в старом формате — мастер-пароль) через Argon2id открывает случайный корневой ключ, тот — независимые ключи
//! контейнеров, а ключами контейнеров зашифрованы отдельные файлы записей.
//! Ни один метод этого модуля не делает сетевых запросов.
//!
//! Испорченный файл контейнера или записи не закрывает всё хранилище: его
//! откладываем рядом с расширением `.bad`, остальное читается как обычно.
//! Строго только с корневым ключом (`vault.json`): без него не открыть ничего.

use std::{
    fs,
    io::{self, Read},
    ops::RangeInclusive,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use aes_gcm::{
    Aes256Gcm, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::{Zeroize, ZeroizeOnDrop};

use super::{now_secs, private_dir, write_json};

pub mod browsers;
mod system_key;
mod transfer;

pub use transfer::{ImportReport, read_csv};

const VERSION: u8 = 1;
const ROOT_FILE: &str = "vault.json";
const ROOT_AAD: &[u8] = b"axiom-password-root-v1";
const DEFAULT_CONTAINER: &str = "Личные";
const AUTO_LOCK: Duration = Duration::from_secs(15 * 60);
const MAX_CONTAINERS: usize = 128;
const MAX_ENTRIES: usize = 10_000;
const MIN_MASTER: usize = 10;
const MAX_MASTER: usize = 1024;
const MAX_ORIGIN: usize = 2048;
const MAX_USERNAME: usize = 1024;
const MAX_PASSWORD: usize = 4096;
const MAX_NOTE: usize = 8192;
/// Самая длинная расшифрованная запись. serde_json пишет управляющий символ
/// как `\u00XX`: байт поля превращается максимум в шесть. Запас — на ключи JSON,
/// номера записи и контейнера, время.
const MAX_PLAINTEXT: usize = 6 * (MAX_ORIGIN + MAX_USERNAME + MAX_PASSWORD + MAX_NOTE) + 4096;
/// Шифртекст длиннее открытого текста на 16 байт тега, в файле он в hex.
const MAX_SEALED_HEX: usize = 2 * (MAX_PLAINTEXT + 16);
/// Файл записи целиком, с JSON вокруг hex: больше не читаем.
const MAX_SEALED_FILE: u64 = MAX_SEALED_HEX as u64 + 4096;

/// Argon2id для новых хранилищ и для усиления старых при разблокировке.
const KDF_MEMORY_KIB: u32 = 64 * 1024;
const KDF_ITERATIONS: u32 = 3;
const KDF_LANES: u32 = 4;
/// Что принимаем из `vault.json`. Испорченный файл иначе мог бы запросить
/// терабайты памяти ещё до проверки пароля; первые хранилища (19 МиБ, 2 прохода,
/// 1 поток) в эти границы входят.
const KDF_MEMORY_RANGE: RangeInclusive<u32> = 19 * 1024..=1024 * 1024;
const KDF_ITERATIONS_RANGE: RangeInclusive<u32> = 1..=10;
const KDF_LANES_RANGE: RangeInclusive<u32> = 1..=16;

#[derive(Zeroize, ZeroizeOnDrop)]
struct SecretKey([u8; 32]);

impl SecretKey {
    fn random() -> Self {
        Self(random())
    }
}

/// Случайные байты от системы. Без них ключи, nonce и номера записей создавать
/// нельзя: такой отказ ОС не исправить, и лучше остановиться, чем взять
/// предсказуемые байты.
fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0_u8; N];
    if let Err(err) = getrandom::fill(&mut bytes) {
        panic!("система не выдала случайные числа: {err}");
    }
    bytes
}

/// Равномерно случайное число от 0 до `n - 1` (`n` — до 256): байты, на которые
/// `n` не делится нацело, отбрасываются, иначе первые значения выпадали бы чаще.
fn random_below(n: usize) -> usize {
    debug_assert!((1..=256).contains(&n));
    let limit = 256 - 256 % n;
    loop {
        let [byte] = random::<1>();
        if usize::from(byte) < limit {
            return usize::from(byte) % n;
        }
    }
}

/// Секрет из интерфейса для переноса или копирования: в `Debug` не печатается, при сбросе затирается.
#[derive(Default, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Отдаёт саму строку: дальше затирать её — забота получателя.
    pub fn take(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("[redacted]")
    }
}

#[cfg(test)]
impl From<&str> for Secret {
    fn from(text: &str) -> Self {
        Self(text.to_owned())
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

impl Kdf {
    /// Параметры по умолчанию и новая случайная соль.
    fn fresh() -> Self {
        let salt: [u8; 16] = random();
        Self {
            salt: hex(&salt),
            // Разблокировка — доли секунды, а перебор паролей на видеокарте
            // упирается в 64 МиБ памяти на каждую попытку.
            memory_kib: KDF_MEMORY_KIB,
            iterations: KDF_ITERATIONS,
            lanes: KDF_LANES,
        }
    }

    /// Слабее нынешних параметров: такое хранилище усиливаем при разблокировке.
    fn weak(&self) -> bool {
        self.memory_kib < KDF_MEMORY_KIB || self.iterations < KDF_ITERATIONS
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
    pub legacy: bool,
    pub unlocked: bool,
    pub auto_lock_minutes: u64,
    /// Повреждённые контейнеры и записи, отложенные в `.bad` с разблокировки.
    pub damaged: usize,
    /// Сейчас не прочитаны (заняты другой программой, нет прав, записаны более
    /// новой версией): остались на месте и в списке не видны.
    pub unreadable: usize,
}

#[derive(Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct EntryDraft {
    pub id: Option<String>,
    pub container: String,
    pub origin: String,
    pub username: String,
    /// У существующей записи (`id`) пустой пароль значит «не менять».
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

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Zeroize)]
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

/// Почему файл контейнера или записи не прочитан.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// Файла нет (удалили между списком и чтением).
    Missing,
    /// Не открылся или не прочитался: занят, нет прав. Остаётся на месте.
    Unreadable,
    /// Записан более новой версией Axiom: не трогаем.
    Newer,
    /// Испорчен: не JSON, не расшифровывается, чужой номер. Откладываем в `.bad`.
    Damaged,
}

/// Состояние одного хранилища профиля. Пароли и заметки расшифровываются только
/// по запросу записи; в памяти, пока хранилище открыто, — лишь сайт и логин каждой
/// записи ([`PasswordStore::index`]).
pub struct PasswordStore {
    root: PathBuf,
    root_key: Option<SecretKey>,
    containers: Vec<Container>,
    /// Последнее действие по монотонным и по настенным часам.
    last_used: Option<(Instant, SystemTime)>,
    /// Отложено в `.bad` с разблокировки.
    set_aside: usize,
    /// Контейнеры, не прочитанные при разблокировке.
    skipped_containers: usize,
    /// Записи, не прочитанные при последнем полном списке.
    skipped_entries: usize,
    /// Сайт и логин каждой записи, прочитанные один раз после разблокировки: список,
    /// записи сайта для автозаполнения и поиск повторов не расшифровывают заново все
    /// файлы. `None` — ещё не читали (или есть непрочитанные: тогда читаем заново).
    index: Option<Vec<EntrySummary>>,
}

impl PasswordStore {
    pub fn new(profile_root: &Path) -> Self {
        Self {
            root: profile_root.join("passwords"),
            root_key: None,
            containers: Vec::new(),
            last_used: None,
            set_aside: 0,
            skipped_containers: 0,
            skipped_entries: 0,
            index: None,
        }
    }

    pub fn status(&self) -> Status {
        Status {
            // Даже повреждённое или отложенное старое хранилище нельзя предложить
            // молча заменить новым: контейнеры откроются только прежним ключом.
            configured: self.root.join(ROOT_FILE).is_file()
                || self.root.join("vault.json.bad").is_file()
                || self.root.join("containers").exists(),
            legacy: self.profile_root().join("passwords/vault.json").is_file()
                && !self.root.join("imported.json").is_file(),
            unlocked: self.root_key.is_some(),
            auto_lock_minutes: AUTO_LOCK.as_secs() / 60,
            damaged: self.set_aside,
            unreadable: self.skipped_containers + self.skipped_entries,
        }
    }

    /// Папка профиля Axiom, в которой лежит хранилище.
    pub fn profile_root(&self) -> PathBuf {
        self.root
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    pub fn is_unlocked(&self) -> bool {
        self.root_key.is_some()
    }

    /// Создаёт новое хранилище. Существующее никогда не перезаписывается.
    pub fn create(&mut self, master: &str) -> Result<()> {
        validate_new_master(master)?;
        if self.status().configured || !self.blank_root()? {
            bail!("Хранилище паролей уже создано или содержит данные прежнего хранилища");
        }
        // Недописанный vault.json от создания, прерванного сбоем.
        let _ = fs::remove_file(self.root.join("vault.json.tmp"));
        private_dir(&self.root).context("не удалось создать папку паролей")?;

        let created: Result<()> = (|| {
            let root_key = SecretKey::random();
            let kdf = Kdf::fresh();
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

            // Сбой после этой строки не страшен: при разблокировке хранилища
            // без контейнеров основной контейнер создаётся заново.
            self.root_key = Some(root_key);
            self.touch();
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

    /// Папки нет, она пуста или в ней только недописанный `vault.json.tmp`.
    fn blank_root(&self) -> Result<bool> {
        let items = match fs::read_dir(&self.root) {
            Ok(items) => items,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(err) => return Err(err).context("не удалось прочитать папку паролей"),
        };
        for item in items {
            if item?.file_name() != "vault.json.tmp" {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn unlock(&mut self, master: &str) -> Result<()> {
        if master.is_empty() || master.len() > MAX_MASTER {
            bail!("Неверный мастер-пароль");
        }
        let vault = read_vault(&self.root.join(ROOT_FILE))?;
        if vault.version != VERSION {
            bail!("Эта версия хранилища паролей не поддерживается");
        }
        let root_key = open_root(master, &vault)?;

        self.lock();
        let containers = self.root.join("containers");
        sweep(&containers);
        let loaded = read_containers(&containers, &root_key)?;
        self.root_key = Some(root_key);
        self.containers = loaded.containers;
        self.set_aside = loaded.damaged;
        self.skipped_containers = loaded.unreadable;
        self.touch();

        // Хранилище без контейнеров: создание прервалось после vault.json или
        // единственный контейнер оказался повреждён. Записям нужно куда-то лечь.
        if self.containers.is_empty()
            && self.skipped_containers == 0
            && let Err(err) = self.create_container(DEFAULT_CONTAINER)
        {
            eprintln!("пароли: не удалось создать основной контейнер: {err:#}");
        }
        if vault.kdf.weak()
            && let Err(err) = self.rewrap(master)
        {
            eprintln!("пароли: не удалось усилить ключ хранилища: {err:#}");
        }
        Ok(())
    }

    /// Перешифровывает корневой ключ с нынешними параметрами Argon2id и новой
    /// солью. vault.json заменяется атомарно: сбой оставит прежний файл.
    fn rewrap(&self, master: &str) -> Result<()> {
        let root_key = self
            .root_key
            .as_ref()
            .ok_or_else(|| anyhow!("Хранилище закрыто"))?;
        let kdf = Kdf::fresh();
        let wrapping_key = derive_key(master, &kdf)?;
        let root = seal(&wrapping_key, ROOT_AAD, &root_key.0)?;
        write_json(
            &self.root.join(ROOT_FILE),
            &VaultFile {
                version: VERSION,
                kdf,
                root,
            },
        )
    }

    /// Сверка ключа ОС перед экспортом: он должен открыть тот же
    /// корневой ключ, которым открыто хранилище сейчас.
    pub fn verify_master(&mut self, master: &str) -> Result<()> {
        self.require_unlocked()?;
        let wrong = || anyhow!("Системный ключ не подходит к хранилищу");
        if master.is_empty() || master.len() > MAX_MASTER {
            return Err(wrong());
        }
        let vault = read_vault(&self.root.join(ROOT_FILE))?;
        let key = open_root(master, &vault).map_err(|_| wrong())?;
        if self
            .root_key
            .as_ref()
            .is_none_or(|current| current.0 != key.0)
        {
            return Err(wrong());
        }
        self.touch();
        Ok(())
    }

    pub fn lock(&mut self) {
        self.root_key = None;
        self.containers.clear();
        self.last_used = None;
        self.set_aside = 0;
        self.skipped_containers = 0;
        self.skipped_entries = 0;
        self.forget_index();
    }

    /// Возвращает `true`, если хранилище только что закрылось по таймеру.
    pub fn lock_if_idle(&mut self) -> bool {
        let expired = self.last_used.is_some_and(|(at, wall)| {
            idle_expired(at, wall, Instant::now(), SystemTime::now(), AUTO_LOCK)
        });
        if expired {
            self.lock();
        }
        expired
    }

    pub fn containers(&mut self) -> Result<Vec<ContainerView>> {
        self.require_unlocked()?;
        self.index()?;
        let index = self.index.as_deref().unwrap_or_default();
        let views = self
            .containers
            .iter()
            .map(|container| ContainerView {
                id: container.id.clone(),
                name: container.name.clone(),
                entries: index
                    .iter()
                    .filter(|entry| entry.container == container.id)
                    .count(),
            })
            .collect();
        self.touch();
        Ok(views)
    }

    pub fn create_container(&mut self, name: &str) -> Result<ContainerView> {
        self.add_container(name, new_id())
    }

    fn add_container(&mut self, name: &str, id: String) -> Result<ContainerView> {
        self.require_unlocked()?;
        if self.containers.len() >= MAX_CONTAINERS {
            bail!("Достигнут предел: {MAX_CONTAINERS} контейнеров");
        }
        let name = validate_container_name(name)?;
        let parent = self.root.join("containers");
        // Контейнер собирается под именем, которое не похоже на номер, и только
        // готовым переименовывается: сбой посередине не оставит полуконтейнер.
        let building = parent.join(format!("{id}.creating"));
        let secret = ContainerSecret {
            version: VERSION,
            name: name.clone(),
            key: SecretKey::random().0,
            created_at: now_secs(),
        };
        let key = SecretKey(secret.key);
        let built: Result<()> = (|| {
            private_dir(&parent)?;
            private_dir(&building)?;
            private_dir(&building.join("entries"))?;
            write_container(&building, self.root_key.as_ref(), &id, &secret)?;
            fs::rename(&building, parent.join(&id))?;
            Ok(())
        })();
        if let Err(err) = built {
            let _ = fs::remove_dir_all(&building);
            return Err(err.context("не удалось создать контейнер паролей"));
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
        write_container(
            &self.root.join("containers").join(id),
            self.root_key.as_ref(),
            id,
            &secret,
        )?;
        self.containers[index].name = name;
        self.touch();
        Ok(())
    }

    /// Удаляет контейнер вместе с его записями. Подтверждение пользователя —
    /// обязанность вызывающего интерфейса; другие контейнеры не затрагиваются.
    pub fn delete_container(&mut self, id: &str) -> Result<()> {
        self.require_unlocked()?;
        let index = self.container_index(id)?;
        let containers = self.root.join("containers");
        // Сначала переименование — одно атомарное действие: контейнер пропадает
        // целиком. Недоудалённые остатки убирает следующая разблокировка.
        let doomed = containers.join(format!("{id}.deleting"));
        let _ = fs::remove_dir_all(&doomed);
        fs::rename(containers.join(id), &doomed).context("не удалось удалить контейнер паролей")?;
        self.containers.remove(index);
        if let Some(index) = &mut self.index {
            index.retain(|entry| entry.container != id);
        }
        if let Err(err) = fs::remove_dir_all(&doomed) {
            eprintln!("пароли: остатки удалённого контейнера уберём позже: {err}");
        }
        self.touch();
        Ok(())
    }

    pub fn save(&mut self, draft: EntryDraft) -> Result<EntrySummary> {
        self.require_unlocked()?;
        // В открытой для правки записи пароль мог уже скрыться из формы:
        // пустое поле у существующей записи значит «пароль не менять».
        let keep_password = draft.id.is_some() && draft.password.is_empty();
        if draft.password.is_empty() && !keep_password {
            bail!("Пароль не может быть пустым");
        }
        validate_lengths(&draft)?;
        let origin = normalize_origin(&draft.origin)?;
        let index = self.container_index(&draft.container)?;

        // Повторное сохранение того же логина на том же сайте обновляет запись,
        // а не создаёт неотличимые дубликаты после каждого входа.
        if draft.id.as_deref().is_some_and(|id| !valid_id(id)) {
            bail!("Некорректный номер записи");
        }
        let existing = self.index()?;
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
        let username = draft.username.clone();
        let password = if keep_password {
            self.load_entry(index, &id)
                .map_err(|_| anyhow!("Не удалось прочитать прежний пароль записи"))?
                .password
                .clone()
        } else {
            draft.password.clone()
        };
        let entry = Entry {
            version: VERSION,
            id: id.clone(),
            container: draft.container.clone(),
            origin,
            username,
            password,
            note: draft.note.clone(),
            created_at,
            updated_at: now_secs(),
        };
        self.write_entry(&entry)?;
        let summary = EntrySummary::from(&entry);
        self.indexed(summary.clone());
        self.touch();
        Ok(summary)
    }

    pub fn list(&mut self, container: Option<&str>, query: &str) -> Result<Vec<EntrySummary>> {
        self.require_unlocked()?;
        if query.len() > 256 {
            bail!("Слишком длинный поисковый запрос");
        }
        if let Some(id) = container {
            self.container_index(id)?;
        }
        // Что-то не прочиталось (файл был занят): полный список читает папки заново,
        // и такие записи появляются, как только прочитаются.
        if container.is_none() && self.skipped_entries > 0 {
            self.forget_index();
        }
        let query = query.to_lowercase();
        let mut entries: Vec<EntrySummary> = self
            .index()?
            .iter()
            .filter(|entry| container.is_none_or(|id| entry.container == id))
            .cloned()
            .collect();
        if !query.is_empty() {
            // Сайт и логин — из памяти; заметку читаем из записи, только если по
            // ним не нашлось.
            let mut found = Vec::with_capacity(entries.len());
            for entry in entries {
                let matches = entry.origin.to_lowercase().contains(&query)
                    || entry.username.to_lowercase().contains(&query)
                    || self.container_index(&entry.container).is_ok_and(|index| {
                        self.load_entry(index, &entry.id)
                            .is_ok_and(|full| full.note.to_lowercase().contains(&query))
                    });
                if matches {
                    found.push(entry);
                }
            }
            entries = found;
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
        self.require_unlocked()?;
        let origin = normalize_origin(origin)?;
        let entries = self
            .index()?
            .iter()
            .filter(|entry| entry.origin == origin)
            .cloned()
            .collect();
        self.touch();
        Ok(entries)
    }

    /// Пароль возвращается только по отдельному явному запросу записи.
    pub fn get(&mut self, container: &str, id: &str) -> Result<Entry> {
        self.require_unlocked()?;
        if !valid_id(id) {
            bail!("Некорректный номер записи");
        }
        let index = self.container_index(container)?;
        let entry = match self.load_entry(index, id) {
            Ok(entry) => entry,
            Err(Fault::Missing) => {
                self.unindexed(id);
                bail!("Запись пароля не найдена")
            }
            Err(Fault::Unreadable) => {
                bail!("Не удалось прочитать запись пароля: файл занят. Попробуйте ещё раз")
            }
            Err(Fault::Newer) => bail!("Запись сохранена более новой версией Axiom"),
            Err(Fault::Damaged) => {
                let moved = self.set_entry_aside(container, id);
                self.unindexed(id);
                bail!(
                    "Запись пароля повреждена{}",
                    if moved { " и отложена" } else { "" }
                )
            }
        };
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
        self.unindexed(id);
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
        self.last_used = Some((Instant::now(), SystemTime::now()));
    }

    /// Чтение, которое не продлевает автоблокировку. Так проверяется, сохранён ли
    /// уже логин из формы страницы: иначе сайт, отправляя форму раз за разом,
    /// держал бы хранилище открытым.
    pub fn without_touch<T>(&mut self, read: impl FnOnce(&mut Self) -> T) -> T {
        let last_used = self.last_used;
        let result = read(self);
        if self.root_key.is_some() {
            self.last_used = last_used;
        }
        result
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

    fn load_entry(&self, index: usize, id: &str) -> Result<Entry, Fault> {
        let container = &self.containers[index];
        let sealed = read_sealed(&self.entry_path(&container.id, id))?;
        let mut plaintext = open(&container.key, &entry_aad(&container.id, id), &sealed)
            .map_err(|_| Fault::Damaged)?;
        let parsed: Result<Entry, _> = serde_json::from_slice(&plaintext);
        plaintext.zeroize();
        let entry = parsed.map_err(|_| Fault::Damaged)?;
        if entry.version > VERSION {
            return Err(Fault::Newer);
        }
        if entry.version != VERSION || entry.id != id || entry.container != container.id {
            return Err(Fault::Damaged);
        }
        Ok(entry)
    }

    /// Откладывает файл записи в `<номер>.json.bad`; `true`, если получилось.
    fn set_entry_aside(&mut self, container: &str, id: &str) -> bool {
        let moved = set_aside(&self.entry_path(container, id));
        if moved {
            self.set_aside += 1;
        }
        moved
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

    /// Сайт и логин всех записей: из памяти, а в первый раз после разблокировки —
    /// из файлов (каждая запись расшифровывается один раз).
    fn index(&mut self) -> Result<&Vec<EntrySummary>> {
        if self.index.is_none() {
            let ids: Vec<String> = self.containers.iter().map(|item| item.id.clone()).collect();
            let mut entries = Vec::new();
            let mut skipped = 0;
            for id in ids {
                let chunk = self.scan_container(&id, &mut skipped)?;
                if entries.len().saturating_add(chunk.len()) > MAX_ENTRIES {
                    bail!("Слишком много записей в хранилище паролей");
                }
                entries.extend(chunk);
            }
            self.skipped_entries = skipped;
            self.index = Some(entries);
        }
        self.index
            .as_ref()
            .ok_or_else(|| anyhow!("Сначала разблокируйте хранилище мастер-паролем"))
    }

    fn forget_index(&mut self) {
        if let Some(mut index) = self.index.take() {
            index.zeroize();
        }
    }

    /// Запись сохранена: в памяти её сайт и логин — новые.
    fn indexed(&mut self, summary: EntrySummary) {
        let Some(index) = &mut self.index else {
            return;
        };
        match index.iter_mut().find(|entry| entry.id == summary.id) {
            Some(entry) => *entry = summary,
            None => index.push(summary),
        }
    }

    fn unindexed(&mut self, id: &str) {
        if let Some(index) = &mut self.index {
            index.retain(|entry| entry.id != id);
        }
    }

    /// Записи одного контейнера. Испорченные откладываются, непрочитанные
    /// считаются в `skipped`; ни те ни другие не мешают показать остальные.
    fn scan_container(
        &mut self,
        container: &str,
        skipped: &mut usize,
    ) -> Result<Vec<EntrySummary>> {
        let index = self.container_index(container)?;
        let mut result = Vec::new();
        let Ok(items) = fs::read_dir(self.entries_dir(container)) else {
            *skipped += 1;
            return Ok(result);
        };
        let mut seen = 0;
        for item in items {
            let Ok(item) = item else {
                *skipped += 1;
                continue;
            };
            let name = item.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            match item.file_type() {
                Ok(kind) if kind.is_file() => {}
                Ok(_) => continue,
                Err(_) => {
                    *skipped += 1;
                    continue;
                }
            }
            if seen >= MAX_ENTRIES {
                bail!("Слишком много записей в хранилище паролей");
            }
            seen += 1;
            match self.load_entry(index, id) {
                Ok(entry) => result.push(EntrySummary::from(&entry)),
                Err(Fault::Missing) => {}
                Err(Fault::Damaged) => {
                    if !self.set_entry_aside(container, id) {
                        *skipped += 1;
                    }
                }
                Err(Fault::Unreadable | Fault::Newer) => *skipped += 1,
            }
        }
        Ok(result)
    }
}

/// Простой по монотонным часам или по настенным. `Instant` на Linux стоит,
/// пока компьютер спит, а настенные часы идут и во сне: после ночи в спящем
/// режиме хранилище должно оказаться закрытым, а не открытым ещё 15 минут.
fn idle_expired(
    at: Instant,
    wall: SystemTime,
    now: Instant,
    now_wall: SystemTime,
    limit: Duration,
) -> bool {
    now.saturating_duration_since(at) >= limit
        || now_wall
            .duration_since(wall)
            .is_ok_and(|idle| idle >= limit)
}

fn validate_new_master(master: &str) -> Result<()> {
    if master.chars().count() < MIN_MASTER {
        bail!("Мастер-пароль должен содержать не меньше {MIN_MASTER} символов");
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

fn validate_lengths(draft: &EntryDraft) -> Result<()> {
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

/// Корневой ключ из vault.json: мастер-пароль → Argon2id → AES-GCM.
fn open_root(master: &str, vault: &VaultFile) -> Result<SecretKey> {
    let wrapping_key = derive_key(master, &vault.kdf)?;
    let mut root_bytes = open(&wrapping_key, ROOT_AAD, &vault.root)
        .map_err(|_| anyhow!("Неверный мастер-пароль или повреждённое хранилище"))?;
    let root_array: Result<[u8; 32], _> = root_bytes.as_slice().try_into();
    root_bytes.zeroize();
    root_array
        .map(SecretKey)
        .map_err(|_| anyhow!("Повреждён корневой ключ хранилища"))
}

/// Файл записи или контейнера: JSON с nonce и шифртекстом в hex.
fn read_sealed(path: &Path) -> Result<Sealed, Fault> {
    let file = fs::File::open(path).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            Fault::Missing
        } else {
            Fault::Unreadable
        }
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_SEALED_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Fault::Unreadable)?;
    if bytes.len() as u64 > MAX_SEALED_FILE {
        return Err(Fault::Damaged);
    }
    let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(json).map_err(|_| Fault::Damaged)
}

/// Откладывает повреждённый файл или папку рядом: `<имя>.bad` (занято — `.bad2`…).
/// Отложенное не похоже на номер записи или контейнера, и список его не видит,
/// а достать его руками можно. `true`, если переименование удалось.
fn set_aside(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    for attempt in 1..=16 {
        let suffix = if attempt == 1 {
            ".bad".to_owned()
        } else {
            format!(".bad{attempt}")
        };
        let target = path.with_file_name(format!("{name}{suffix}"));
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        return match fs::rename(path, &target) {
            Ok(()) => {
                eprintln!(
                    "пароли: {} повреждён, отложен в {}",
                    path.display(),
                    target.display()
                );
                true
            }
            Err(_) => false,
        };
    }
    false
}

/// Убирает недоделанное: контейнеры, удаление или создание которых прервалось.
fn sweep(containers: &Path) {
    let Ok(items) = fs::read_dir(containers) else {
        return;
    };
    for item in items.flatten() {
        let name = item.file_name();
        let name = name.to_string_lossy();
        let leftover = [".deleting", ".creating"]
            .into_iter()
            .any(|suffix| name.strip_suffix(suffix).is_some_and(valid_id));
        if leftover && item.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = fs::remove_dir_all(item.path());
        }
    }
}

fn derive_key(master: &str, kdf: &Kdf) -> Result<SecretKey> {
    // Параметры из локального файла нельзя использовать без границ: испорченный
    // vault.json иначе мог бы запросить терабайты памяти до проверки пароля.
    if !KDF_MEMORY_RANGE.contains(&kdf.memory_kib)
        || !KDF_ITERATIONS_RANGE.contains(&kdf.iterations)
        || !KDF_LANES_RANGE.contains(&kdf.lanes)
    {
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
    let nonce: [u8; 12] = random();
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

/// Метаданные контейнера в его папку `dir` (атомарно, через временный файл).
fn write_container(
    dir: &Path,
    root_key: Option<&SecretKey>,
    id: &str,
    secret: &ContainerSecret,
) -> Result<()> {
    let root_key = root_key.ok_or_else(|| anyhow!("Хранилище закрыто"))?;
    let mut plaintext = serde_json::to_vec(secret)?;
    let sealed = seal(root_key, &container_aad(id), &plaintext);
    plaintext.zeroize();
    write_json(&dir.join("container.json"), &sealed?)
}

struct Loaded {
    containers: Vec<Container>,
    /// Отложено в `.bad`.
    damaged: usize,
    /// Не прочитано и оставлено на месте.
    unreadable: usize,
}

fn read_containers(dir: &Path, root_key: &SecretKey) -> Result<Loaded> {
    let mut loaded = Loaded {
        containers: Vec::new(),
        damaged: 0,
        unreadable: 0,
    };
    let items = match fs::read_dir(dir) {
        Ok(items) => items,
        // Создание хранилища прервалось до первого контейнера.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(loaded),
        Err(err) => return Err(err).context("не удалось прочитать контейнеры паролей"),
    };
    for item in items {
        let Ok(item) = item else {
            loaded.unreadable += 1;
            continue;
        };
        let id = item.file_name().to_string_lossy().into_owned();
        if !valid_id(&id) {
            continue;
        }
        match item.file_type() {
            Ok(kind) if kind.is_dir() => {}
            Ok(_) => continue,
            Err(_) => {
                loaded.unreadable += 1;
                continue;
            }
        }
        if loaded.containers.len() >= MAX_CONTAINERS {
            bail!("Слишком много контейнеров паролей");
        }
        match read_container(&item.path(), &id, root_key) {
            Ok(container) => loaded.containers.push(container),
            Err(Fault::Damaged | Fault::Missing) => {
                if set_aside(&item.path()) {
                    loaded.damaged += 1;
                } else {
                    loaded.unreadable += 1;
                }
            }
            Err(Fault::Unreadable | Fault::Newer) => loaded.unreadable += 1,
        }
    }
    loaded
        .containers
        .sort_by_key(|container| container.created_at);
    Ok(loaded)
}

/// Один контейнер. Без container.json или без папки записей он испорчен:
/// пустым его не показываем, чтобы потеря записей не выглядела как «их нет».
fn read_container(dir: &Path, id: &str, root_key: &SecretKey) -> Result<Container, Fault> {
    let sealed = read_sealed(&dir.join("container.json"))?;
    let mut plaintext = open(root_key, &container_aad(id), &sealed).map_err(|_| Fault::Damaged)?;
    let parsed: Result<ContainerSecret, _> = serde_json::from_slice(&plaintext);
    plaintext.zeroize();
    let secret = parsed.map_err(|_| Fault::Damaged)?;
    if secret.version > VERSION {
        return Err(Fault::Newer);
    }
    if secret.version != VERSION {
        return Err(Fault::Damaged);
    }
    match fs::metadata(dir.join("entries")) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(Fault::Damaged),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Err(Fault::Damaged),
        Err(_) => return Err(Fault::Unreadable),
    }
    Ok(Container {
        id: id.to_owned(),
        name: secret.name.clone(),
        key: SecretKey(secret.key),
        created_at: secret.created_at,
    })
}

fn container_aad(id: &str) -> Vec<u8> {
    format!("axiom-password-container-v1:{id}").into_bytes()
}

fn entry_aad(container: &str, id: &str) -> Vec<u8> {
    format!("axiom-password-entry-v1:{container}:{id}").into_bytes()
}

fn new_id() -> String {
    hex(&random::<16>())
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
    if !remainder.is_empty() || text.len() > MAX_SEALED_HEX {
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
    let mut bytes: Vec<u8> = groups
        .iter()
        .map(|group| group[random_below(group.len())])
        .collect();
    while bytes.len() < length {
        bytes.push(alphabet[random_below(alphabet.len())]);
    }
    for index in (1..bytes.len()).rev() {
        bytes.swap(index, random_below(index + 1));
    }
    String::from_utf8(bytes).map_err(|_| anyhow!("Не удалось создать пароль"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::storage::read_json;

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

    pub(super) fn draft(
        container: &str,
        origin: &str,
        username: &str,
        password: &str,
    ) -> EntryDraft {
        EntryDraft {
            id: None,
            container: container.to_owned(),
            origin: origin.to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
            note: String::new(),
        }
    }

    /// Хранилище в формате первых сборок: Argon2id 19 МиБ, 2 прохода, 1 поток.
    fn write_old_vault(store: &PasswordStore, master: &str) -> String {
        let mut kdf = Kdf::fresh();
        kdf.memory_kib = 19 * 1024;
        kdf.iterations = 2;
        kdf.lanes = 1;
        let salt = kdf.salt.clone();
        let wrapping = derive_key(master, &kdf).unwrap();
        let root = seal(&wrapping, ROOT_AAD, &store.root_key.as_ref().unwrap().0).unwrap();
        write_json(
            &store.root.join(ROOT_FILE),
            &VaultFile {
                version: VERSION,
                kdf,
                root,
            },
        )
        .unwrap();
        salt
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
        assert!(store.verify_master("wrong password").is_err());
        store.verify_master("correct horse").unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn new_master_needs_ten_characters() {
        let root = root("short-master");
        let mut store = PasswordStore::new(&root);
        assert!(store.create("123456789").is_err());
        assert!(!store.status().configured);
        store.create("1234567890").unwrap();
        assert!(store.is_unlocked());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn old_vault_opens_and_is_upgraded() {
        let root = root("old-kdf");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let saved = store
            .save(draft(&container, "https://example.com", "alice", "secret"))
            .unwrap();
        // Первые сборки принимали и восьмисимвольный мастер-пароль.
        let old_salt = write_old_vault(&store, "eight ch");
        store.lock();

        store.unlock("eight ch").unwrap();
        assert_eq!(store.get(&container, &saved.id).unwrap().password, "secret");
        let vault: VaultFile = read_json(&store.root.join(ROOT_FILE)).unwrap();
        assert_eq!(
            (vault.kdf.memory_kib, vault.kdf.iterations, vault.kdf.lanes),
            (KDF_MEMORY_KIB, KDF_ITERATIONS, KDF_LANES)
        );
        assert_ne!(vault.kdf.salt, old_salt);

        store.lock();
        assert!(store.unlock("master password").is_err());
        store.unlock("eight ch").unwrap();
        assert_eq!(store.get(&container, &saved.id).unwrap().password, "secret");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn kdf_parameters_are_bounded() {
        let mut kdf = Kdf::fresh();
        kdf.memory_kib = 2 * 1024 * 1024;
        assert!(derive_key("master password", &kdf).is_err());
        kdf = Kdf::fresh();
        kdf.memory_kib = 8 * 1024;
        assert!(derive_key("master password", &kdf).is_err());
        kdf = Kdf::fresh();
        kdf.iterations = 11;
        assert!(derive_key("master password", &kdf).is_err());
        kdf = Kdf::fresh();
        kdf.lanes = 17;
        assert!(derive_key("master password", &kdf).is_err());
        assert!(!Kdf::fresh().weak());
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
        let left: Vec<String> = fs::read_dir(store.root.join("containers"))
            .unwrap()
            .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, vec![second.clone()]);
        store.lock();
        store.unlock("master password").unwrap();
        assert_eq!(store.list(None, "").unwrap().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn interrupted_operations_are_cleaned_up_and_recovered() {
        let root = root("interrupted");
        let mut store = PasswordStore::new(&root);
        // Сбой во время записи vault.json: остался только временный файл.
        private_dir(&store.root).unwrap();
        fs::write(store.root.join("vault.json.tmp"), b"{half").unwrap();
        assert!(!store.status().configured);
        store.create("master password").unwrap();
        let first = store.containers().unwrap()[0].id.clone();

        // Прерванные удаление и создание контейнера.
        let containers = store.root.join("containers");
        let doomed = containers.join(format!("{}.deleting", new_id()));
        let half = containers.join(format!("{}.creating", new_id()));
        fs::create_dir_all(doomed.join("entries")).unwrap();
        fs::create_dir_all(half.join("entries")).unwrap();
        store.lock();
        store.unlock("master password").unwrap();
        assert!(!doomed.exists());
        assert!(!half.exists());
        assert_eq!(store.containers().unwrap().len(), 1);

        // Сбой после vault.json, до первого контейнера.
        fs::remove_dir_all(containers.join(&first)).unwrap();
        store.lock();
        store.unlock("master password").unwrap();
        let views = store.containers().unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].name, DEFAULT_CONTAINER);
        assert_ne!(views[0].id, first);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn damaged_entries_are_set_aside_and_the_rest_still_lists() {
        let root = root("damaged-entries");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let good = store
            .save(draft(&container, "https://good.example", "alice", "one"))
            .unwrap();
        let broken = store
            .save(draft(&container, "https://broken.example", "bob", "two"))
            .unwrap();
        let tampered = store
            .save(draft(&container, "https://tampered.example", "eve", "3"))
            .unwrap();
        fs::write(store.entry_path(&container, &broken.id), b"{broken").unwrap();
        let path = store.entry_path(&container, &tampered.id);
        let mut sealed: Sealed = read_json(&path).unwrap();
        let flipped = if sealed.data.starts_with('0') {
            "1"
        } else {
            "0"
        };
        sealed.data.replace_range(0..1, flipped);
        write_json(&path, &sealed).unwrap();

        // Файлы испортились снаружи: следующая разблокировка читает их заново.
        store.lock();
        store.unlock("master password").unwrap();
        let listed = store.list(None, "").unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, good.id);
        assert_eq!(store.status().damaged, 2);
        assert_eq!(store.status().unreadable, 0);
        assert_eq!(store.containers().unwrap()[0].entries, 1);
        let entries = store.entries_dir(&container);
        assert!(entries.join(format!("{}.json.bad", broken.id)).is_file());
        assert!(entries.join(format!("{}.json.bad", tampered.id)).is_file());
        assert_eq!(store.get(&container, &good.id).unwrap().password, "one");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn damaged_container_is_set_aside_on_unlock() {
        let root = root("damaged-container");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let first = store.containers().unwrap()[0].id.clone();
        let second = store.create_container("Работа").unwrap().id;
        store
            .save(draft(&first, "https://example.com", "alice", "one"))
            .unwrap();
        let path = store
            .root
            .join("containers")
            .join(&second)
            .join("container.json");
        let mut sealed: Sealed = read_json(&path).unwrap();
        sealed.nonce = "00".repeat(12);
        write_json(&path, &sealed).unwrap();
        store.lock();

        store.unlock("master password").unwrap();
        let views = store.containers().unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].id, first);
        assert_eq!(store.list(None, "").unwrap().len(), 1);
        assert_eq!(store.status().damaged, 1);
        assert!(
            store
                .root
                .join("containers")
                .join(format!("{second}.bad"))
                .is_dir()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn list_in_memory_follows_every_change() {
        let root = root("index");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let first = store.containers().unwrap()[0].id.clone();
        let second = store.create_container("Работа").unwrap().id;
        let a = store
            .save(draft(&first, "https://a.example", "alice", "1"))
            .unwrap();
        store
            .save(draft(&second, "https://a.example", "bob", "2"))
            .unwrap();
        assert_eq!(
            store
                .list_for_origin("https://a.example/login")
                .unwrap()
                .len(),
            2
        );
        // Правка логина видна сразу, без перечитывания файлов.
        store
            .save(EntryDraft {
                id: Some(a.id.clone()),
                container: first.clone(),
                origin: "https://a.example".into(),
                username: "carol".into(),
                password: String::new(),
                note: String::new(),
            })
            .unwrap();
        let names: Vec<String> = store
            .list(None, "")
            .unwrap()
            .into_iter()
            .map(|entry| entry.username)
            .collect();
        assert_eq!(names, ["bob", "carol"]);
        assert_eq!(store.get(&first, &a.id).unwrap().password, "1");
        store.delete(&first, &a.id).unwrap();
        assert_eq!(store.list(Some(&first), "").unwrap().len(), 0);
        store.delete_container(&second).unwrap();
        assert!(
            store
                .list_for_origin("https://a.example")
                .unwrap()
                .is_empty()
        );
        // Список в памяти совпадает с тем, что прочиталось бы с диска.
        store
            .save(draft(&first, "https://b.example", "dave", "4"))
            .unwrap();
        let cached = store.list(None, "").unwrap();
        store.forget_index();
        assert_eq!(store.list(None, "").unwrap(), cached);
        // Заблокировали — в памяти ничего.
        store.lock();
        assert!(store.index.is_none());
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
    fn empty_password_keeps_the_saved_one_only_when_editing() {
        let root = root("keep-password");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let saved = store
            .save(draft(&container, "https://example.com", "alice", "secret"))
            .unwrap();
        let mut edit = draft(&container, "https://example.com", "alice2", "");
        edit.id = Some(saved.id.clone());
        store.save(edit).unwrap();
        let entry = store.get(&container, &saved.id).unwrap();
        assert_eq!(entry.username, "alice2");
        assert_eq!(entry.password, "secret");
        assert!(
            store
                .save(draft(&container, "https://example.org", "bob", ""))
                .is_err()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn largest_entry_with_control_characters_round_trips() {
        let root = root("largest");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let mut big = draft(
            &container,
            "https://example.com",
            &"\u{1}".repeat(MAX_USERNAME),
            &"\u{1}".repeat(MAX_PASSWORD),
        );
        big.note = "\u{1}".repeat(MAX_NOTE);
        let saved = store.save(big).unwrap();
        // Прежний предел hex (159 744 знака) такую запись не прочитал бы.
        let sealed: Sealed = read_json(&store.entry_path(&container, &saved.id)).unwrap();
        assert!(sealed.data.len() > 159_744);
        let entry = store.get(&container, &saved.id).unwrap();
        assert_eq!(entry.username, "\u{1}".repeat(MAX_USERNAME));
        assert_eq!(entry.password, "\u{1}".repeat(MAX_PASSWORD));
        assert_eq!(entry.note, "\u{1}".repeat(MAX_NOTE));
        assert_eq!(store.list(None, "").unwrap().len(), 1);
        assert_eq!(store.status().damaged, 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn page_checks_do_not_extend_auto_lock() {
        let root = root("untouched");
        let mut store = PasswordStore::new(&root.join("profile"));
        store.create("correct horse").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        let saved = store
            .save(draft(&container, "https://example.com", "alice", "secret"))
            .unwrap();
        let long_ago = Some((
            Instant::now() - Duration::from_secs(60),
            SystemTime::now() - Duration::from_secs(60),
        ));
        store.last_used = long_ago;
        store.without_touch(|store| {
            let found = store.list_for_origin("https://example.com").unwrap();
            assert_eq!(found.len(), 1);
            store.get(&container, &saved.id).unwrap();
        });
        assert_eq!(store.last_used, long_ago);
        // Обычное чтение по просьбе человека автоблокировку откладывает.
        store.get(&container, &saved.id).unwrap();
        assert_ne!(store.last_used, long_ago);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn idle_lock_counts_sleep_by_wall_clock() {
        let limit = Duration::from_secs(15 * 60);
        let at = Instant::now();
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let minute = Duration::from_secs(60);
        assert!(!idle_expired(at, wall, at + minute, wall + minute, limit));
        assert!(idle_expired(at, wall, at + limit, wall + limit, limit));
        // Linux: монотонные часы во сне стоят, настенные — идут.
        assert!(idle_expired(
            at,
            wall,
            at + minute,
            wall + Duration::from_secs(8 * 3600),
            limit
        ));
        // Часы перевели назад: решают монотонные.
        assert!(!idle_expired(at, wall, at + minute, wall - limit, limit));
        assert!(idle_expired(at, wall, at + limit, wall - limit, limit));
    }

    #[test]
    fn secrets_are_hidden_from_debug() {
        let secret = Secret::from("hunter2 master");
        assert_eq!(format!("{secret:?}"), "[redacted]");
        assert_eq!(secret.expose(), "hunter2 master");
        assert_eq!(secret.take(), "hunter2 master");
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
        assert_eq!(store.status().damaged, 1);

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
    fn missing_entries_directory_is_reported_not_hidden() {
        let root = root("missing-directory");
        let mut store = PasswordStore::new(&root);
        store.create("master password").unwrap();
        let container = store.containers().unwrap()[0].id.clone();
        fs::remove_dir_all(store.entries_dir(&container)).unwrap();
        // Пока хранилище открыто, папки перечитываются, когда список собирается
        // заново, — список пуст, но пропажа видна.
        store.forget_index();
        assert!(store.list(None, "").unwrap().is_empty());
        assert_eq!(store.status().unreadable, 1);
        assert_eq!(store.containers().unwrap()[0].entries, 0);
        // При разблокировке такой контейнер откладывается, а не выглядит пустым.
        store.lock();
        store.unlock("master password").unwrap();
        assert_eq!(store.status().damaged, 1);
        assert!(
            store
                .root
                .join("containers")
                .join(format!("{container}.bad"))
                .is_dir()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn random_below_is_in_range_and_even() {
        // 256 на 3 не делится: без отбрасывания байтов 0 выпадал бы чаще.
        let mut counts = [0_u32; 3];
        for _ in 0..6000 {
            counts[random_below(3)] += 1;
        }
        assert!(counts.iter().all(|&count| (1700..2300).contains(&count)));
        assert!((0..1000).all(|_| random_below(1) == 0));
        assert!((0..1000).all(|_| random_below(256) < 256));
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
