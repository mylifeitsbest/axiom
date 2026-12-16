//! Рабочие пространства окна (как в Zen): открыть, создать, назвать, удалить, перенести
//! вкладку в другое пространство. Сами пространства и то, какие вкладки в них, держит
//! `TabStore`, здесь — то, что задевает окно: активную вкладку, сессию и интерфейс.

use super::App;
use crate::{
    ipc::ToUi,
    tabs::{SpaceId, TabId, WinId, group_color, group_name, omnibox::NEWTAB, space_icon},
};

impl App {
    /// Пространства включены («Настройки → Раскладка → Рабочие пространства»; по
    /// умолчанию — да). Выключенные не пропадают: вкладки всех пространств окна видны
    /// вместе, а включили снова — каждая на месте в своём.
    pub(super) fn spaces_setting(&self) -> bool {
        self.settings
            .appearance
            .get("spaces")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    }

    /// Настройку поменяли: в полосах окон — вкладки всех пространств или только открытого.
    pub(super) fn sync_spaces_setting(&mut self) {
        let on = self.spaces_setting();
        if self.tabs.spaces_enabled() != on {
            self.tabs.set_spaces_enabled(on);
            self.push_state();
        }
    }

    /// Щелчок по пространству в переключателе: открывается вкладка, открытая в нём
    /// последней, а в пустом — новая вкладка.
    pub(super) fn switch_space(&mut self, id: SpaceId) {
        let Some(win) = self.tabs.space(id).map(|s| s.win) else {
            return;
        };
        if !self.tabs.spaces_enabled() {
            return;
        }
        let here = self
            .tabs
            .active_tab(win)
            .is_some_and(|t| self.tabs.current_space(win) == Some(id) && t.space == id);
        if here {
            return;
        }
        self.enter(win);
        let tab = self.tabs.switch_space(win, id).unwrap_or_else(|| {
            self.tabs
                .add(win, NEWTAB.into(), String::new(), false, Some(usize::MAX))
        });
        self.activate(tab);
    }

    /// Ctrl+Alt+→ и Ctrl+Alt+←: соседнее пространство окна по кругу, клавиатура — его
    /// открытой странице.
    pub(super) fn step_space(&mut self, step: isize) {
        if !self.tabs.spaces_enabled() {
            return;
        }
        if let Some(space) = self.tabs.space_beside(self.cur, step) {
            self.switch_space(space);
            self.focus_switched();
        }
    }

    /// Кнопка «+»: новое пространство сразу открывается с новой вкладкой, а интерфейс
    /// открывает его меню, чтобы назвать его и выбрать значок.
    pub(super) fn new_space(&mut self) {
        if !self.tabs.spaces_enabled() {
            return;
        }
        let win = self.cur;
        let space = self.tabs.new_space(win);
        self.switch_space(space);
        self.send_to(win, &ToUi::SpaceCreated { id: space });
    }

    /// Название, значок и цвет из меню пространства.
    pub(super) fn edit_space(
        &mut self,
        id: SpaceId,
        name: Option<&str>,
        icon: Option<&str>,
        color: Option<&str>,
    ) {
        let color = color.and_then(group_color);
        let icon = icon.and_then(space_icon);
        let Some(space) = self.tabs.space_mut(id) else {
            return;
        };
        if let Some(name) = name {
            space.name = group_name(name);
        }
        if let Some(icon) = icon {
            space.icon = icon;
        }
        if let Some(color) = color {
            space.color = color;
        }
        self.session_dirty = true;
        self.push_state();
    }

    /// «Удалить пространство»: его вкладки (и группы) переходят в соседнее, ничего не
    /// закрывается. Последнее пространство окна не удаляется.
    pub(super) fn delete_space(&mut self, id: SpaceId) {
        if self.tabs.remove_space(id).is_none() {
            return;
        }
        self.session_dirty = true;
        self.push_state();
    }

    /// «Переместить в пространство»: в пространство `space` окна вкладки или в новое
    /// (`None`). Новое сразу открывается вместе с вкладкой, и интерфейс открывает его
    /// меню; в существующее вкладка уходит последней, а здесь открывается соседняя.
    pub(super) fn space_tab(&mut self, id: TabId, space: Option<SpaceId>) {
        let Some(win) = self.tabs.win_of(id) else {
            return;
        };
        if !self.tabs.spaces_enabled() {
            return;
        }
        let (space, fresh) = match space {
            Some(space) => (space, false),
            None => (self.tabs.new_space(win), true),
        };
        // На экране — она сама или её пара (пара переезжает целиком).
        let was_active = self.tabs.is_shown(id);
        let index = self.tabs.index_of(id).unwrap_or(0);
        self.tabs.move_to_space(id, space);
        if self.tabs.space_of(id) != Some(space) {
            return;
        }
        self.session_dirty = true;
        if fresh {
            self.enter(win);
            self.activate(id);
            self.send_to(win, &ToUi::SpaceCreated { id: space });
        } else if was_active {
            self.fill_space(win, index);
        } else {
            self.push_state();
        }
    }

    /// Открытая вкладка окна `win` ушла из открытого пространства (закрыта, перенесена
    /// в другое пространство или окно; стояла на месте `index`): открыть соседнюю в том
    /// же пространстве, а если там вкладок больше нет — новую вкладку в нём.
    pub(super) fn fill_space(&mut self, win: WinId, index: usize) {
        self.enter(win);
        let next = self.tabs.successor_for(win, index).unwrap_or_else(|| {
            self.tabs
                .add(win, NEWTAB.into(), String::new(), false, Some(index))
        });
        self.activate(next);
    }
}
