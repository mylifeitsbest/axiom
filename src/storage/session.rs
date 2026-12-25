//! Сессия: открытые окна и их вкладки восстанавливаются лениво (спящими) при запуске.
//!
//! Вкладки всех окон лежат одним списком `tabs`, окно за окном, а `windows` говорит,
//! сколько из них у каждого окна. Версии с одним окном поля `windows` не знают и
//! открывают все вкладки в одном окне — ни одна не теряется.
//!
//! Группы вкладок — списком `groups`, а вкладка группы называет номер своей группы.
//! Версии без групп этих полей не знают и открывают те же вкладки без групп.
//!
//! Пару разделённого вида помнит левая вкладка (`split` — доля её половины), пара ей —
//! следующая вкладка того же окна.
//!
//! Рабочие пространства — у своего окна (`SavedWindow::spaces`), а вкладка не первого
//! пространства называет номер своего. Версии без пространств этих полей не знают и
//! открывают вкладки всех пространств окна вместе, в одной полосе.

use serde::{Deserialize, Serialize};

use super::{Paths, read_json, write_json};
use crate::tabs::{DOWNLOADS, HISTORY, SETTINGS, TASKS};

const FILE: &str = "session.json";
const MAX_TABS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub ai: bool,
    /// «Не усыплять»: после запуска вкладка сразу грузится, а не спит до первого клика.
    #[serde(default)]
    pub no_sleep: bool,
    /// Громкость вкладки, 0–100. Полная в файл не пишется: так её и читают старые версии.
    #[serde(default = "full_volume", skip_serializing_if = "is_full_volume")]
    pub volume: u8,
    /// Закреплённая вкладка. Обычная поля не пишет; старые версии его не знают и
    /// открывают её обычной на том же месте — закреплённые и так стоят первыми.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// Номер группы вкладки из `Session::groups`; нет — вкладка не в группе.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u64>,
    /// Левая вкладка разделённого вида: доля её половины, а пара ей — следующая
    /// вкладка окна. Старые версии поля не знают и открывают обе вкладки как обычные.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<f64>,
    /// Номер пространства вкладки из `SavedWindow::spaces` её окна; нет (или такого
    /// номера нет) — первое пространство окна.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<u64>,
}

/// Рабочее пространство окна в сессии.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSpace {
    /// Номер, по которому пространство находят его вкладки (только внутри файла).
    pub id: u64,
    #[serde(default)]
    pub name: String,
    /// Эмодзи; пустой — без значка.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// Цвет по имени (`tabs::GROUP_COLORS`); незнакомый — синий.
    #[serde(default)]
    pub color: String,
    /// Вкладка, открытая в нём последней, — номер среди вкладок окна.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<usize>,
}

/// Группа вкладок в сессии.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedGroup {
    /// Номер, по которому группу находят её вкладки (только внутри файла).
    pub id: u64,
    #[serde(default)]
    pub name: String,
    /// Цвет по имени (`tabs::GROUP_COLORS`); незнакомый — серый.
    #[serde(default)]
    pub color: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub collapsed: bool,
}

fn full_volume() -> u8 {
    crate::tabs::volume::FULL
}

fn is_full_volume(volume: &u8) -> bool {
    *volume >= crate::tabs::volume::FULL
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    /// Вкладки всех окон по порядку: окно за окном.
    pub tabs: Vec<SavedTab>,
    /// Активная вкладка — номер в `tabs` (для версий с одним окном).
    pub active: usize,
    /// Окна по порядку вкладок в `tabs`. Пусто (сессия версии с одним окном) —
    /// все вкладки в одном окне. После `load` здесь всегда хотя бы одно окно.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<SavedWindow>,
    /// Группы вкладок всех окон.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<SavedGroup>,
}

