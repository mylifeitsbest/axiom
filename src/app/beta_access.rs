//! Закрытая бета в приложении: заявка из настроек, решение по ней и откат
//! бета-сборки на выпуск, когда доступа к бете нет (см. `update::beta`).

use super::App;
use crate::{
    downloads::Status as Download,
    ipc::ToUi,
    update::{Version, beta},
};

impl App {
    /// Следить ли за бетой: переключатель включён и заявку одобрили.
    pub(super) fn beta_wanted(&mut self) -> bool {
        let approved = beta::status() == beta::Status::Approved;
        self.settings
            .beta_channel(Version::current().is_beta() && approved)
            && approved
    }

    /// Ответ сервера о заявке: на «Отправить заявку» (`apply`), на вопрос о ней
    /// или отказ отдать бета-сборку.
    pub(super) fn on_beta(&mut self, result: Result<beta::Status, String>, apply: bool) {
        let status = match result {
            Ok(status) => status,
            Err(error) => {
                if apply {
                    let text = format!("Заявка не отправлена: {error}");
                    self.send(&ToUi::Toast { text: &text });
                    // Окошко приглашения снова даст нажать «Отправить».
                    self.push_update(false);
                }
                return;
            }
        };
        let changed = beta::set(status);
        match status {
            beta::Status::Approved if changed => {
                // Пустили — бета включается сама.
                self.set_beta_setting(true);
                self.updater.check(&self.events, false);
                self.send(&ToUi::Toast {
                    text: "Вас приняли в бета-тест: бета-версии включены",
                });
            }
            beta::Status::Pending if apply && beta::is_former() => {
                self.send(&ToUi::Toast {
                    text: "Спасибо! Добавим вас в группу бета-тестеров в Telegram",
                });
                self.check_beta_rollback();
            }
            beta::Status::Pending if apply => self.send(&ToUi::Toast {
                text: "Заявка отправлена. Когда её рассмотрят, бета включится сама",
            }),
            beta::Status::Revoked | beta::Status::Rejected | beta::Status::None if changed => {
                self.set_beta_setting(false);
                if status == beta::Status::Revoked {
                    self.send(&ToUi::Toast {
                        text: "Доступ к бета-тесту отозван",
                    });
                }
                self.check_beta_rollback();
            }
            _ => {}
        }
        self.push_update(false);
    }

    /// Переключатель «Бета-версии» сменил сам Axiom (одобрили или отозвали заявку):
    /// в настройки, в проверку обновлений и интерфейсу.
    fn set_beta_setting(&mut self, on: bool) {
        self.settings.beta = Some(on);
        self.persist_settings();
        let beta = self.beta_wanted();
        self.updater.set_beta(beta);
        crate::stats::set_beta(self.updater.beta());
        self.send(&ToUi::Settings {
            settings: &self.settings,
        });
    }

    /// Бета-сборка без доступа к бете возвращается на выпуск — но не пока заявка
    /// ждёт решения (см. `beta::rollback_wanted`). Пока идут загрузки файлов, ждём:
    /// перезапуск их прервал бы. Вызывается при запуске и по таймеру.
    pub(super) fn check_beta_rollback(&mut self) {
        if !Version::current().is_beta() || beta::status() == beta::Status::Approved {
            return;
        }
        if self.settings.beta != Some(false) {
            self.set_beta_setting(false);
        }
        if beta::invite_open() {
            beta::invite_shown();
        }
        if !beta::rollback_wanted() {
            return;
        }
        if self.updater.rollback_due() || !self.rolling_back() {
            if self.downloads.iter().any(|d| d.status == Download::Active) {
                return;
            }
            if self.updater.rollback(&self.events) {
                self.send(&ToUi::Toast {
                    text: "Бета-тест теперь по заявке: возвращаю обычную версию Axiom",
                });
                self.push_update(false);
            }
        }
    }

    fn rolling_back(&self) -> bool {
        self.updater.rolling_back()
    }

    /// Ответ на приглашение бывшему бета-тестеру: ник в Telegram или «Не надо» (`None`).
    pub(super) fn beta_invite(&mut self, telegram: Option<String>) {
        let Some(input) = telegram else {
            beta::invite_answered();
            self.push_update(false);
            self.check_beta_rollback();
            return;
        };
        match beta::telegram(&input) {
            Some(nick) => beta::apply(&nick, "Был в открытой бете", true, &self.events),
            None => self.send(&ToUi::Toast {
                text: "Не похоже на ник в Telegram: 5–32 латинские буквы, цифры или _",
            }),
        }
    }
}
