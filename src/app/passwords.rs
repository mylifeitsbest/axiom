//! Фоновый владелец хранилища паролей и безопасная связь с вкладками.
//!
//! Argon2 и расшифровка списка не блокируют главный цикл. Каждая операция
//! последовательно выполняется одним потоком; интерфейс получает пароль только
//! для явного просмотра, а webview вкладки — только для подтверждённой вставки.

use std::{
    collections::HashMap,
    path::Path,
    sync::mpsc::{self, Sender},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use serde::Serialize;
use tao::event_loop::EventLoopProxy;
use zeroize::Zeroize;

use super::App;
use crate::{
    events::UserEvent,
    ipc::ToUi,
    storage::passwords::{
        ContainerView, Entry, EntryDraft, EntrySummary, PasswordStore, Secret, Status,
        generate_password, normalize_origin,
    },
    tabs::{TabId, WinId, passwords::Submission, script},
};

const OFFER_TTL: Duration = Duration::from_secs(2 * 60);
const MAX_OFFERS: usize = 8;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Snapshot {
    pub status: Status,
    pub containers: Vec<ContainerView>,
    pub entries: Vec<EntrySummary>,
    /// Итог импорта или экспорта — только окну, которое его просило.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

pub(crate) struct PendingOffer {
    pub id: u64,
    pub tab: TabId,
    draft: EntryDraft,
    at: Instant,
}

impl std::fmt::Debug for PendingOffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingOffer")
            .field("id", &self.id)
            .field("tab", &self.tab)
            .field("draft", &"[redacted]")
            .finish()
    }
}

pub(super) enum Command {
    Csv {
        win: WinId,
        request: u64,
        container: String,
        path: String,
        export: bool,
        /// Экспорт без мастер-пароля не выполняется.
        master: Secret,
    },
    List {
        win: WinId,
        request: u64,
        container: Option<String>,
        query: String,
    },
    Unlock {
        win: WinId,
        request: u64,
        master: Secret,
        confirmation: Secret,
    },
    Lock {
        win: WinId,
        request: u64,
    },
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
        master: Option<String>,
        confirmation: Option<String>,
    },
    Fill {
        tab: TabId,
        origin: String,
        container: String,
        id: String,
    },
    OfferSave {
        offer: PendingOffer,
        master: Option<String>,
        confirmation: Option<String>,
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
    Offer {
        offer: PendingOffer,
        result: Result<Snapshot, String>,
    },
    AutoLock {
        result: Result<Snapshot, String>,
    },
}

pub(super) struct Manager {
    tx: Sender<Command>,
    worker: Option<JoinHandle<()>>,
    status: Status,
    offers: HashMap<u64, PendingOffer>,
    next_offer: u64,
}

impl Manager {
    pub fn new(root: &Path, events: EventLoopProxy<UserEvent>) -> Self {
        let store = PasswordStore::new(root);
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
        }
    }

    pub(super) fn command(&self, command: Command) {
        if self.tx.send(command).is_err() {
            eprintln!("менеджер паролей: фоновый поток недоступен");
        }
    }

    fn submit(&mut self, submission: &Submission) -> u64 {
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
        let id = self.next_offer;
        self.next_offer = self.next_offer.wrapping_add(1).max(1);
        self.offers.insert(
            id,
            PendingOffer {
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
                at: Instant::now(),
            },
        );
        id
    }

    fn restore(&mut self, offer: PendingOffer) {
        self.offers.insert(offer.id, offer);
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
                let result = snapshot(&mut store, container.as_deref(), &query);
                emit(
                    &events,
                    Event::State {
                        win,
                        request,
                        result,
                    },
                );
            }
            Command::Unlock {
                win,
                request,
                master,
                confirmation,
            } => {
                let result = open_vault(&mut store, master.expose(), confirmation.expose());
                drop((master, confirmation));
                changed(&events, &mut store, win, request, result);
            }
            Command::Lock { win, request } => {
                store.lock();
                changed(&events, &mut store, win, request, Ok(()));
            }
            Command::Csv {
                win,
                request,
                container,
                path,
                export,
                master,
            } => {
                let path = Path::new(&path);
                let result = if export {
                    store
                        .export_csv(&container, path, master.expose())
                        .map(|count| {
                            format!(
                                "Экспортировано записей: {count}. Пароли в файле не зашифрованы — \
                                 удалите его, когда перенесёте их."
                            )
                        })
                } else {
                    store
                        .import_csv(&container, path)
                        .map(|report| report.summary())
                };
                drop(master);
                reported(
                    &events,
                    &mut store,
                    win,
                    request,
                    result.map(Some).map_err(error),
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
            Command::FillList {
                tab,
                origin,
                master,
                confirmation,
            } => fill_list(&mut store, &events, tab, origin, master, confirmation),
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
            Command::OfferSave {
                offer,
                master,
                confirmation,
            } => save_offer(&mut store, &events, offer, master, confirmation),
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
    let _ = events.send_event(UserEvent::Passwords(event));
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
    })
}

