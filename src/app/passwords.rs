//! Фоновый владелец хранилища паролей и безопасная связь с вкладками.
//!
//! Argon2 и расшифровка списка не блокируют главный цикл. Каждая операция
//! последовательно выполняется одним потоком; интерфейс получает пароль только
//! для явного просмотра, а webview вкладки — только для подтверждённой вставки.
//!
//! Страница сама может прислать и «отправленную форму», и «щелчок по полю» (на
//! Windows скрипт живёт в её мире), поэтому:
//! - предложение сохранить — только от открытой вкладки обычного окна, не чаще
//!   [`OFFER_GAP`], одно на вкладку; то, что на экране, новое не заменяет;
//! - тот же логин с тем же паролем не предлагается вовсе, с другим — «Обновить»;
//!   это проверяет фоновый поток по самому хранилищу;
//! - окошко выбора записи — только для открытой вкладки окна, где человек сейчас, не
//!   чаще [`FIELD_GAP`] и не поверх предложения сохранить.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use serde::Serialize;
use tao::event_loop::EventLoopProxy;
use zeroize::{Zeroize, Zeroizing};

use super::App;
use crate::{
    events::UserEvent,
    ipc::{ToUi, UiCmd},
    storage::passwords::{
        ContainerView, Entry, EntryDraft, EntrySummary, ImportReport, PasswordStore, Secret,
        Status,
        browsers::{self, Source, SourceInfo},
        generate_password, normalize_origin,
    },
    tabs::{TabId, WinId, passwords::Submission, script},
};

const OFFER_TTL: Duration = Duration::from_secs(2 * 60);
const MAX_OFFERS: usize = 8;
/// Не чаще одного предложения сохранить с вкладки за это время.
const OFFER_GAP: Duration = Duration::from_secs(2);
/// Не чаще одного окошка выбора записи с вкладки за это время.
const FIELD_GAP: Duration = Duration::from_secs(1);
/// После «Не сейчас» сайт на той же вкладке молчит: в первый раз недолго (человек мог
/// отказаться от неверного пароля и сразу войти с верным), с каждым отказом подряд
/// вдвое дольше, но не дольше [`DISMISS_QUIET_MAX`].
const DISMISS_QUIET: Duration = Duration::from_secs(10);
const DISMISS_QUIET_MAX: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Snapshot {
    pub status: Status,
    pub containers: Vec<ContainerView>,
    pub entries: Vec<EntrySummary>,
    /// Итог импорта или экспорта — только окну, которое его просило.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// Чем кончился импорт — тому же окну: что предложить дальше.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported: Option<Imported>,
    /// Файл, куда только что выгружены пароли: его покажет «Показать в папке».
    #[serde(skip)]
    pub exported: Option<PathBuf>,
}

/// Итог импорта для интерфейса: откуда и сколько осталось у браузера.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Imported {
    pub source: String,
    pub added: usize,
    pub locked: usize,
    pub skipped: usize,
}

/// Откуда импорт: присланный файл или профиль браузера.
pub(super) enum ImportFrom {
    Csv(Zeroizing<Vec<u8>>),
    Browser(Source),
}

/// Предложение сохранить форму. Пока оно в списке менеджера — оно на экране.
pub(crate) struct PendingOffer {
    pub id: u64,
    pub tab: TabId,
    draft: EntryDraft,
    at: Instant,
    existing: Existing,
}

/// Что уже есть в хранилище для сайта и логина предложения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Existing {
    /// Хранилище заблокировано или не создано: не знаем.
    Unknown,
    /// Такого логина на этом сайте нет.
    Absent,
    /// Логин есть, пароль другой — предложение обновит эту запись.
    Update { container: String, id: String },
    /// Тот же логин с тем же паролем уже сохранён: предлагать нечего.
    Same,
}

/// Чем кончилось сохранение из предложения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Saved {
    New,
    Updated,
    Same,
}

impl PendingOffer {
    /// Копия для фонового потока: само предложение остаётся на экране до ответа.
    fn copy(&self) -> Self {
        Self {
            id: self.id,
            tab: self.tab,
            draft: EntryDraft {
                id: self.draft.id.clone(),
                container: self.draft.container.clone(),
                origin: self.draft.origin.clone(),
                username: self.draft.username.clone(),
                password: self.draft.password.clone(),
                note: self.draft.note.clone(),
            },
            at: self.at,
            existing: self.existing.clone(),
        }
    }
}

impl std::fmt::Debug for PendingOffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingOffer")
            .field("id", &self.id)
            .field("tab", &self.tab)
            .field("draft", &"[redacted]")
            .field("existing", &self.existing)
            .finish()
    }
}

pub(super) enum Command {
    Import {
        win: WinId,
        request: u64,
        container: String,
        from: ImportFrom,
    },
    Export {
        win: WinId,
        request: u64,
        container: Option<String>,
        path: PathBuf,
    },
    Sources {
        win: WinId,
        request: u64,
    },
    List {
        win: WinId,
        request: u64,
        container: Option<String>,
        query: String,
    },
    Legacy {
        win: WinId,
        request: u64,
        master: Secret,
    },
    Lock,
    ContainerCreate {
        win: WinId,
        request: u64,
        name: String,
    },
    ContainerRename {
        win: WinId,
        request: u64,
        id: String,
        name: String,
    },
    ContainerDelete {
        win: WinId,
        request: u64,
        id: String,
    },
    Save {
        win: WinId,
        request: u64,
        draft: EntryDraft,
    },
    Delete {
        win: WinId,
        request: u64,
        container: String,
        id: String,
    },
    Reveal {
        win: WinId,
        request: u64,
        container: String,
        id: String,
    },
    FillList {
        tab: TabId,
        origin: String,
    },
    Fill {
        tab: TabId,
        origin: String,
        container: String,
        id: String,
    },
    /// Есть ли уже такой логин на сайте предложения (и с тем же ли паролем).
    OfferCheck {
        offer: PendingOffer,
    },
    OfferSave {
        offer: PendingOffer,
    },
    Tick,
    Shutdown,
}

