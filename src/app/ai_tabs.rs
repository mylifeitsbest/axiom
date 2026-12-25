//! Панель ИИ и вкладки: двойной поиск привязывает панель к своей вкладке,
//! панель, открытая человеком, общая. Решения — в `ai_panel::follow`, здесь
//! они применяются к панели. Страницы не из AI Mode панель отдаёт вкладкам
//! (`ai_panel::pages`).

use anyhow::Result;

use super::App;
use crate::{
    ai_panel::{
        follow::{self, Mode, Step},
        pages,
    },
    events::UserEvent,
    ipc::ToUi,
    tabs::{TabId, omnibox, script},
};

impl App {
    /// Команда интерфейса: панель открыли (Ctrl+K, кнопка, «Спросить ИИ»,
    /// повтор двойного поиска) или закрыли.
    pub(super) fn ai_command(&mut self, open: bool, query: Option<&str>) -> Result<()> {
        if !open {
            return self.ai_step(Step::Close);
        }
        // Панель ИИ живёт в обычном профиле и вошла там в Google: вопрос из окна
        // инкогнито попал бы в его историю. В окне инкогнито её нет.
        if self.win().private {
            self.send(&ToUi::Toast {
                text: "В окне инкогнито нет AI Mode",
            });
            return Ok(());
        }
        let query = query.map(str::trim).filter(|q| !q.is_empty());
        let tab = self.active_tab().and_then(|t| t.ai_query.as_deref());
        let (mode, step) = follow::on_open(
            self.ai.mode,
            self.ai.open,
            query,
            tab,
            self.ai.shown_query(),
        );
        self.ai.mode = mode;
        self.ai_step(step)
    }

    /// Вопрос из строки панели ИИ. В панели этого окна идёт разговор — вопрос
    /// дописывается в него (поле Google спрятано, см. `ai_panel::composer`), и Google
    /// помнит, о чём говорили. Разговора нет или поля на странице нет — новый разговор.
    pub(super) fn ai_ask(&mut self, query: String) -> Result<()> {
        if self.ai.open && self.ai_win == self.cur {
            let events = self.events.clone();
            let q = query.clone();
            let sent = self.ai.ask(&query, move |ok| {
                if !ok {
                    let _ = events.send_event(UserEvent::AiAskNew(q.clone()));
                }
            });
            if sent {
                return Ok(());
            }
        }
        self.ai_command(true, Some(&query))
    }

    /// Картинка идёт в форму самой панели. Изображение передаётся один раз,
    /// остальные шаги только проверяют, готова ли страница и завершилась ли загрузка.
    pub(super) fn ai_image(
        &mut self,
        request: u64,
        action: crate::ipc::ImageAction,
        query: &str,
        jpeg: Option<&str>,
    ) -> Result<()> {
        use crate::{ai_panel::composer, ipc::ImageAction};
        let win = self.cur;
        let prepare = action == ImageAction::Prepare;
        if self.win().private
            || (prepare
                && (!self.ai.open || self.ai_win != win)
                && self.ai_command(true, None).is_err())
        {
            self.send_to(
                win,
                &ToUi::AiImage {
                    request,
                    status: "error",
                },
            );
            return Ok(());
        }
        if prepare {
            self.ai.begin_image();
            self.push_state();
        }
        let reply = |status| self.send_to(win, &ToUi::AiImage { request, status });
        let Some(view) = self
            .ai
            .webview
            .as_ref()
            .filter(|_| self.ai_win == win && self.ai.open)
        else {
            reply("error");
            return Ok(());
        };
        let ready = self
            .ai
            .current_url()
            .is_some_and(|url| composer::image_page(&url));
        if !ready {
            reply(
                if matches!(action, ImageAction::Prepare | ImageAction::Check) {
                    "wait"
                } else {
                    "error"
                },
            );
            return Ok(());
        }
        let js = composer::image_js(request, action, query, jpeg)?;
        let events = self.events.clone();
        let asked = script::ask(view, &js, move |raw| {
            let status = match raw.trim() {
                r#""ready""# => "ready",
                r#""pasted""# => "pasted",
                r#""wait""# => "wait",
                r#""ok""# => "ok",
                _ if matches!(action, ImageAction::Prepare | ImageAction::Check) => "wait",
                _ => "error",
            };
            let _ = events.send_event(UserEvent::AiImage {
                win,
                request,
                status,
            });
        });
        if !asked {
            reply("error");
        }
        Ok(())
    }