fn changed(
    events: &EventLoopProxy<UserEvent>,
    store: &mut PasswordStore,
    win: WinId,
    request: u64,
    result: Result<(), String>,
) {
    reported(events, store, win, request, result.map(|()| None));
}

/// Как [`changed`], но с итогом для человека (импорт, экспорт): его видит
/// только окно, которое просило, остальные получают одно новое состояние.
fn reported(
    events: &EventLoopProxy<UserEvent>,
    store: &mut PasswordStore,
    win: WinId,
    request: u64,
    result: Result<Option<String>, String>,
) {
    match result.and_then(|notice| snapshot(store, None, "").map(|state| (state, notice))) {
        Ok((state, notice)) => {
            emit(
                events,
                Event::State {
                    win,
                    request,
                    result: Ok(Snapshot {
                        notice,
                        ..state.clone()
                    }),
                },
            );
            emit(
                events,
                Event::State {
                    win,
                    request: 0,
                    result: Ok(state),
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

/// Создание и разблокировка используют один и тот же путь и для страницы, и для панели.
fn open_vault(store: &mut PasswordStore, master: &str, confirmation: &str) -> Result<(), String> {
    if store.status().configured {
        store.unlock(master).map_err(error)
    } else {
        if master != confirmation {
            return Err("Мастер-пароли не совпадают".into());
        }
        store.create(master).map_err(error)
    }
}

fn fill_list(
    store: &mut PasswordStore,
    events: &EventLoopProxy<UserEvent>,
    tab: TabId,
    origin: String,
    master: Option<String>,
    confirmation: Option<String>,
) {
    let mut error_text = None;
    if let Some(mut master) = master {
        let mut confirmation = confirmation.unwrap_or_default();
        let result = open_vault(store, &master, &confirmation);
        master.zeroize();
        confirmation.zeroize();
        if let Err(err) = result {
            error_text = Some(err);
        } else if let Ok(state) = snapshot(store, None, "") {
            emit(
                events,
                Event::State {
                    win: 0,
                    request: 0,
                    result: Ok(state),
                },
            );
        }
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

fn save_offer(
    store: &mut PasswordStore,
    events: &EventLoopProxy<UserEvent>,
    mut offer: PendingOffer,
    master: Option<String>,
    confirmation: Option<String>,
) {
    let result = (|| {
        if let Some(master) = master.as_deref() {
            open_vault(store, master, confirmation.as_deref().unwrap_or_default())?;
        } else if !store.is_unlocked() {
            return Err("Введите мастер-пароль".into());
        }
        if offer.draft.container.is_empty() {
            let mut containers = store.containers().map_err(error)?;
            if containers.is_empty() {
                containers.push(store.create_container("Личные").map_err(error)?);
            }
            offer.draft.container = containers[0].id.clone();
        }
        store
            .save(EntryDraft {
                id: offer.draft.id.clone(),
                container: offer.draft.container.clone(),
                origin: offer.draft.origin.clone(),
                username: offer.draft.username.clone(),
                password: offer.draft.password.clone(),
                note: offer.draft.note.clone(),
            })
            .map_err(error)?;
        snapshot(store, None, "")
    })();
    if let Some(mut master) = master {
        master.zeroize();
    }
    if let Some(mut confirmation) = confirmation {
        confirmation.zeroize();
    }
    emit(events, Event::Offer { offer, result });
}

impl App {
    pub(super) fn password_submit(&mut self, submission: Submission) {
        if self.live_password_origin(submission.tab).ok().as_deref()
            != Some(submission.origin.as_str())
        {
            return;
        }
        let id = self.passwords.submit(&submission);
        self.send(&ToUi::PasswordOffer {
            id,
            tab: submission.tab,
            origin: submission.origin.clone(),
            username: submission.username.clone(),
            configured: self.passwords.status.configured,
            unlocked: self.passwords.status.unlocked,
        });
    }

    pub(super) fn password_event(&mut self, event: Event) {
        match event {
            Event::State {
                request, result, ..
            } => match result {
                Ok(state) => {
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
            Event::Offer { offer, result } => {
                let id = offer.id;
                match result {
                    Ok(state) => {
                        self.passwords.status = state.status.clone();
                        self.send(&ToUi::PasswordOfferDone { id, error: None });
                        self.send(&ToUi::PasswordState {
                            request: 0,
                            global: true,
                            state: Some(state),
                            error: None,
                        });
                        self.send(&ToUi::Toast {
                            text: "Пароль сохранён локально",
                        });
                    }
                    Err(error) => {
                        self.passwords.restore(offer);
                        self.send(&ToUi::PasswordOfferDone {
                            id,
                            error: Some(error),
                        });
                    }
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
        self.passwords.command(Command::List {
            win: self.cur,
            request: 0,
            container: None,
            query: String::new(),
        });
    }

    pub(super) fn passwords_tick(&mut self) {
        self.passwords.command(Command::Tick);
        let ids = self.passwords.prune_offers();
        if !ids.is_empty() {
            self.send(&ToUi::PasswordOffersClear { ids });
        }
    }

    pub(super) fn password_offer_save(
        &mut self,
        id: u64,
        container: Option<String>,
        mut master: Option<String>,
        mut confirmation: Option<String>,
    ) {
        if let Some(mut offer) = self.passwords.offers.remove(&id) {
            offer.draft.container = container.unwrap_or_default();
            self.passwords.command(Command::OfferSave {
                offer,
                master: master.take(),
                confirmation: confirmation.take(),
            });
        } else {
            if let Some(master) = &mut master {
                master.zeroize();
            }
            if let Some(confirmation) = &mut confirmation {
                confirmation.zeroize();
            }
        }
    }

    pub(super) fn password_offer_dismiss(&mut self, id: u64) {
        self.passwords.offers.remove(&id);
    }

    pub(super) fn password_fill_panel(&mut self, tab: TabId) {
        match self.live_password_origin(tab) {
            Ok(origin) => self.passwords.command(Command::FillList {
                tab,
                origin,
                master: None,
                confirmation: None,
            }),
            Err(error) => self.send(&ToUi::Toast { text: &error }),
        }
    }

    pub(super) fn password_fill_unlock(
        &mut self,
        tab: TabId,
        master: String,
        confirmation: String,
    ) {
        match self.live_password_origin(tab) {
            Ok(origin) => self.passwords.command(Command::FillList {
                tab,
                origin,
                master: Some(master),
                confirmation: Some(confirmation),
            }),
            Err(error) => {
                let mut master = master;
                let mut confirmation = confirmation;
                master.zeroize();
                confirmation.zeroize();
                self.send(&ToUi::Toast { text: &error });
            }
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
            let _ = events.send_event(UserEvent::Passwords(Event::FillResult {
                tab,
                ok: answer.trim() == "true",
            }));
        }) {
            self.send(&ToUi::Toast {
                text: "Не удалось вставить пароль на этой странице",
            });
        }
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
