//! Диспетчер задач (`axiom://tasks`, Shift+Esc). Своего webview у вкладки нет:
//! страницу рисует интерфейс (`ui/tasks.js`) и раз в секунду, пока она на экране,
//! просит свежий замер. Тот же замер нужен карточке вкладки под курсором (память
//! вкладки). Здесь — замер и кнопки «Усыпить».

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use super::App;
use crate::{
    events::UserEvent,
    ipc::ToUi,
    tabs::{TASKS, TASKS_TITLE, TabId},
    taskman::{Owner, Sampler, engine},
};

/// Движок не ответил за это время — спрашиваем заново.
const ANSWER_LIMIT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct State {
    sampler: Sampler,
    /// Номер последнего замера: ответы на прежние не считаются.
    serial: u64,
    waiting: Option<Waiting>,
}

struct Waiting {
    display: bool,
    trim: bool,
    at: Instant,
    /// Сколько окружений ещё не ответило.
    left: usize,
    got: Vec<(u32, Vec<engine::EngineProc>)>,
}

impl App {
    /// Shift+Esc и пункт меню: диспетчер один — есть, так переходим на него,
    /// нет — открываем рядом с активной. Shift+Esc на самом диспетчере закрывает
    /// его и возвращает туда, откуда открыли.
    pub(super) fn toggle_tasks(&mut self) {
        match self.tabs.tasks() {
            Some(id) if self.tabs.is_active(id) => self.close_tab_with(id, false),
            _ => self.open_tasks(),
        }
    }

    pub(super) fn open_tasks(&mut self) {
        if !self.leave_private(TASKS) {
            return;
        }
        if let Some(id) = self.tabs.tasks() {
            self.bring_tab(id);
            return;
        }
        let from = self.active();
        let id = self
            .tabs
            .add(self.cur, TASKS.into(), TASKS_TITLE.into(), false, None);
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.opener = from;
        }
        self.activate(id);
    }

    /// Интерфейс просит замер: диспетчер на экране или карточка вкладки под курсором.
    /// Сначала движок говорит, чьи процессы (асинхронно, по окружению на каждый
    /// главный процесс), потом — память и процессор у системы.
    pub(super) fn tasks_request(&mut self) {
        self.start_measurement(true);
    }

    #[cfg(windows)]
    pub(super) fn measure_for_sleep(&mut self) {
        self.start_measurement(false);
    }

    fn start_measurement(&mut self, display: bool) {
        if let Some(waiting) = &mut self.tasks.waiting
            && waiting.at.elapsed() < ANSWER_LIMIT
        {
            waiting.display |= display;
            waiting.trim |= !display;
            return;
        }
        self.tasks.serial += 1;
        let serial = self.tasks.serial;
        // По одному webview на окружение: у панели ИИ с прокси оно своё.
        let mut asked: Vec<u32> = Vec::new();
        for webview in self.live_webviews().map(|(_, w)| w) {
            let Some(browser) = engine::browser_pid(webview) else {
                continue;
            };
            if asked.contains(&browser) {
                continue;
            }
            let events = self.events.clone();
            let sent = engine::query(webview, move |procs| {
                let _ = events.send_event(UserEvent::TaskProcs {
                    serial,
                    browser,
                    procs,
                });
            });
            if sent {
                asked.push(browser);
            }
        }
        if asked.is_empty() {
            self.tasks.waiting = None;
            self.tasks_finish(Vec::new(), display, !display);
            return;
        }
        self.tasks.waiting = Some(Waiting {
            display,
            trim: !display,
            at: Instant::now(),
            left: asked.len(),
            got: Vec::new(),
        });
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn on_task_procs(
        &mut self,
        serial: u64,
        browser: u32,
        procs: Option<Vec<engine::EngineProc>>,
    ) {
        if serial != self.tasks.serial {
            return;
        }
        let Some(waiting) = self.tasks.waiting.as_mut() else {
            return;
        };
        if let Some(procs) = procs {
            waiting.got.push((browser, procs));
        }
        waiting.left = waiting.left.saturating_sub(1);
        if waiting.left > 0 {
            return;
        }
        if let Some(done) = self.tasks.waiting.take() {
            self.tasks_finish(done.got, done.display, done.trim);
        }
    }

    fn tasks_finish(
        &mut self,
        engine: Vec<(u32, Vec<engine::EngineProc>)>,
        display: bool,
        trim: bool,
    ) {
        if !display && engine.is_empty() {
            self.trim_background(&[]);
            return;
        }
        // Чья страница в каком главном фрейме: вкладки, интерфейс, панель ИИ.
        let mut owners: HashMap<(u32, u32), Owner> = HashMap::new();
        for (owner, webview) in self.live_webviews() {
            if let (Some(browser), Some(frame)) =
                (engine::browser_pid(webview), engine::main_frame(webview))
            {
                owners.insert((browser, frame), owner);
            }
        }
        let tree = crate::taskman::os::tree(std::process::id());
        if tree.is_empty() {
            if trim {
                self.trim_background(&[]);
            }
            return;
        }
        let mut view = self
            .tasks
            .sampler
            .measure(&tree, &engine, &owners, Instant::now());
        if let Some((free, total)) = crate::system::memory::ram() {
            view.ram_free = free;
            view.ram_total = total;
        }
        if trim {
            self.trim_background(&view.tabs);
        }
        if display {
            self.send(&ToUi::Tasks(view));
        }
    }

    /// Webview, у которых есть страница: интерфейс, панель ИИ и вкладки.
    fn live_webviews(&self) -> impl Iterator<Item = (Owner, &wry::WebView)> {
        self.wins
            .iter()
            .map(|w| (Owner::Ui, &w.ui))
            .chain(self.ai.webview.iter().map(|w| (Owner::Ai, w)))
            .chain(
                self.tabs
                    .iter()
                    .filter_map(|t| Some((Owner::Tab(t.id), t.webview.as_ref()?))),
            )
    }

    /// «Усыпить» у вкладки: человек просит сам — «не усыплять» и звук не мешают.
    /// Не усыпляем только скачивающую (загрузка оборвётся) и с недописанным текстом.
    pub(super) fn tasks_sleep(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get(id) else {
            return;
        };
        if tab.webview.is_none() || tab.is_internal() || self.tabs.is_shown(id) {
            return;
        }
        if self.downloads.is_busy(id) {
            self.send(&ToUi::Toast {
                text: "Во вкладке идёт скачивание — она не уснёт, пока оно не закончится",
            });
            return;
        }
        if let Some(tab) = self.tabs.get_mut(id) {
            tab.sleep_requested = None;
            tab.keep_alive = false;
        }
        self.request_sleep(id, true);
    }

    /// «Усыпить фоновые»: те же вкладки, что усыпил бы таймер (без звука,
    /// без «не усыплять», без скачиваний).
    pub(super) fn tasks_sleep_all(&mut self) {
        let ids: Vec<TabId> = self
            .sleep_candidates()
            .into_iter()
            .map(|(_, id)| id)
            .collect();
        if ids.is_empty() {
            self.send(&ToUi::Toast {
                text: "Усыплять нечего: фоновые вкладки уже спят или их нельзя усыпить",
            });
            return;
        }
        for &id in &ids {
            self.request_sleep(id, false);
        }
    }
}