    /// Панель не пустила к себе `url` — страницу не из AI Mode. Если человек сам
    /// по ней щёлкнул, она открывается во вкладке, как ссылка из панели в новом окне.
    /// Переадресация и скрипт страницы без клика, а также всё, что случилось
    /// в спрятанной панели (новый разговор грузится в ней сам), вкладок не открывают.
    pub(super) fn ai_left(&mut self, url: String) {
        let Some(webview) = self.ai.webview.as_ref().filter(|_| self.ai.open) else {
            return;
        };
        let events = self.events.clone();
        script::ask(webview, pages::CLICK_PROBE, move |raw| {
            if pages::clicked(&raw) {
                let _ = events.send_event(UserEvent::OpenTab {
                    url: url.clone(),
                    ai: true,
                    from: None,
                });
            } else {
                eprintln!("панель ИИ: переход без клика остановлен");
            }
        });
    }

    /// Панель следует за активной вкладкой: панель двойного поиска видна только
    /// на вкладках со своим запросом и при возврате ничего не перезагружает.
    pub(super) fn ai_follow_tab(&mut self) {
        let query = self.active_tab().and_then(|t| t.ai_query.as_deref());
        let step = follow::on_activate(self.ai.mode, query, self.ai.shown_query());
        // Панель открыта в другом окне: прятать её из-за вкладки этого окна незачем.
        if self.ai.open && self.ai_win != self.cur && !matches!(step, Step::Show(_)) {
            return;
        }
        self.ai_step_logged(step);
    }

    /// Закрыли вкладку, у которой был запрос `query`.
    pub(super) fn ai_tab_closed(&mut self, query: Option<&str>) {
        let step = follow::on_close(self.ai.mode, query, self.ai.shown_query());
        self.ai_step_logged(step);
    }

    /// Двойной поиск: вкладка `id` перешла на выдачу с запросом `query`.
    pub(super) fn ai_search(&mut self, id: TabId, query: &str) {
        // Двойного поиска в окне инкогнито нет: запрос ушёл бы в обычный профиль.
        if self.tabs.is_private(id) {
            return;
        }
        let active = self.tabs.is_active(id);
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        // Эту выдачу уже спрашивали: «Назад» на неё, пробуждение, перезагрузка.
        if tab.ai_query.as_deref() == Some(query) {
            return;
        }
        tab.ai_query = Some(query.to_string());
        let (mode, step) = follow::on_search(self.ai.mode, query, self.ai.shown_query(), active);
        self.ai.mode = mode;
        if self.ai_step_logged(step) {
            self.push_state();
        }
    }

    /// Поиск из адресной строки в новой вкладке (Alt+Enter). Запрос — до открытия
    /// вкладки: панель сразу покажет его, не прячась на миг.
    pub(super) fn ai_search_new_tab(&mut self, id: TabId, input: Option<&str>) {
        if !self.settings.double_search {
            return;
        }
        if let Some(omnibox::Target::Search(query)) = input.and_then(omnibox::resolve) {
            self.ai_search(id, &query);
        }
    }

    /// `true` — панель открылась, спряталась или сменила запрос.
    fn ai_step_logged(&mut self, step: Step) -> bool {
        let changed = step != Step::Keep;
        if let Err(err) = self.ai_step(step) {
            eprintln!("панель ИИ: {err:#}");
        }
        changed
    }

    fn ai_step(&mut self, step: Step) -> Result<()> {
        match step {
            Step::Keep => {}
            Step::Show(query) => self.open_ai(query.as_deref())?,
            Step::Hide | Step::Close => {
                // Панель показывала что-то с прошлого закрытия.
                let used = self.ai.mode != Mode::Closed;
                if step == Step::Close {
                    self.ai.mode = Mode::Closed;
                }
                if self.ai.open {
                    self.ai.hide();
                    // Видео из панели на весь экран не должно остаться без панели.
                    let back = self.cur;
                    self.enter(self.ai_win);
                    if self.win().fullscreen.is_on() {
                        self.sync_fullscreen();
                    }
                    self.enter(back);
                }
                // «Новый разговор при каждом открытии»: закрытая панель (человеком или
                // вместе с вкладкой своего поиска) откроется с чистого листа. Спрятанная
                // при переходе на другую вкладку — нет: она ещё следует за поиском.
                if step == Step::Close && used && self.settings.ai_new_chat {
                    if self.downloads.busy_untracked() {
                        self.ai.discard_after_download();
                    } else {
                        // Новая беседа нужна только при следующем открытии.
                        self.ai.discard();
                        self.permissions_tab_gone(crate::tabs::permissions::AI);
                    }
                }
            }
        }
        Ok(())
    }
}