/// Окно сессии.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindow {
    /// Сколько вкладок из `Session::tabs` (подряд) — этого окна.
    pub tabs: usize,
    /// Активная вкладка окна — номер среди его вкладок.
    #[serde(default)]
    pub active: usize,
    /// Где окно было в обычном виде (не свёрнутым и не развёрнутым).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub maximized: bool,
    /// Рабочие пространства окна по порядку. Пусто — у окна одно «Основное».
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spaces: Vec<SavedSpace>,
}

/// Место окна на экране в физических пикселях: левый верхний угол и размер.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Session {
    pub fn load(paths: &Paths) -> Option<Self> {
        let s: Session = read_json(&paths.root.join(FILE))?;
        s.normalized()
    }

    /// Окна с их вкладками: только то, что можно открыть, активная — на месте.
    /// `None` — открывать нечего.
    fn normalized(mut self) -> Option<Self> {
        let total = self.tabs.len();
        // Окна не сходятся с вкладками (файл старой версии или испорчен) — одно окно.
        if self.windows.is_empty() || self.windows.iter().map(|w| w.tabs).sum::<usize>() != total {
            let place = self.windows.first().and_then(|w| w.place);
            self.windows = vec![SavedWindow {
                tabs: total,
                active: self.active,
                place,
                maximized: false,
                spaces: Vec::new(),
            }];
        }
        // Вкладки настроек, истории, диспетчера задач и загрузок восстанавливаются
        // ими же, но только по одной на все окна.
        let (mut settings, mut history, mut tasks, mut downloads) = (false, false, false, false);
        let mut tabs = std::mem::take(&mut self.tabs).into_iter();
        let mut kept_tabs = Vec::new();
        let mut windows = Vec::new();
        for window in &self.windows {
            let mut kept = Vec::new();
            // Выброшенные вкладки левее активной сдвигают её номер.
            let mut active = window.active;
            // Пара разделённого вида — левая вкладка и следующая: следующую выбросили —
            // пары нет (иначе левая встала бы в пару с чужой вкладкой).
            let mut paired = false;
            // Новый номер каждой вкладки окна (выброшенная — `None`).
            let mut moved = Vec::with_capacity(window.tabs);
            for (i, tab) in tabs.by_ref().take(window.tabs).enumerate() {
                let extra = (tab.url == SETTINGS && std::mem::replace(&mut settings, true))
                    || (tab.url == HISTORY && std::mem::replace(&mut history, true))
                    || (tab.url == TASKS && std::mem::replace(&mut tasks, true))
                    || (tab.url == DOWNLOADS && std::mem::replace(&mut downloads, true));
                if is_restorable(&tab.url) && !extra && kept_tabs.len() + kept.len() < MAX_TABS {
                    moved.push(Some(kept.len()));
                    paired = tab.split.is_some();
                    kept.push(tab);
                    continue;
                }
                moved.push(None);
                if std::mem::take(&mut paired)
                    && let Some(left) = kept.last_mut()
                {
                    left.split = None;
                }
                if i < window.active {
                    active = active.saturating_sub(1);
                }
            }
            if paired && let Some(left) = kept.last_mut() {
                left.split = None;
            }
            if kept.is_empty() {
                continue;
            }
            let mut spaces = window.spaces.clone();
            for space in &mut spaces {
                space.active = space.active.and_then(|i| moved.get(i).copied().flatten());
            }
            windows.push(SavedWindow {
                tabs: kept.len(),
                active: active.min(kept.len() - 1),
                spaces,
                ..window.clone()
            });
            kept_tabs.extend(kept);
        }
        if kept_tabs.is_empty() {
            return None;
        }
        self.active = windows.first().map_or(0, |w| w.active);
        self.tabs = kept_tabs;
        self.windows = windows;
        Some(self)
    }

    /// Окна по порядку: какое и его вкладки.
    pub fn windows(&self) -> impl Iterator<Item = (&SavedWindow, &[SavedTab])> {
        let mut start = 0;
        self.windows.iter().map(move |w| {
            let end = (start + w.tabs).min(self.tabs.len());
            let tabs = &self.tabs[start.min(end)..end];
            start = end;
            (w, tabs)
        })
    }

    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        write_json(&paths.root.join(FILE), self)
    }

    /// Запуск без вкладок прошлого раза («Восстанавливать вкладки» выключено): первое
    /// окно на своём месте, его закреплённые вкладки и открытая новая вкладка — как в
    /// Chrome и Firefox.
    pub fn pinned_only(self, home: String) -> Self {
        let Some((first, tabs)) = self.windows().next() else {
            return Self::default();
        };
        let mut tabs: Vec<SavedTab> = tabs
            .iter()
            .filter(|t| t.pinned)
            .cloned()
            .map(|mut t| {
                t.group = None;
                t.split = None;
                t
            })
            .collect();
        tabs.push(SavedTab {
            url: home,
            title: String::new(),
            ai: false,
            no_sleep: false,
            volume: full_volume(),
            pinned: false,
            group: None,
            split: None,
            space: None,
        });
        let active = tabs.len() - 1;
        // Пространства окна остаются (закреплённые — каждая в своём, новая вкладка — в
        // первом), но без прежних последних вкладок.
        let mut spaces = first.spaces.clone();
        for space in &mut spaces {
            space.active = None;
        }
        let window = SavedWindow {
            tabs: tabs.len(),
            active,
            spaces,
            ..first.clone()
        };
        Self {
            tabs,
            active,
            windows: vec![window],
            groups: Vec::new(),
        }
    }
}