#[derive(Debug)]
pub(crate) enum Event {
    State {
        win: WinId,
        request: u64,
        result: Result<Snapshot, String>,
    },
    Record {
        win: WinId,
        request: u64,
        result: Result<Entry, String>,
    },
    Sources {
        win: WinId,
        request: u64,
        sources: Vec<SourceInfo>,
    },
    FillList {
        tab: TabId,
        origin: String,
        status: Status,
        entries: Vec<EntrySummary>,
        error: Option<String>,
    },
    Fill {
        tab: TabId,
        result: Result<Entry, String>,
    },
    FillResult {
        tab: TabId,
        ok: bool,
    },
    OfferChecked {
        offer: PendingOffer,
        existing: Existing,
    },
    Offer {
        offer: PendingOffer,
        result: Result<(Snapshot, Saved), String>,
    },
    AutoLock {
        result: Result<Snapshot, String>,
    },
}

/// Сколько раз подряд на вкладке отказались сохранять пароль этого сайта.
struct Muted {
    origin: String,
    at: Instant,
    times: u32,
}

impl Muted {
    fn quiet(&self) -> Duration {
        DISMISS_QUIET
            .saturating_mul(1 << self.times.saturating_sub(1).min(8))
            .min(DISMISS_QUIET_MAX)
    }
}

pub(super) struct Manager {
    tx: Sender<Command>,
    worker: Option<JoinHandle<()>>,
    status: Status,
    /// Предложения на экране: не больше одного на вкладку.
    offers: HashMap<u64, PendingOffer>,
    next_offer: u64,
    /// Когда вкладка в последний раз прислала форму и щелчок по полю.
    last_offer: HashMap<TabId, Instant>,
    last_field: HashMap<TabId, Instant>,
    /// «Не сейчас»: этот сайт на этой вкладке какое-то время не предлагает сохранить.
    muted: HashMap<TabId, Muted>,
    /// Файл CSV последнего импорта: «Удалить файл» после переноса.
    last_import: Option<PathBuf>,
    /// Куда выгружены пароли последним экспортом: «Показать в папке».
    last_export: Option<PathBuf>,
}

impl Manager {
    pub fn new(root: &Path, events: EventLoopProxy<UserEvent>) -> Self {
        let store = PasswordStore::automatic(root);
        let status = store.status();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("axiom-passwords".into())
            .spawn(move || run(store, rx, events))
            .ok();
        Self {
            tx,
            worker,
            status,
            offers: HashMap::new(),
            next_offer: 1,
            last_offer: HashMap::new(),
            last_field: HashMap::new(),
            muted: HashMap::new(),
            last_import: None,
            last_export: None,
        }
    }

    pub(super) fn command(&self, command: Command) {
        if self.tx.send(command).is_err() {
            eprintln!("менеджер паролей: фоновый поток недоступен");
        }
    }

    /// Форма с вкладки: предложение для проверки фоновым потоком или `None` — молчим.
    fn submit(&mut self, submission: &Submission) -> Option<PendingOffer> {
        let now = Instant::now();
        if self
            .last_offer
            .get(&submission.tab)
            .is_some_and(|at| now.duration_since(*at) < OFFER_GAP)
        {
            return None;
        }
        if self.muted.get(&submission.tab).is_some_and(|muted| {
            muted.origin == submission.origin && now.duration_since(muted.at) < muted.quiet()
        }) {
            return None;
        }
        // На экране уже предложение этой вкладки: другое его не заменит. Тот же сайт и
        // логин — повторный вход (скажем, после неверного пароля): на экране всё то же,
        // меняется только пароль, который сохранит кнопка.
        let id = match self.shown_for(submission.tab) {
            Some(shown)
                if shown.draft.origin == submission.origin
                    && shown.draft.username == submission.username =>
            {
                shown.id
            }
            Some(_) => return None,
            None => {
                let id = self.next_offer;
                self.next_offer = self.next_offer.wrapping_add(1).max(1);
                id
            }
        };
        self.last_offer.insert(submission.tab, now);
        Some(PendingOffer {
            id,
            tab: submission.tab,
            draft: EntryDraft {
                id: None,
                container: String::new(),
                origin: submission.origin.clone(),
                username: submission.username.clone(),
                password: submission.password.clone(),
                note: String::new(),
            },
            at: now,
            existing: Existing::Unknown,
        })
    }

    /// «Не сейчас»: предложение забыто, а сайт этой вкладки какое-то время не
    /// предлагает сохранить снова — иначе страница, отправляя форму раз за разом,
    /// показывала бы окошко сразу после каждого отказа.
    fn dismiss(&mut self, id: u64) {
        let Some(offer) = self.offers.remove(&id) else {
            return;
        };
        let now = Instant::now();
        let times = self
            .muted
            .get(&offer.tab)
            .filter(|muted| {
                muted.origin == offer.draft.origin
                    && now.duration_since(muted.at) < muted.quiet() + DISMISS_QUIET_MAX
            })
            .map_or(1, |muted| muted.times.saturating_add(1));
        self.muted.insert(
            offer.tab,
            Muted {
                origin: offer.draft.origin.clone(),
                at: now,
                times,
            },
        );
    }

    /// Предложение вкладки, которое сейчас на экране.
    fn shown_for(&self, tab: TabId) -> Option<&PendingOffer> {
        self.offers.values().find(|offer| offer.tab == tab)
    }

    /// Проверенное предложение — на экран.
    fn show(&mut self, offer: PendingOffer) {
        self.prune_offers();
        if self.offers.len() >= MAX_OFFERS
            && let Some(oldest) = self
                .offers
                .values()
                .min_by_key(|offer| offer.at)
                .map(|offer| offer.id)
        {
            self.offers.remove(&oldest);
        }
        self.offers.insert(offer.id, offer);
    }

    /// Щелчок по полю с вкладки: не чаще [`FIELD_GAP`].
    fn field_allowed(&mut self, tab: TabId) -> bool {
        let now = Instant::now();
        if self
            .last_field
            .get(&tab)
            .is_some_and(|at| now.duration_since(*at) < FIELD_GAP)
        {
            return false;
        }
        self.last_field.insert(tab, now);
        true
    }

