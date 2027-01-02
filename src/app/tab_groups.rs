//! Группы вкладок (как в Chrome): добавить вкладку в группу, назвать и покрасить
//! группу, свернуть, разгруппировать, закрыть, открыть в ней новую вкладку.
//! Порядок вкладок и сами группы держит `TabStore`, здесь — то, что задевает окно:
//! активную вкладку, webview, сессию и интерфейс.

use super::App;
use crate::{
    ipc::ToUi,
    tabs::{GroupId, TabId, group_color, group_name, omnibox::NEWTAB},
};

impl App {
    /// «Добавить в группу»: в группу `group` этого окна или в новую (`None`) —
    /// новой интерфейс сразу открывает меню, чтобы её назвать.
    pub(super) fn group_tab(&mut self, id: TabId, group: Option<GroupId>) {
        let Some(win) = self.tabs.win_of(id) else {
            return;
        };
        let (group, fresh) = match group {
            Some(g) => (g, false),
            None => (self.tabs.new_group(win), true),
        };
        self.tabs.set_group(id, Some(group));
        if self.tabs.group_of(id) != Some(group) {
            return;
        }
        self.session_dirty = true;
        self.push_state();
        if fresh {
            self.send_to(win, &ToUi::GroupCreated { id: group });
        }
    }

    /// «Убрать из группы»: вкладка встаёт сразу за группой.
    pub(super) fn ungroup_tab(&mut self, id: TabId) {
        if self.tabs.group_of(id).is_none() {
            return;
        }
        self.tabs.set_group(id, None);
        self.session_dirty = true;
        self.push_state();
    }

    /// Название и цвет группы из её меню.
    pub(super) fn edit_group(&mut self, id: GroupId, name: Option<&str>, color: Option<&str>) {
        let color = color.and_then(group_color);
        let Some(group) = self.tabs.group_mut(id) else {
            return;
        };
        if let Some(name) = name {
            group.name = group_name(name);
        }
        if let Some(color) = color {
            group.color = color;
        }
        self.session_dirty = true;
        self.push_state();
    }

    /// Щелчок по метке группы. Сворачивают группу с активной вкладкой — активной
    /// становится соседняя вне группы (правее, иначе левее), как в Chrome; других
    /// вкладок в окне нет — открывается новая вкладка за группой.
    pub(super) fn collapse_group(&mut self, id: GroupId, collapsed: bool) {
        let Some(win) = self.tabs.group(id).map(|g| g.win) else {
            return;
        };
        if collapsed && self.tabs.active(win).and_then(|a| self.tabs.group_of(a)) == Some(id) {
            self.leave_group(id);
        }
        self.tabs.set_collapsed(id, collapsed);
        self.session_dirty = true;
        self.push_state();
    }

    /// Активная вкладка окна группы `id` уходит из неё: на соседнюю видимую вкладку
    /// вне группы, а если такой нет — на новую вкладку сразу за группой.
    fn leave_group(&mut self, id: GroupId) {
        let Some(win) = self.tabs.group(id).map(|g| g.win) else {
            return;
        };
        let strip: Vec<(TabId, bool)> = self
            .tabs
            .in_window(win)
            .map(|t| (t.id, t.group != Some(id) && !self.tabs.is_hidden(t)))
            .collect();
        let end = strip
            .iter()
            .rposition(|&(t, _)| self.tabs.group_of(t) == Some(id))
            .unwrap_or(0);
        let next = strip
            .iter()
            .skip(end + 1)
            .find(|(_, ok)| *ok)
            .or_else(|| strip.iter().take(end).rev().find(|(_, ok)| *ok))
            .map(|&(t, _)| t);
        self.enter(win);
        let next = next.unwrap_or_else(|| {
            self.tabs
                .add(win, NEWTAB.into(), String::new(), false, Some(end + 1))
        });
        self.activate(next);
    }

    /// «Разгруппировать»: вкладки остаются на местах.
    pub(super) fn ungroup(&mut self, id: GroupId) {
        if self.tabs.group(id).is_none() {
            return;
        }
        self.tabs.ungroup(id);
        self.session_dirty = true;
        self.push_state();
    }

    /// «Закрыть группу»: все её вкладки, справа налево — Ctrl+Shift+T вернёт их по
    /// одной в ту же группу. Окно при этом не закрывается: были в нём только вкладки
    /// группы — остаётся новая вкладка.
    pub(super) fn close_group(&mut self, id: GroupId) {
        let Some(win) = self.tabs.group(id).map(|g| g.win) else {
            return;
        };
        let tabs = self.tabs.group_tabs(id);
        if !self.confirm_tabs(tabs.len()) {
            return;
        }
        // Сначала увести активную из группы: иначе закрытие будило бы одну её вкладку
        // за другой.
        if self.tabs.active(win).is_some_and(|a| tabs.contains(&a)) {
            self.leave_group(id);
        }
        for tab in tabs.into_iter().rev() {
            self.close_tab(tab);
        }
    }

    /// «Новая вкладка в группе»: в конце группы, сразу открытая.
    pub(super) fn group_new_tab(&mut self, id: GroupId) {
        let Some(win) = self.tabs.group(id).map(|g| g.win) else {
            return;
        };
        self.enter(win);
        let tab = self.tabs.add_in_group(
            win,
            self.new_tab_url(),
            String::new(),
            false,
            Some(usize::MAX),
            Some(id),
        );
        self.activate(tab);
    }
}