fn is_restorable(url: &str) -> bool {
    url == crate::tabs::omnibox::NEWTAB
        || url == SETTINGS
        || url == HISTORY
        || url == TASKS
        || url == DOWNLOADS
        || url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("file://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_only_keeps_first_window_and_its_pinned_tabs() {
        let mut pinned = tab("https://mail.example/");
        pinned.pinned = true;
        pinned.group = Some(1);
        let session = Session {
            tabs: vec![
                tab("https://a.example/"),
                pinned,
                tab("https://b.example/"),
                tab("https://c.example/"),
            ],
            active: 2,
            windows: vec![
                SavedWindow {
                    tabs: 3,
                    active: 2,
                    place: None,
                    maximized: true,
                    spaces: Vec::new(),
                },
                SavedWindow {
                    tabs: 1,
                    active: 0,
                    place: None,
                    maximized: false,
                    spaces: Vec::new(),
                },
            ],
            groups: vec![SavedGroup {
                id: 1,
                ..SavedGroup::default()
            }],
        };
        let only = session.pinned_only("https://home.example".into());
        assert_eq!(only.tabs.len(), 2);
        assert_eq!(only.tabs[0].url, "https://mail.example/");
        assert_eq!(only.tabs[0].group, None);
        // Открыта — новая вкладка после закреплённых.
        assert_eq!(only.tabs[1].url, "https://home.example");
        assert_eq!((only.active, only.windows[0].active), (1, 1));
        assert_eq!(only.windows.len(), 1);
        assert_eq!(only.windows[0].tabs, 2);
        assert!(only.windows[0].maximized);
        assert!(only.groups.is_empty());
        // Сессии нет — нет и окна: запуск как самый первый.
        assert!(
            Session::default()
                .pinned_only(crate::tabs::omnibox::NEWTAB.into())
                .tabs
                .is_empty()
        );
    }

    fn tab(url: &str) -> SavedTab {
        SavedTab {
            url: url.into(),
            title: String::new(),
            ai: false,
            no_sleep: false,
            volume: crate::tabs::volume::FULL,
            pinned: false,
            group: None,
            split: None,
            space: None,
        }
    }

    #[test]
    fn split_pairs_round_trip_without_lost_halves() {
        let pair = |url: &str| SavedTab {
            split: Some(0.4),
            ..tab(url)
        };
        let saved = Session {
            tabs: vec![
                pair("https://a.example/"),
                tab("https://b.example/"),
                // Правую не восстановить — левая остаётся одна.
                pair("https://c.example/"),
                tab("about:blank"),
                tab("https://d.example/"),
                // Последняя вкладка окна в паре быть не может.
                pair("https://e.example/"),
            ],
            active: 0,
            windows: vec![window(6, 0)],
            groups: Vec::new(),
        };
        let json = serde_json::to_string(&saved).unwrap_or_default();
        // Вкладки не в паре поля не пишут: файл прежних версий тот же.
        assert_eq!(json.matches("\"split\"").count(), 3);
        let back = serde_json::from_str::<Session>(&json)
            .ok()
            .and_then(Session::normalized);
        let Some(back) = back else {
            panic!("сессия с разделённым видом не прочиталась");
        };
        let splits: Vec<Option<f64>> = back.tabs.iter().map(|t| t.split).collect();
        assert_eq!(splits, [Some(0.4), None, None, None, None]);
    }

    #[test]
    fn no_sleep_is_optional_and_kept() {
        // Сессия старых версий без поля по-прежнему читается.
        let old: Result<SavedTab, _> =
            serde_json::from_str(r#"{"url":"https://a.example/","title":"a"}"#);
        assert!(old.is_ok_and(|t| !t.no_sleep));
        let saved = SavedTab {
            no_sleep: true,
            ..tab("https://a.example/")
        };
        let back = serde_json::to_string(&saved)
            .ok()
            .and_then(|json| serde_json::from_str::<SavedTab>(&json).ok());
        assert!(back.is_some_and(|t| t.no_sleep));
    }

    #[test]
    fn volume_is_optional_and_kept() {
        let full = crate::tabs::volume::FULL;
        let old: Result<SavedTab, _> =
            serde_json::from_str(r#"{"url":"https://a.example/","title":"a"}"#);
        assert!(old.is_ok_and(|t| t.volume == full));
        // Полная громкость в файл не пишется, своя — пишется и читается обратно.
        let json = serde_json::to_string(&tab("https://a.example/")).unwrap_or_default();
        assert!(!json.contains("volume"));
        let saved = SavedTab {
            volume: 30,
            ..tab("https://a.example/")
        };
        let back = serde_json::to_string(&saved)
            .ok()
            .and_then(|json| serde_json::from_str::<SavedTab>(&json).ok());
        assert!(back.is_some_and(|t| t.volume == 30));
    }

    #[test]
    fn pinned_is_optional_and_kept() {
        let old: Result<SavedTab, _> =
            serde_json::from_str(r#"{"url":"https://a.example/","title":"a"}"#);
        assert!(old.is_ok_and(|t| !t.pinned));
        // Обычная вкладка поля не пишет: файл тот же, что у прежних версий.
        let json = serde_json::to_string(&tab("https://a.example/")).unwrap_or_default();
        assert!(!json.contains("pinned"));
        let saved = SavedTab {
            pinned: true,
            ..tab("https://a.example/")
        };
        let json = serde_json::to_string(&saved).unwrap_or_default();
        assert!(serde_json::from_str::<SavedTab>(&json).is_ok_and(|t| t.pinned));
        // Версия без закреплённых вкладок читает такой файл и открывает её обычной.
        #[derive(Deserialize)]
        struct Old {
            url: String,
        }
        assert!(serde_json::from_str::<Old>(&json).is_ok_and(|t| t.url == "https://a.example/"));
    }

    #[test]
    fn groups_round_trip_and_old_versions_open_plain_tabs() {
        let saved = Session {
            tabs: vec![
                SavedTab {
                    group: Some(7),
                    ..tab("https://a.example/")
                },
                tab("https://b.example/"),
            ],
            active: 1,
            windows: vec![window(2, 1)],
            groups: vec![SavedGroup {
                id: 7,
                name: "Смотрелки".into(),
                color: "pink".into(),
                collapsed: true,
            }],
        };
        let json = serde_json::to_string(&saved).unwrap_or_default();
        // Вкладка без группы поля не пишет.
        assert_eq!(json.matches("\"group\"").count(), 1);
        let back = serde_json::from_str::<Session>(&json)
            .ok()
            .and_then(Session::normalized);
        let Some(back) = back else {
            panic!("сессия с группами не прочиталась");
        };
        assert_eq!(back.tabs[0].group, Some(7));
        assert_eq!(back.tabs[1].group, None);
        assert_eq!(back.groups, saved.groups);
        // Версия без групп: те же вкладки, лишние поля не мешают.
        #[derive(Deserialize)]
        struct OldTab {
            url: String,
        }
        #[derive(Deserialize)]
        struct Old {
            tabs: Vec<OldTab>,
            active: usize,
        }
        let old = serde_json::from_str::<Old>(&json).ok();
        assert!(old.is_some_and(|o| o.tabs.len() == 2
            && o.active == 1
            && o.tabs[0].url == "https://a.example/"));
        // Файл версии без групп читается без групп.
        let plain = r#"{"tabs":[{"url":"https://a.example/","title":"a"}],"active":0}"#;
        let plain = serde_json::from_str::<Session>(plain).ok();
        assert!(plain.is_some_and(|s| s.groups.is_empty() && s.tabs[0].group.is_none()));
    }

    #[test]
    fn spaces_round_trip_and_old_versions_open_all_tabs() {
        let spaces = vec![
            SavedSpace {
                id: 1,
                name: "Основное".into(),
                icon: String::new(),
                color: "blue".into(),
                active: Some(1),
            },
            SavedSpace {
                id: 4,
                name: "Работа".into(),
                icon: "💼".into(),
                color: "green".into(),
                active: Some(3),
            },
        ];
        let saved = Session {
            tabs: vec![
                tab("data:text/html,x"),
                tab("https://a.example/"),
                SavedTab {
                    space: Some(4),
                    ..tab("https://b.example/")
                },
                SavedTab {
                    space: Some(4),
                    ..tab("https://c.example/")
                },
            ],
            active: 3,
            windows: vec![SavedWindow {
                spaces: spaces.clone(),
                ..window(4, 3)
            }],
            groups: Vec::new(),
        };
        let json = serde_json::to_string(&saved).unwrap_or_default();
        // Вкладка первого пространства поля не пишет.
        assert_eq!(json.matches("\"space\"").count(), 2);
        let back = serde_json::from_str::<Session>(&json)
            .ok()
            .and_then(Session::normalized);
        let Some(back) = back else {
            panic!("сессия с пространствами не прочиталась");
        };
        // Выброшенная вкладка `data:` сдвинула номера последних вкладок пространств.
        let Some((window, tabs)) = back.windows().next() else {
            panic!("окно сессии пропало");
        };
        assert_eq!(
            urls(tabs),
            [
                "https://a.example/",
                "https://b.example/",
                "https://c.example/"
            ]
        );
        assert_eq!(window.spaces[0].active, Some(0));
        assert_eq!(window.spaces[1].active, Some(2));
        assert_eq!(window.spaces[1].icon, "💼");
        assert_eq!(tabs[1].space, Some(4));
        // Версия без пространств: все вкладки окна, лишние поля не мешают.
        #[derive(Deserialize)]
        struct OldWindow {
            tabs: usize,
            active: usize,
        }
        #[derive(Deserialize)]
        struct Old {
            tabs: Vec<SavedTab>,
            windows: Vec<OldWindow>,
        }
        let old = serde_json::from_str::<Old>(&json).ok();
        assert!(old.is_some_and(|o| o.tabs.len() == 4
            && o.windows.len() == 1
            && o.windows[0].tabs == 4
            && o.windows[0].active == 3));
        // Файл версии без пространств читается с одним пространством.
        let plain = r#"{"tabs":[{"url":"https://a.example/","title":"a"}],"active":0,"windows":[{"tabs":1}]}"#;
        let plain = serde_json::from_str::<Session>(plain).ok();
        assert!(plain.is_some_and(|s| s.windows[0].spaces.is_empty() && s.tabs[0].space.is_none()));
    }

    #[test]
    fn settings_tab_restores_once() {
        let root = std::env::temp_dir().join(format!("axiom-session-set-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let paths = Paths { root: root.clone() };
        let saved = Session {
            groups: Vec::new(),
            tabs: vec![
                tab(SETTINGS),
                tab("https://a.example/"),
                tab(SETTINGS),
                tab(HISTORY),
                tab("https://b.example/"),
                tab(HISTORY),
                tab(TASKS),
                tab(TASKS),
                tab(DOWNLOADS),
                tab(DOWNLOADS),
            ],
            active: 4,
            windows: Vec::new(),
        };
        assert!(saved.save(&paths).is_ok());
        let loaded = Session::load(&paths);
        let _ = std::fs::remove_dir_all(&root);
        let loaded = loaded.unwrap_or_default();
        let urls: Vec<&str> = loaded.tabs.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                SETTINGS,
                "https://a.example/",
                HISTORY,
                "https://b.example/",
                TASKS,
                DOWNLOADS
            ]
        );
        assert_eq!(loaded.active, 3);
    }

    #[test]
    fn active_survives_dropped_tabs() {
        let root = std::env::temp_dir().join(format!("axiom-session-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let paths = Paths { root: root.clone() };
        let saved = Session {
            groups: Vec::new(),
            tabs: vec![
                tab("data:text/html,x"),
                tab("https://a.example/"),
                tab("about:blank"),
                tab("https://b.example/"),
            ],
            active: 3,
            windows: Vec::new(),
        };
        assert!(saved.save(&paths).is_ok());
        let loaded = Session::load(&paths);
        let _ = std::fs::remove_dir_all(&root);
        let loaded = loaded.unwrap_or_default();
        assert_eq!(loaded.tabs.len(), 2);
        assert_eq!(loaded.tabs[loaded.active].url, "https://b.example/");
    }

    #[test]
    fn restores_only_pages_and_own_tabs() {
        for url in [
            "https://a.example/",
            "http://127.0.0.1:8080/",
            "file:///C:/page.html",
            crate::tabs::omnibox::NEWTAB,
            SETTINGS,
            HISTORY,
            TASKS,
            DOWNLOADS,
        ] {
            assert!(is_restorable(url), "{url}");
        }
        // Подменённый session.json не откроет при запуске скрипт или готовую страницу.
        for url in [
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "about:blank",
            "view-source:https://a.example/",
            "blob:https://a.example/1",
            "ms-settings:",
            "HTTPS://a.example/",
        ] {
            assert!(!is_restorable(url), "{url}");
        }
    }

    #[test]
    fn closed_all_tabs_starts_fresh() {
        // Последняя вкладка закрывает окно, и сессия сохраняется пустой:
        // следующий запуск начинается с новой вкладки, а не со старых.
        let root = std::env::temp_dir().join(format!("axiom-session-empty-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let paths = Paths { root: root.clone() };
        let saved = Session {
            groups: Vec::new(),
            tabs: Vec::new(),
            active: 0,
            windows: Vec::new(),
        };
        assert!(saved.save(&paths).is_ok());
        let loaded = Session::load(&paths);
        let _ = std::fs::remove_dir_all(&root);
        assert!(loaded.is_none());
    }

    fn window(tabs: usize, active: usize) -> SavedWindow {
        SavedWindow {
            tabs,
            active,
            ..SavedWindow::default()
        }
    }

    fn urls(tabs: &[SavedTab]) -> Vec<&str> {
        tabs.iter().map(|t| t.url.as_str()).collect()
    }

    #[test]
    fn single_window_file_opens_one_window() {
        // Файл версии с одним окном: без `windows`.
        let old = r#"{"tabs":[{"url":"https://a.example/","title":"a"},{"url":"https://b.example/","title":"b"}],"active":1}"#;
        let session = serde_json::from_str::<Session>(old)
            .ok()
            .and_then(Session::normalized);
        let Some(session) = session else {
            panic!("старая сессия не прочиталась");
        };
        let windows: Vec<_> = session.windows().collect();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].0.active, 1);
        assert_eq!(windows[0].0.place, None);
        assert_eq!(
            urls(windows[0].1),
            ["https://a.example/", "https://b.example/"]
        );
    }

    #[test]
    fn windows_round_trip_and_old_versions_see_all_tabs() {
        let place = Place {
            x: -1200,
            y: 40,
            w: 900,
            h: 700,
        };
        let saved = Session {
            groups: Vec::new(),
            tabs: vec![
                tab("https://a.example/"),
                tab("https://b.example/"),
                tab("https://c.example/"),
            ],
            active: 1,
            windows: vec![
                SavedWindow {
                    tabs: 2,
                    active: 1,
                    place: Some(place),
                    maximized: false,
                    spaces: Vec::new(),
                },
                SavedWindow {
                    tabs: 1,
                    active: 0,
                    place: None,
                    maximized: true,
                    spaces: Vec::new(),
                },
            ],
        };
        let json = serde_json::to_string(&saved).unwrap_or_default();
        // Версия с одним окном читает `tabs` и `active` и откроет все три вкладки.
        #[derive(Deserialize)]
        struct Old {
            tabs: Vec<SavedTab>,
            active: usize,
        }
        let old = serde_json::from_str::<Old>(&json).ok();
        assert!(old.is_some_and(|o| o.tabs.len() == 3 && o.active == 1));
        let back = serde_json::from_str::<Session>(&json)
            .ok()
            .and_then(Session::normalized);
        let Some(back) = back else {
            panic!("сессия с окнами не прочиталась");
        };
        let windows: Vec<_> = back.windows().collect();
        assert_eq!(windows.len(), 2);
        assert_eq!(
            urls(windows[0].1),
            ["https://a.example/", "https://b.example/"]
        );
        assert_eq!(windows[0].0.place, Some(place));
        assert_eq!(windows[0].0.active, 1);
        assert_eq!(urls(windows[1].1), ["https://c.example/"]);
        assert!(windows[1].0.maximized);
    }

    #[test]
    fn window_without_restorable_tabs_is_dropped() {
        let session = Session {
            groups: Vec::new(),
            tabs: vec![
                tab("data:text/html,x"),
                tab("https://a.example/"),
                tab(SETTINGS),
                tab("about:blank"),
                tab(SETTINGS),
                tab("https://b.example/"),
            ],
            active: 0,
            windows: vec![window(3, 2), window(2, 0), window(1, 0)],
        }
        .normalized();
        let Some(session) = session else {
            panic!("сессия пропала целиком");
        };
        let windows: Vec<_> = session.windows().collect();
        // Второе окно: пустая страница и вторые настройки — открывать нечего.
        assert_eq!(windows.len(), 2);
        assert_eq!(urls(windows[0].1), ["https://a.example/", SETTINGS]);
        assert_eq!(windows[0].0.active, 1);
        assert_eq!(urls(windows[1].1), ["https://b.example/"]);
        assert_eq!(session.tabs.len(), 3);
    }

    #[test]
    fn windows_not_matching_tabs_fall_back_to_one() {
        let session = Session {
            groups: Vec::new(),
            tabs: vec![tab("https://a.example/"), tab("https://b.example/")],
            active: 1,
            windows: vec![window(5, 0)],
        }
        .normalized();
        let windows: Vec<_> = session.iter().flat_map(|s| s.windows()).collect();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].1.len(), 2);
        assert_eq!(windows[0].0.active, 1);
    }
}
