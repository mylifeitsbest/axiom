use super::{App, GroupId, NEWTAB, Settings, TabId};

impl Settings {
    pub(super) fn tab_flag(&self, key: &str) -> bool {
        self.appearance
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(matches!(key, "tabKeepWindow" | "tabRelated"))
    }

    pub(super) fn tab_choice(&self, key: &str) -> &str {
        self.appearance
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
    }
}

impl App {
    pub(super) fn new_tab_url(&self) -> String {
        let s = &self.settings;
        if self.win().private {
            return NEWTAB.into();
        }
        #[cfg(windows)]
        if s.tab_flag("tabExtension")
            && let Some(url) = &self.extension_newtab
        {
            return url.clone();
        }
        match s.tab_choice("tabStart") {
            "speed" | "blank" => NEWTAB.into(),
            "custom" => crate::storage::pinned::normalize(s.tab_choice("tabUrl"))
                .unwrap_or_else(|| NEWTAB.into()),
            _ => s.home_url(false),
        }
    }

    pub(super) fn tab_position(&mut self, from: Option<TabId>) -> (Option<usize>, Option<GroupId>) {
        let mode = self.settings.tab_choice("tabPlace");
        if mode == "end" {
            return (Some(usize::MAX), None);
        }
        let source = if mode == "active" {
            self.active()
        } else {
            from.or_else(|| self.active())
        };
        let Some(id) = source.filter(|&id| self.tabs.win_of(id) == Some(self.cur)) else {
            return (None, None);
        };
        if mode == "group"
            && self.tabs.group_of(id).is_none()
            && self
                .tabs
                .get(id)
                .is_some_and(|t| !t.pinned && !t.is_internal())
            && self.tabs.partner(id).is_none()
        {
            let group = self.tabs.new_group(self.cur);
            self.tabs.set_group(id, Some(group));
        }
        let at = if mode == "active" {
            self.tabs.index_of(id).map(|i| i + 1)
        } else {
            self.tabs.child_index(id)
        };
        (at, self.tabs.group_of(id))
    }

    pub(super) fn after_close(&self, id: TabId, index: usize) -> Option<TabId> {
        self.settings.close_target(&self.tabs, id, index)
    }
}

impl Settings {
    fn close_target(&self, tabs: &super::TabStore, id: TabId, index: usize) -> Option<TabId> {
        let current = tabs.get(id)?;
        if self.tab_flag("tabRelated")
            && let Some(parent) = current.opener
            && tabs
                .get(parent)
                .is_some_and(|t| t.win == current.win && !tabs.off_space(t))
        {
            return Some(parent);
        }
        match self.tab_choice("tabAfter") {
            "left" => tabs
                .in_window(current.win)
                .take(index)
                .filter(|t| !tabs.is_hidden(t))
                .last(),
            "right" => None,
            _ => tabs
                .visible(current.win)
                .filter(|t| t.id != id && t.visited)
                .max_by_key(|t| t.last_active),
        }
        .map(|t| t.id)
    }
}

impl App {
    pub(super) fn confirm_tabs(&self, count: usize) -> bool {
        if !self.settings.tab_flag("tabConfirm") {
            return true;
        }
        let limit = self
            .settings
            .tab_choice("tabLimit")
            .parse::<usize>()
            .unwrap_or(10)
            .clamp(2, 999);
        if count < limit {
            return true;
        }
        #[cfg(windows)]
        {
            use tao::platform::windows::WindowExtWindows;
            use windows::Win32::{
                Foundation::HWND,
                UI::WindowsAndMessaging::{
                    IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO, MessageBoxW,
                },
            };
            let question = windows_core::HSTRING::from(format!(
                "Количество вкладок для закрытия — {count}. Закрыть их?"
            ));
            let hwnd = HWND(self.win().window.hwnd() as _);
            // SAFETY: окно принадлежит текущему потоку, строки живут до возврата.
            unsafe {
                MessageBoxW(
                    Some(hwnd),
                    &question,
                    windows_core::w!("Axiom"),
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                ) == IDYES
            }
        }
        #[cfg(not(windows))]
        {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_prefers_parent_then_selected_policy() {
        let mut tabs = super::super::TabStore::default();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|s| {
            tabs.add(
                1,
                format!("https://{s}.example/"),
                s.into(),
                false,
                Some(usize::MAX),
            )
        });
        tabs.set_active(a);
        tabs.set_active(c);
        if let Some(tab) = tabs.get_mut(c) {
            tab.opener = Some(d);
        }
        let mut s = Settings::default();
        assert_eq!(s.close_target(&tabs, c, 2), Some(d));
        s.appearance.insert("tabRelated".into(), false.into());
        assert_eq!(s.close_target(&tabs, c, 2), Some(a));
        s.appearance.insert("tabAfter".into(), "left".into());
        assert_eq!(s.close_target(&tabs, c, 2), Some(b));
        s.appearance.insert("tabAfter".into(), "right".into());
        assert_eq!(s.close_target(&tabs, c, 2), None);
        tabs.remove(c, false);
        assert_eq!(tabs.successor_for(1, 2), Some(d));
    }
}