    /// Вкладка закрылась: её предложение больше не нужно.
    fn forget_tab(&mut self, tab: TabId) -> Vec<u64> {
        self.last_offer.remove(&tab);
        self.muted.remove(&tab);
        self.last_field.remove(&tab);
        let ids: Vec<u64> = self
            .offers
            .values()
            .filter(|offer| offer.tab == tab)
            .map(|offer| offer.id)
            .collect();
        for id in &ids {
            self.offers.remove(id);
        }
        ids
    }

    fn clear_offers(&mut self) -> Vec<u64> {
        let ids = self.offers.keys().copied().collect();
        self.offers.clear();
        ids
    }

    fn prune_offers(&mut self) -> Vec<u64> {
        let expired: Vec<u64> = self
            .offers
            .values()
            .filter(|offer| offer.at.elapsed() >= OFFER_TTL)
            .map(|offer| offer.id)
            .collect();
        for id in &expired {
            self.offers.remove(id);
        }
        expired
    }

    pub fn shutdown(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.tx.send(Command::Shutdown);
            let _ = worker.join();
        }
        self.offers.clear();
        crate::system::clipboard::clear_now();
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run(store: PasswordStore, rx: mpsc::Receiver<Command>, events: EventLoopProxy<UserEvent>) {
    let mut store = store;
    while let Ok(command) = rx.recv() {
        // Таймер мог не успеть: после сна компьютера первое же действие должно
        // встретить уже закрытое хранилище, а не продлить ему жизнь.
        if !matches!(command, Command::Tick | Command::Shutdown) && store.lock_if_idle() {
            emit(
                &events,
                Event::AutoLock {
                    result: snapshot(&mut store, None, ""),
                },
            );
        }
        match command {
            Command::List {
                win,
                request,
                container,
                query,
            } => {
                // Первое окно не создаёт пустое хранилище и не вызывает диалог связки
                // ключей Linux. Оно откроется по действию человека.
                let was_closed = !store.is_unlocked();
                let result = (if request != 0 || (cfg!(windows) && store.status().configured) {
                    store.open_automatic().map_err(error)
                } else {
                    Ok(())
                })
                .and_then(|_| snapshot(&mut store, container.as_deref(), &query));
                if was_closed && request != 0 && container.is_none() && query.is_empty() {
                    done(&events, win, request, result);
                } else {
                    emit(
                        &events,
                        Event::State {
                            win,
                            request,
                            result,
                        },
                    );
                }
            }
            Command::Legacy {
                win,
                request,
                master,
            } => {
                let imported = store.import_legacy(master.expose()).map_err(error);
                drop(master);
                let result = imported.and_then(|notice| {
                    snapshot(&mut store, None, "").map(|state| Snapshot {
                        notice: Some(notice),
                        ..state
                    })
                });
                done(&events, win, request, result);
            }
            Command::Lock => {
                store.lock();
                // Если в другом окне уже успели включить менеджер обратно,
                // закроем и его устаревшие подсказки до нового открытия.
                emit(
                    &events,
                    Event::AutoLock {
                        result: snapshot(&mut store, None, ""),
                    },
                );
            }
            Command::Import {
                win,
                request,
                container,
                from,
            } => {
                let (source, result) = match from {
                    ImportFrom::Csv(bytes) => {
                        ("csv".to_owned(), store.import_csv(&container, &bytes))
                    }
                    ImportFrom::Browser(source) => (
                        match source {
                            Source::Axiom => "axiom".to_owned(),
                            Source::Browser(browser) => serde_json::to_value(browser)
                                .ok()
                                .and_then(|id| id.as_str().map(str::to_owned))
                                .unwrap_or_default(),
                        },
                        store.import_browser(&container, source),
                    ),
                };
                let result = result.map_err(error).and_then(|report| {
                    snapshot(&mut store, None, "").map(|state| Snapshot {
                        notice: Some(import_notice(&report)),
                        imported: Some(Imported {
                            source,
                            added: report.added,
                            locked: report.locked,
                            skipped: report.skipped,
                        }),
                        ..state
                    })
                });
                done(&events, win, request, result);
            }
            Command::Export {
                win,
                request,
                container,
                path,
            } => {
                let result = store
                    .export_automatic(container.as_deref(), &path)
                    .map(|count| (path, count))
                    .map_err(error);
                let result = result.and_then(|(path, count)| {
                    snapshot(&mut store, None, "").map(|state| Snapshot {
                        notice: Some(format!(
                            "Выгружено записей: {count} — в файл «{}». Пароли в нём не \
                             зашифрованы: удалите его, когда перенесёте их.",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        )),
                        exported: Some(path),
                        ..state
                    })
                });
                done(&events, win, request, result);
            }
            Command::Sources { win, request } => {
                let profile = store.profile_root();
                // Сайты и логины из хранилища: перенесённое уже новым не считается.
                // Проверка списка не продлевает автоблокировку.
                let saved = store.without_touch(|store| {
                    if !store.is_unlocked() {
                        return std::collections::HashSet::new();
                    }
                    store
                        .list(None, "")
                        .unwrap_or_default()
                        .into_iter()
                        .map(|entry| (entry.origin.clone(), entry.username.clone()))
                        .collect()
                });
                emit(
                    &events,
                    Event::Sources {
                        win,
                        request,
                        sources: browsers::sources(&profile, &saved),
                    },
                );
            }
            Command::ContainerCreate { win, request, name } => {
                let result = store.create_container(&name).map(drop).map_err(error);
                changed(&events, &mut store, win, request, result);
            }
            Command::ContainerRename {
                win,
                request,
                id,
                name,
            } => {
                let result = store.rename_container(&id, &name).map_err(error);
                changed(&events, &mut store, win, request, result);
            }
            Command::ContainerDelete { win, request, id } => {
                let result = store.delete_container(&id).map_err(error);
                changed(&events, &mut store, win, request, result);
            }
            Command::Save {
                win,
                request,
                draft,
            } => {
                let result = store.save(draft).map(drop).map_err(error);
                changed(&events, &mut store, win, request, result);
            }
            Command::Delete {
                win,
                request,
                container,
                id,
            } => {
                let result = store.delete(&container, &id).map_err(error);
                changed(&events, &mut store, win, request, result);
            }
            Command::Reveal {
                win,
                request,
                container,
                id,
            } => {
                let result = store.get(&container, &id).map_err(error);
                emit(
                    &events,
                    Event::Record {
                        win,
                        request,
                        result,
                    },
                );
            }
            Command::FillList { tab, origin } => fill_list(&mut store, &events, tab, origin),
            Command::Fill {
                tab,
                origin,
                container,
                id,
            } => {
                let result = store.get(&container, &id).map_err(error).and_then(|entry| {
                    if normalize_origin(&origin).ok().as_deref() == Some(entry.origin.as_str()) {
                        Ok(entry)
                    } else {
                        Err("Сайт изменился: автозаполнение отменено".into())
                    }
                });
                emit(&events, Event::Fill { tab, result });
            }
            Command::OfferCheck { offer } => {
                let existing = store.without_touch(|store| find_existing(store, &offer.draft));
                emit(&events, Event::OfferChecked { offer, existing });
            }
            Command::OfferSave { offer } => save_offer(&mut store, &events, offer),
            Command::Tick => {
                if store.lock_if_idle() {
                    emit(
                        &events,
                        Event::AutoLock {
                            result: snapshot(&mut store, None, ""),
                        },
                    );
                }
            }
            Command::Shutdown => {
                store.lock();
                break;
            }
        }
    }
}

fn error(err: anyhow::Error) -> String {
    format!("{err:#}")
}

fn emit(events: &EventLoopProxy<UserEvent>, event: Event) {
    let _ = events.send_event(UserEvent::Passwords(Box::new(event)));
}

fn snapshot(
    store: &mut PasswordStore,
    container: Option<&str>,
    query: &str,
) -> Result<Snapshot, String> {
    // Сначала список: он откладывает повреждённые записи, и счётчики
    // контейнеров и состояние ниже их уже не учитывают.
    let (entries, containers) = if store.is_unlocked() {
        let entries = store.list(container, query).map_err(error)?;
        (entries, store.containers().map_err(error)?)
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(Snapshot {
        status: store.status(),
        containers,
        entries,
        notice: None,
        imported: None,
        exported: None,
    })
}

fn changed(
    events: &EventLoopProxy<UserEvent>,
    store: &mut PasswordStore,
    win: WinId,
    request: u64,
    result: Result<(), String>,
) {
    let result = result.and_then(|()| snapshot(store, None, ""));
    done(events, win, request, result);
}

/// Ответ окну, которое просило (с итогом для человека — импорт, экспорт), и одно
/// новое состояние остальным: итог видит только тот, кто просил.
fn done(
    events: &EventLoopProxy<UserEvent>,
    win: WinId,
    request: u64,
    result: Result<Snapshot, String>,
) {
    match result {
        Ok(state) => {
            let global = Snapshot {
                notice: None,
                imported: None,
                exported: None,
                ..state.clone()
            };
            emit(
                events,
                Event::State {
                    win,
                    request,
                    result: Ok(state),
                },
            );
            emit(
                events,
                Event::State {
                    win,
                    request: 0,
                    result: Ok(global),
                },
            );
        }
        Err(err) => emit(
            events,
            Event::State {
                win,
                request,
                result: Err(err),
            },
        ),
    }
}

/// Итог импорта словами. Пароли, которые браузер оставил себе, — отдельной фразой:
/// их переносят файлом.
fn import_notice(report: &ImportReport) -> String {
    let mut text = report.summary();
    if report.locked > 0 {
        text.push_str(&format!(
            " Ещё {} браузер зашифровал ключом, который отдаёт только сам себе, — \
             их перенесите файлом CSV из самого браузера.",
            report.locked
        ));
    }
    text
}

fn fill_list(
    store: &mut PasswordStore,
    events: &EventLoopProxy<UserEvent>,
    tab: TabId,
    origin: String,
) {
    let was_locked = !store.is_unlocked();
    let mut error_text = store.open_automatic().err().map(error);
    if was_locked
        && error_text.is_none()
        && let Ok(state) = snapshot(store, None, "")
    {
        emit(
            events,
            Event::State {
                win: 0,
                request: 0,
                result: Ok(state),
            },
        );
    }
    let status = store.status();
    let entries = if error_text.is_none() && status.unlocked {
        match store.list_for_origin(&origin) {
            Ok(entries) => entries,
            Err(err) => {
                error_text = Some(error(err));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    emit(
        events,
        Event::FillList {
            tab,
            origin,
            status,
            entries,
            error: error_text,
        },
    );
}

/// Запись с сайтом и логином черновика: с тем же паролем, с другим или такой нет.
/// Хранилище заблокировано или не читается — не знаем.
fn find_existing(store: &mut PasswordStore, draft: &EntryDraft) -> Existing {
    if !store.is_unlocked() {
        return Existing::Unknown;
    }
    let Ok(entries) = store.list_for_origin(&draft.origin) else {
        return Existing::Unknown;
    };
    let mut found = Existing::Absent;
    for summary in entries
        .iter()
        .filter(|entry| entry.username == draft.username)
    {
        match store.get(&summary.container, &summary.id) {
            Ok(entry) if entry.password == draft.password => return Existing::Same,
            Ok(_) if found == Existing::Absent => {
                found = Existing::Update {
                    container: summary.container.clone(),
                    id: summary.id.clone(),
                };
            }
            _ => {}
        }
    }
    found
}

fn save_offer(store: &mut PasswordStore, events: &EventLoopProxy<UserEvent>, offer: PendingOffer) {
    let result = (|| {
        store.open_automatic().map_err(error)?;
        // Проверяем заново: хранилище могли только что открыть или поменять.
        let saved = match find_existing(store, &offer.draft) {
            Existing::Same => Saved::Same,
            Existing::Update { container, id } => {
                // Заметка и всё остальное в записи остаются, меняется только пароль.
                let current = store.get(&container, &id).map_err(error)?;
                store
                    .save(EntryDraft {
                        id: Some(id),
                        container,
                        origin: current.origin.clone(),
                        username: current.username.clone(),
                        password: offer.draft.password.clone(),
                        note: current.note.clone(),
                    })
                    .map_err(error)?;
                Saved::Updated
            }
            Existing::Absent | Existing::Unknown => {
                let container = if offer.draft.container.is_empty() {
                    let mut containers = store.containers().map_err(error)?;
                    if containers.is_empty() {
                        containers.push(store.create_container("Личные").map_err(error)?);
                    }
                    containers[0].id.clone()
                } else {
                    offer.draft.container.clone()
                };
                store
                    .save(EntryDraft {
                        id: None,
                        container,
                        origin: offer.draft.origin.clone(),
                        username: offer.draft.username.clone(),
                        password: offer.draft.password.clone(),
                        note: String::new(),
                    })
                    .map_err(error)?;
                Saved::New
            }
        };
        Ok((snapshot(store, None, "")?, saved))
    })();
    emit(events, Event::Offer { offer, result });
}

/// Выключение охватывает и команды, уже отправленные из другого окна.
/// Независимый генератор и его копирование не обращаются к хранилищу.
pub(super) fn needs_manager(cmd: &UiCmd) -> bool {
    matches!(
        cmd,
        UiCmd::PasswordList { .. }
            | UiCmd::PasswordLegacy { .. }
            | UiCmd::PasswordImport { .. }
            | UiCmd::PasswordExport { .. }
            | UiCmd::PasswordExportShow
            | UiCmd::PasswordImportDelete
            | UiCmd::PasswordSources { .. }
            | UiCmd::PasswordEngineClear
            | UiCmd::PasswordContainerCreate { .. }
            | UiCmd::PasswordContainerRename { .. }
            | UiCmd::PasswordContainerDelete { .. }
            | UiCmd::PasswordSave { .. }
            | UiCmd::PasswordDelete { .. }
            | UiCmd::PasswordReveal { .. }
            | UiCmd::PasswordOfferSave { .. }
            | UiCmd::PasswordOfferDismiss { .. }
            | UiCmd::PasswordFill { .. }
            | UiCmd::PasswordFillApply { .. }
    )
}

impl App {
    pub(super) fn password_enabled(&mut self, enabled: bool) {
        self.settings.password_manager = enabled;
        crate::tabs::passwords::set_enabled(enabled);
        for webview in self.tabs.iter().filter_map(|tab| tab.webview.as_ref()) {
            crate::tabs::passwords::sync(webview, enabled);
        }
        if !enabled {
            self.passwords.command(Command::Lock);
            self.passwords.status.unlocked = false;
            self.passwords.clear_offers();
            self.passwords.last_import = None;
            self.passwords.last_export = None;
            self.passwords.muted.clear();
            self.passwords.last_field.clear();
            self.passwords.last_offer.clear();
            crate::system::clipboard::clear_now();
        }
        if let Err(err) = self.settings.save(&self.paths) {
            eprintln!("Не удалось сохранить настройку паролей: {err:#}");
            self.send(&ToUi::Toast { text: "Настройка паролей применена только до перезапуска. Проверьте доступ к профилю" });
        }
        self.send(&ToUi::Settings {
            settings: &self.settings,
        });
    }

    pub(super) fn password_submit(&mut self, submission: Submission) {
        // Инкогнито не сохраняет форм: на диске остался бы след такого входа.
        if !self.settings.password_manager
            || self.tabs.is_private(submission.tab)
            || !self.password_tab_open(submission.tab)
            || self.live_password_origin(submission.tab).ok().as_deref()
                != Some(submission.origin.as_str())
        {
            return;
        }
        if let Some(offer) = self.passwords.submit(&submission) {
            self.passwords.command(Command::OfferCheck { offer });
        }
    }

    /// Фоновый поток проверил хранилище: предложение — на экран, обновлённое — на
    /// место прежнего с тем же логином, а уже сохранённое — никуда.
    fn password_offer_checked(&mut self, mut offer: PendingOffer, existing: Existing) {
        let (id, tab) = (offer.id, offer.tab);
        // Пока шла проверка, вкладку могли закрыть, сменить или увести на другой сайт.
        if self.tabs.is_private(tab)
            || !self.password_tab_open(tab)
            || self.live_password_origin(tab).ok().as_deref() != Some(offer.draft.origin.as_str())
        {
            return;
        }
        if let Some(shown) = self.passwords.offers.get_mut(&id) {
            if existing == Existing::Same {
                self.passwords.offers.remove(&id);
                self.send(&ToUi::PasswordOffersClear { ids: vec![id] });
                return;
            }
            std::mem::swap(&mut shown.draft.password, &mut offer.draft.password);
            shown.existing = existing;
            shown.at = Instant::now();
        } else {
            // Другое предложение этой вкладки успело выйти на экран — его не трогаем.
            if existing == Existing::Same || self.passwords.shown_for(tab).is_some() {
                return;
            }
            offer.existing = existing;
            offer.at = Instant::now();
            self.passwords.show(offer);
        }
        self.password_offer_send(id);
    }

    fn password_offer_send(&self, id: u64) {
        let Some(offer) = self.passwords.offers.get(&id) else {
            return;
        };
        self.send(&ToUi::PasswordOffer {
            id,
            tab: offer.tab,
            origin: offer.draft.origin.clone(),
            username: crate::tabs::passwords::shown_username(&offer.draft.username),
            configured: self.passwords.status.configured,
            unlocked: self.passwords.status.unlocked,
            update: match offer.existing {
                Existing::Unknown => None,
                Existing::Update { .. } => Some(true),
                Existing::Absent | Existing::Same => Some(false),
            },
        });
    }

    /// Вкладка открыта в своём окне и жива (не спит).
    fn password_tab_open(&self, tab: TabId) -> bool {
        self.tabs.get(tab).is_some_and(|t| t.webview.is_some())
            && self
                .tabs
                .win_of(tab)
                .is_some_and(|win| self.tabs.active(win) == Some(tab))
    }

    /// Щелчок по полю входа: окошко выбора записи у поля. Сайт может прислать такой
    /// «щелчок» и сам, поэтому — только для открытой вкладки окна, где человек сейчас,
    /// не чаще раза в секунду и не поверх предложения сохранить пароль.
    pub(super) fn password_field(&mut self, tab: TabId, origin: String, x: f64, y: f64) {
        if !self.settings.password_manager {
            return;
        }
        let in_front = self
            .tabs
            .win_of(tab)
            .is_some_and(|win| crate::tabs::webview::test_mode() || self.foreground() == Some(win));
        if !in_front
            || !self.password_tab_open(tab)
            || self.passwords.shown_for(tab).is_some()
            || self.live_password_origin(tab).ok().as_deref() != Some(origin.as_str())
            || !self.passwords.field_allowed(tab)
        {
            return;
        }
        self.send(&ToUi::PasswordField {
            id: tab,
            origin,
            x,
            y,
        });
    }

    /// Вкладка закрыта (или закрыто её окно): её предложение пропадает с экрана.
    pub(super) fn passwords_tab_gone(&mut self, tab: TabId) {
        let ids = self.passwords.forget_tab(tab);
        if !ids.is_empty() {
            self.send(&ToUi::PasswordOffersClear { ids });
        }
    }

    /// «Копировать пароль»: в буфер мимо его журнала и только на 30 секунд
    /// (`system::clipboard`).
    pub(super) fn password_copy(&self, mut text: String) {
        let copied = crate::system::clipboard::copy_secret(&self.win().window, &text);
        text.zeroize();
        self.send(&ToUi::Toast {
            text: if copied {
                "Пароль скопирован — очистится через 30 с"
            } else {
                "Не удалось скопировать пароль"
            },
        });
    }

    pub(super) fn password_event(&mut self, event: Event) {
        if !self.settings.password_manager {
            return;
        }
        match event {
            Event::State {
                request, result, ..
            } => match result {
                Ok(mut state) => {
                    if let Some(path) = state.exported.take() {
                        self.passwords.last_export = Some(path);
                    }
                    if self.passwords.status.unlocked && !state.status.unlocked {
                        let ids = self.passwords.clear_offers();
                        self.send(&ToUi::PasswordOffersClear { ids });
                    }
                    self.passwords.status = state.status.clone();
                    self.send(&ToUi::PasswordState {
                        request,
                        global: request == 0,
                        state: Some(state),
                        error: None,
                    });
                }
                Err(error) => self.send(&ToUi::PasswordState {
                    request,
                    global: false,
                    state: None,
                    error: Some(error),
                }),
            },
            Event::Sources {
                request, sources, ..
            } => self.send(&ToUi::PasswordSources { request, sources }),
            Event::Record {
                request, result, ..
            } => {
                let (entry, error) = match result {
                    Ok(entry) => (Some(entry), None),
                    Err(error) => (None, Some(error)),
                };
                self.send(&ToUi::PasswordRecord {
                    request,
                    entry,
                    error,
                });
            }
            Event::FillList {
                tab,
                origin,
                status,
                entries,
                error,
            } => {
                self.passwords.status = status.clone();
                self.send(&ToUi::PasswordFillPanel {
                    id: tab,
                    origin,
                    status,
                    entries,
                    error,
                });
            }
            Event::Fill { tab, result } => match result {
                Ok(entry) => self.password_fill_entry(tab, entry),
                Err(error) => self.send(&ToUi::Toast { text: &error }),
            },
            Event::FillResult { tab: _, ok } => {
                let text = if ok {
                    "Логин и пароль вставлены"
                } else {
                    "На странице не найдено видимое поле пароля"
                };
                self.send(&ToUi::Toast { text });
            }
            Event::OfferChecked { offer, existing } => {
                self.password_offer_checked(offer, existing);
            }
            Event::Offer { offer, result } => {
                let id = offer.id;
                match result {
                    Ok((state, saved)) => {
                        self.passwords.offers.remove(&id);
                        self.passwords.status = state.status.clone();
                        self.send(&ToUi::PasswordOfferDone { id, error: None });
                        self.send(&ToUi::PasswordState {
                            request: 0,
                            global: true,
                            state: Some(state),
                            error: None,
                        });
                        self.send(&ToUi::Toast {
                            text: match saved {
                                Saved::New => "Пароль сохранён локально",
                                Saved::Updated => "Пароль обновлён",
                                Saved::Same => "Этот пароль уже сохранён",
                            },
                        });
                    }
                    // Предложение осталось на экране: с ошибкой можно попробовать ещё раз.
                    Err(error) => self.send(&ToUi::PasswordOfferDone {
                        id,
                        error: Some(error),
                    }),
                }
            }
            Event::AutoLock { result } => {
                if let Ok(state) = result {
                    self.passwords.status = state.status.clone();
                    self.send(&ToUi::PasswordState {
                        request: 0,
                        global: true,
                        state: Some(state),
                        error: None,
                    });
                }
                let ids = self.passwords.clear_offers();
                self.send(&ToUi::PasswordOffersClear { ids });
            }
        }
    }

    pub(super) fn passwords_refresh(&self) {
        if !self.settings.password_manager {
            return;
        }
        self.passwords.command(Command::List {
            win: self.cur,
            request: 0,
            container: None,
            query: String::new(),
        });
    }

    pub(super) fn passwords_tick(&mut self) {
        if !self.settings.password_manager {
            return;
        }
        if self.passwords.status.unlocked {
            self.passwords.command(Command::Tick);
        }
        if self.passwords.offers.is_empty() {
            return;
        }
        let ids = self.passwords.prune_offers();
        if !ids.is_empty() {
            self.send(&ToUi::PasswordOffersClear { ids });
        }
    }

    pub(super) fn password_offer_save(&mut self, id: u64, container: Option<String>) {
        if let Some(offer) = self.passwords.offers.get(&id) {
            let mut offer = offer.copy();
            offer.draft.container = container.unwrap_or_default();
            self.passwords.command(Command::OfferSave { offer });
        }
    }

    pub(super) fn password_offer_dismiss(&mut self, id: u64) {
        self.passwords.dismiss(id);
    }

    pub(super) fn password_fill_panel(&mut self, tab: TabId) {
        match self.live_password_origin(tab) {
            Ok(origin) => self.passwords.command(Command::FillList { tab, origin }),
            Err(error) => self.send(&ToUi::Toast { text: &error }),
        }
    }

    pub(super) fn password_fill_apply(&mut self, tab: TabId, container: String, id: String) {
        match self.live_password_origin(tab) {
            Ok(origin) => self.passwords.command(Command::Fill {
                tab,
                origin,
                container,
                id,
            }),
            Err(error) => self.send(&ToUi::Toast { text: &error }),
        }
    }

    pub(super) fn live_password_origin(&self, tab: TabId) -> Result<String, String> {
        let webview = self
            .tabs
            .get(tab)
            .and_then(|tab| tab.webview.as_ref())
            .ok_or_else(|| "Откройте сайт перед автозаполнением".to_owned())?;
        let url = webview
            .url()
            .map_err(|_| "Не удалось проверить адрес сайта".to_owned())?;
        normalize_origin(&url).map_err(error)
    }

    fn password_fill_entry(&mut self, tab: TabId, entry: Entry) {
        // После фоновой расшифровки вкладка могла перейти на другой сайт:
        // проверяем живой адрес ещё раз непосредственно перед выполнением JS.
        if self.live_password_origin(tab).ok().as_deref() != Some(entry.origin.as_str()) {
            self.send(&ToUi::Toast {
                text: "Сайт изменился: автозаполнение отменено",
            });
            return;
        }
        let Some(js) =
            crate::tabs::passwords::fill_script(&entry.origin, &entry.username, &entry.password)
        else {
            return;
        };
        let Some(webview) = self.tabs.get(tab).and_then(|tab| tab.webview.as_ref()) else {
            return;
        };
        let events = self.events.clone();
        if !script::ask(webview, &js, move |answer| {
            let _ = events.send_event(UserEvent::Passwords(Box::new(Event::FillResult {
                tab,
                ok: answer.trim() == "true",
            })));
        }) {
            self.send(&ToUi::Toast {
                text: "Не удалось вставить пароль на этой странице",
            });
        }
    }

    /// Импорт: файл CSV, выбранный в системном окне, или пароли браузера. Файл
    /// читается здесь целиком и уходит фоновому потоку; путь запоминаем, чтобы после
    /// переноса предложить удалить файл: пароли в нём не зашифрованы.
    pub(super) fn password_import(&mut self, request: u64, container: String, source: &str) {
        let from = if source == "csv" {
            let picked = crate::system::dialog::pick(
                &self.win().window,
                crate::system::dialog::Pick::OpenCsv,
                "Файл с паролями (CSV)",
                crate::downloads::folder().as_deref(),
                None,
            );
            let Some(path) = picked else {
                self.password_cancelled(request);
                return;
            };
            match crate::storage::passwords::read_csv(&path) {
                Ok(bytes) => {
                    self.passwords.last_import = Some(path);
                    ImportFrom::Csv(bytes)
                }
                Err(err) => {
                    self.send(&ToUi::PasswordState {
                        request,
                        global: false,
                        state: None,
                        error: Some(error(err)),
                    });
                    return;
                }
            }
        } else if let Some(source) = Source::parse(source) {
            ImportFrom::Browser(source)
        } else {
            return;
        };
        self.passwords.command(Command::Import {
            win: self.cur,
            request,
            container,
            from,
        });
    }

    /// Выгрузка в CSV: куда — человек выбирает в системном окне «Сохранить».
    pub(super) fn password_export(&mut self, request: u64, container: Option<String>) {
        let picked = crate::system::dialog::pick(
            &self.win().window,
            crate::system::dialog::Pick::SaveCsv,
            "Куда сохранить пароли",
            crate::downloads::folder().as_deref(),
            Some("Пароли Axiom.csv"),
        );
        let Some(path) = picked else {
            self.password_cancelled(request);
            return;
        };
        self.passwords.command(Command::Export {
            win: self.cur,
            request,
            container,
            path,
        });
    }

    /// Окно выбора файла закрыли: интерфейс перестаёт ждать ответа.
    fn password_cancelled(&self, request: u64) {
        self.send(&ToUi::PasswordState {
            request,
            global: false,
            state: None,
            error: None,
        });
    }

    /// «Удалить файл» после импорта: только тот CSV, из которого Axiom сам только что
    /// перенёс пароли, — без корзины: там пароли остались бы открытыми.
    pub(super) fn password_import_delete(&mut self) {
        let Some(path) = self.passwords.last_import.take() else {
            return;
        };
        let is_csv = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("csv"));
        let regular = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
        let removed = is_csv && regular && std::fs::remove_file(&path).is_ok();
        self.send(&ToUi::Toast {
            text: if removed {
                "Файл с паролями удалён"
            } else {
                "Не удалось удалить файл — удалите его сами"
            },
        });
    }

    /// «Показать в папке» у итога экспорта: только файл, который выгрузил сам Axiom.
    pub(super) fn password_export_show(&self) {
        let Some(path) = &self.passwords.last_export else {
            return;
        };
        if let Err(err) = crate::downloads::reveal(path) {
            self.send(&ToUi::Toast {
                text: &format!("Не удалось открыть папку: {err}"),
            });
        }
    }

    /// Пароли, которые сохранял движок WebView2 прежних версий Axiom, — после переноса
    /// в хранилище. Только пароли: куки, история и остальное остаются.
    pub(super) fn password_engine_clear(&self) {
        let webview = self
            .tabs
            .iter()
            .filter(|tab| !tab.ai && !tab.is_settings() && !self.tabs.is_private(tab.id))
            .find_map(|tab| tab.webview.as_ref());
        let cleared = webview.is_some_and(clear_engine_passwords);
        self.send(&ToUi::Toast {
            text: if cleared {
                "Старые копии паролей убраны из движка"
            } else {
                "Не удалось убрать старые копии: откройте любую вкладку и повторите"
            },
        });
    }

    pub(super) fn password_generate(
        &self,
        request: u64,
        length: usize,
        uppercase: bool,
        numbers: bool,
        symbols: bool,
    ) {
        let (password, error) = match generate_password(length, uppercase, numbers, symbols) {
            Ok(password) => (Some(password), None),
            Err(err) => (None, Some(error(err))),
        };
        self.send(&ToUi::PasswordGenerated {
            request,
            password,
            error,
        });
    }
}

/// Стирает пароли, сохранённые движком WebView2, в профиле вкладок (`webview` —
/// любая обычная вкладка: профиль у них общий). `false` — стереть не удалось.
#[cfg(windows)]
fn clear_engine_passwords(webview: &wry::WebView) -> bool {
    use webview2_com::{
        ClearBrowsingDataCompletedHandler,
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE, ICoreWebView2_13,
            ICoreWebView2Profile2,
        },
    };
    use windows_core::Interface;
    use wry::WebViewExtWindows;

    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(|result| {
        if let Err(err) = result {
            eprintln!("пароли движка не стёрты: {err}");
        }
        Ok(())
    }));
    // SAFETY: ядро webview живое, вызов идёт в потоке интерфейса;
    // обработчик COM держит сам, пока очистка не закончится.
    let result = unsafe {
        webview
            .webview()
            .cast::<ICoreWebView2_13>()
            .and_then(|core| core.Profile())
            .and_then(|profile| profile.cast::<ICoreWebView2Profile2>())
            .and_then(|profile| {
                profile
                    .ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE, &handler)
            })
    };
    if let Err(err) = &result {
        eprintln!("пароли движка недоступны: {err}");
    }
    result.is_ok()
}

/// WebKitGTK паролей сам не сохраняет: стирать нечего.
#[cfg(not(windows))]
fn clear_engine_passwords(_webview: &wry::WebView) -> bool {
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn manager() -> Manager {
        let (tx, _rx) = mpsc::channel();
        Manager {
            tx,
            worker: None,
            status: Status {
                configured: true,
                legacy: false,
                unlocked: true,
                auto_lock_minutes: 15,
                damaged: 0,
                unreadable: 0,
            },
            offers: HashMap::new(),
            next_offer: 1,
            last_offer: HashMap::new(),
            last_field: HashMap::new(),
            muted: HashMap::new(),
            last_import: None,
            last_export: None,
        }
    }

    fn form(tab: TabId, username: &str, password: &str) -> Submission {
        Submission {
            tab,
            origin: "https://example.com".into(),
            username: username.into(),
            password: password.into(),
        }
    }

    fn draft(origin: &str, username: &str, password: &str) -> EntryDraft {
        EntryDraft {
            id: None,
            container: String::new(),
            origin: origin.into(),
            username: username.into(),
            password: password.into(),
            note: String::new(),
        }
    }

    #[test]
    fn offers_are_rate_limited_per_tab() {
        let mut m = manager();
        let first = m.submit(&form(1, "alice", "a"));
        assert!(first.is_some());
        // Та же вкладка сразу же — молчим; другая вкладка — своё предложение.
        assert!(m.submit(&form(1, "bob", "b")).is_none());
        assert!(m.submit(&form(2, "bob", "b")).is_some());
        m.last_offer.insert(1, Instant::now() - OFFER_GAP);
        assert!(m.submit(&form(1, "bob", "b")).is_some());
    }

    #[test]
    fn offer_on_screen_is_never_replaced_by_another() {
        let mut m = manager();
        let shown = m.submit(&form(1, "alice", "first")).unwrap();
        let id = shown.id;
        m.show(shown);
        m.last_offer.clear();
        // Другой логин с той же вкладки, пока первое на экране, — не показываем.
        assert!(m.submit(&form(1, "mallory", "x")).is_none());
        m.last_offer.clear();
        // Тот же логин (повторный вход) — то же предложение, с новым паролем.
        let again = m.submit(&form(1, "alice", "second")).unwrap();
        assert_eq!(again.id, id);
        assert_eq!(again.draft.password, "second");
        assert_eq!(m.offers.len(), 1);
        // Закрыли вкладку — предложения больше нет.
        assert_eq!(m.forget_tab(1), vec![id]);
        assert!(m.offers.is_empty() && m.last_offer.is_empty());
    }

    #[test]
    fn dismissed_site_stays_quiet_on_its_tab() {
        let mut m = manager();
        let shown = m.submit(&form(1, "alice", "a")).unwrap();
        let id = shown.id;
        m.show(shown);
        m.dismiss(id);
        assert!(m.offers.is_empty());
        m.last_offer.clear();
        // Тот же сайт на той же вкладке молчит; другая вкладка — своё предложение.
        assert!(m.submit(&form(1, "bob", "b")).is_none());
        assert!(m.submit(&form(2, "bob", "b")).is_some());
        m.last_offer.clear();
        m.muted.get_mut(&1).unwrap().at = Instant::now() - DISMISS_QUIET;
        let again = m.submit(&form(1, "bob", "b")).unwrap();
        // Отказались ещё раз — пауза вдвое дольше, и так до пяти минут.
        let id = again.id;
        m.show(again);
        m.dismiss(id);
        assert_eq!(m.muted[&1].times, 2);
        assert_eq!(m.muted[&1].quiet(), DISMISS_QUIET * 2);
        m.muted.get_mut(&1).unwrap().times = 30;
        assert_eq!(m.muted[&1].quiet(), DISMISS_QUIET_MAX);
    }

    #[test]
    fn field_popups_are_rate_limited() {
        let mut m = manager();
        assert!(m.field_allowed(4));
        assert!(!m.field_allowed(4));
        assert!(m.field_allowed(5));
        m.last_field.insert(4, Instant::now() - FIELD_GAP);
        assert!(m.field_allowed(4));
    }

    #[test]
    fn existing_logins_are_found_by_site_and_username() {
        let root = std::env::temp_dir().join(format!(
            "axiom-password-offers-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let mut store = PasswordStore::new(&root);
        let site = "https://example.com";
        assert_eq!(
            find_existing(&mut store, &draft(site, "alice", "x")),
            Existing::Unknown
        );
        store.create("correct horse battery").unwrap();
        let container = store.create_container("Личные").unwrap().id;
        let mut saved = draft(site, "alice", "old");
        saved.container = container.clone();
        let saved = store.save(saved).unwrap();
        assert_eq!(
            find_existing(&mut store, &draft(site, "alice", "old")),
            Existing::Same
        );
        assert_eq!(
            find_existing(&mut store, &draft(site, "alice", "new")),
            Existing::Update {
                container,
                id: saved.id
            }
        );
        assert_eq!(
            find_existing(&mut store, &draft(site, "bob", "old")),
            Existing::Absent
        );
        assert_eq!(
            find_existing(&mut store, &draft("https://example.org", "alice", "old")),
            Existing::Absent
        );
        store.lock();
        assert_eq!(
            find_existing(&mut store, &draft(site, "alice", "old")),
            Existing::Unknown
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
