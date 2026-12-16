//! Вопросы помощника к ИИ (см. `crate::agent`): отправить и вернуть ответ окну,
//! которое спрашивало.

use super::{App, windows};
use crate::{agent::Reply, ipc::ToUi};

impl App {
    pub(super) fn agent_ask(&mut self, id: u32, body: String) {
        let win = self.win();
        // Выключено или окно инкогнито — никуда не отправляем: помощник ответит сам.
        if !self.settings.helper_ai || win.private {
            self.send(&ToUi::AgentReply {
                id,
                reply: None,
                error: Some("off"),
            });
            return;
        }
        crate::agent::ask(win.id, id, body, &self.events);
    }

    pub(super) fn on_agent(&self, reply: Reply) {
        // Окно могли закрыть, пока модель думала.
        let Some(win) = self.win_by(reply.win) else {
            return;
        };
        let (reply_value, error) = match &reply.result {
            Ok(value) => (Some(value), None),
            Err(err) => (None, Some(err.as_str())),
        };
        windows::send_ui(
            &win.ui,
            &ToUi::AgentReply {
                id: reply.id,
                reply: reply_value,
                error,
            },
        );
    }
}
