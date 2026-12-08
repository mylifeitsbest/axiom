//! Закреплённые сайты на плитках новой вкладки. Они стоят первыми и на своих
//! местах, что бы ни было в истории; остальные места занимают самые посещаемые
//! сайты, а последнее, пока закреплены не все, — плитка «+» («Добавить сайт»).

use serde::{Deserialize, Serialize};
use url::Url;

use super::{Paths, read_json, write_json};
use crate::ipc::Site;
use crate::tabs::omnibox::{self, Target};

const FILE: &str = "pinned_sites.json";
/// Плиток на новой вкладке. Закрепить можно все.
pub const TILES: usize = 8;
/// Длиннее название под плиткой всё равно обрезается многоточием.
const MAX_TITLE: usize = 80;
const MAX_URL: usize = 2048;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub url: String,
    /// Своё название; пустое — под плиткой имя сайта.
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Default)]
pub struct Pinned {
    items: Vec<Pin>,
}

impl Pinned {
    pub fn load(paths: &Paths) -> Self {
        let raw: Vec<Pin> = read_json(&paths.root.join(FILE)).unwrap_or_default();
        Self::from_items(raw)
    }

    /// Файл могли поправить руками: только веб-адреса, без повторов и не больше плиток.
    fn from_items(raw: Vec<Pin>) -> Self {
        let mut items: Vec<Pin> = Vec::new();
        for p in raw {
            let Some(url) = normalize(&p.url) else {
                continue;
            };
            if items.len() < TILES && !items.iter().any(|q| q.url == url) {
                items.push(Pin {
                    url,
                    title: clean_title(&p.title),
                });
            }
        }
        Self { items }
    }

    /// Список маленький и меняется по клику: пишем сразу.
    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        write_json(&paths.root.join(FILE), &self.items)
    }

    pub fn contains(&self, url: &str) -> bool {
        self.items.iter().any(|p| p.url == url)
    }

    #[cfg(test)]
    fn urls(&self) -> Vec<&str> {
        self.items.iter().map(|p| p.url.as_str()).collect()
    }

    /// Закрепляет `url` (уже прошедший [`normalize`]) с названием `title` на месте `at`,
    /// по умолчанию — последним из закреплённых. Уже закреплённый адрес переезжает
    /// и получает новое название. `replace` — закреплённый адрес, на место которого
    /// встаёт этот («Изменить…»). Возвращает, изменилось ли что-то; когда закреплены
    /// все плитки, новый не добавляется.
    pub fn pin(
        &mut self,
        url: String,
        title: &str,
        at: Option<usize>,
        replace: Option<&str>,
    ) -> bool {
        let before = self.items.clone();
        let mut pos = at;
        for old in [replace, Some(url.as_str())].into_iter().flatten() {
            if let Some(i) = self.items.iter().position(|p| p.url == old) {
                self.items.remove(i);
                pos = pos.or(Some(i));
            }
        }
        if self.items.len() >= TILES {
            self.items = before;
            return false;
        }
        let i = pos.unwrap_or(self.items.len()).min(self.items.len());
        self.items.insert(
            i,
            Pin {
                url,
                title: clean_title(title),
            },
        );
        self.items != before
    }

    /// «Открепить» и крестик на закреплённой плитке. `false` — такого и не было.
    pub fn unpin(&mut self, url: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|p| p.url != url);
        self.items.len() != before
    }

    /// Плитки новой вкладки: сначала закреплённые по порядку, затем самые посещаемые
    /// (`frequent`, по убыванию) с других сайтов. Пока закреплены не все, одно место
    /// остаётся плитке «+».
    pub fn tiles(&self, frequent: Vec<Site>) -> Vec<Site> {
        let room = if self.items.len() < TILES {
            TILES - 1
        } else {
            TILES
        };
        let hosts: Vec<String> = self
            .items
            .iter()
            .filter_map(|p| site_host(&p.url))
            .collect();
        let mut out: Vec<Site> = self
            .items
            .iter()
            .map(|p| Site {
                title: if p.title.is_empty() {
                    default_title(&p.url)
                } else {
                    p.title.clone()
                },
                url: p.url.clone(),
                pinned: true,
            })
            .collect();
        for s in frequent {
            if out.len() >= room {
                break;
            }
            // Сайт уже закреплён (может быть, другой его страницей) — второй плитки не нужно.
            if site_host(&s.url).is_some_and(|h| hosts.contains(&h)) {
                continue;
            }
            out.push(s);
        }
        out
    }
}

/// Адрес из окошка «Добавить сайт» или с плитки: `vk.com` → `https://vk.com`.
/// Только веб-адреса с сайтом и без логина в адресе (`https://bank.ru@evil.example`).
/// Главная страница сайта записывается без косой черты в конце — как у плиток из истории.
pub fn normalize(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() || s.len() > MAX_URL {
        return None;
    }
    let Target::Url(url) = omnibox::resolve(s)? else {
        return None;
    };
    let u = Url::parse(&url).ok()?;
    if !matches!(u.scheme(), "http" | "https")
        || u.host_str().is_none_or(str::is_empty)
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return None;
    }
    if u.path() == "/" && u.query().is_none() && u.fragment().is_none() {
        return Some(u.origin().ascii_serialization());
    }
    Some(u.into())
}

/// Название плитки без своего: имя сайта без `www.`.
fn default_title(url: &str) -> String {
    site_host(url).unwrap_or_else(|| url.to_string())
}

/// Сайт адреса для сравнения плиток: `www.youtube.com` и `youtube.com` — один сайт.
fn site_host(url: &str) -> Option<String> {
    let host = Url::parse(url).ok()?.host_str()?.to_lowercase();
    Some(
        host.strip_prefix("www.")
            .map(str::to_string)
            .unwrap_or(host),
    )
}

/// Пробелы и переносы схлопываются в один пробел, длинное обрезается.
fn clean_title(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TITLE)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(url: &str) -> Site {
        Site {
            title: default_title(url),
            url: url.to_string(),
            pinned: false,
        }
    }

    fn frequent(n: usize) -> Vec<Site> {
        (0..n)
            .map(|i| site(&format!("https://site{i}.example")))
            .collect()
    }

    fn pin(p: &mut Pinned, url: &str) -> bool {
        let Some(url) = normalize(url) else {
            panic!("не адрес: {url}");
        };
        p.pin(url, "", None, None)
    }

    #[test]
    fn normalizes_typed_addresses() {
        assert_eq!(normalize("vk.com").as_deref(), Some("https://vk.com"));
        assert_eq!(
            normalize("  https://GitHub.com/  ").as_deref(),
            Some("https://github.com")
        );
        assert_eq!(
            normalize("github.com/mylifeitsbest/axiom").as_deref(),
            Some("https://github.com/mylifeitsbest/axiom")
        );
        assert_eq!(
            normalize("localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(normalize("погода завтра"), None);
        assert_eq!(normalize("test"), None);
        assert_eq!(normalize(""), None);
        assert_eq!(normalize("javascript:alert(1)"), None);
        assert_eq!(normalize("file:///C:/Windows/win.ini"), None);
        assert_eq!(normalize("axiom://settings"), None);
        assert_eq!(normalize("https://bank.ru@evil.example/"), None);
        assert_eq!(
            normalize(&format!("https://a.example/{}", "x".repeat(3000))),
            None
        );
    }

    #[test]
    fn pinned_go_first_then_frequent_and_a_place_for_plus() {
        let mut p = Pinned::default();
        // Без закреплённых — 7 частых и место под «+».
        let tiles = p.tiles(frequent(10));
        assert_eq!(tiles.len(), TILES - 1);
        assert!(tiles.iter().all(|t| !t.pinned));

        assert!(pin(&mut p, "site5.example"));
        assert!(pin(&mut p, "https://news.example/today"));
        let tiles = p.tiles(frequent(10));
        let urls: Vec<&str> = tiles.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://site5.example",
                "https://news.example/today",
                "https://site0.example",
                "https://site1.example",
                "https://site2.example",
                "https://site3.example",
                "https://site4.example",
            ]
        );
        assert!(tiles[0].pinned && tiles[1].pinned && !tiles[2].pinned);
        // Закреплённый сайт не повторяется среди частых, даже с www.
        let mut many = frequent(3);
        many.insert(0, site("https://www.news.example"));
        let tiles = p.tiles(many);
        assert_eq!(tiles.iter().filter(|t| t.url.contains("news")).count(), 1);
        // История пуста — закреплённые всё равно на месте.
        assert_eq!(p.tiles(Vec::new()).len(), 2);
    }

    #[test]
    fn all_pinned_take_every_tile() {
        let mut p = Pinned::default();
        for i in 0..TILES {
            assert!(pin(&mut p, &format!("pin{i}.example")));
        }
        assert!(!pin(&mut p, "one-more.example"), "мест больше нет");
        let tiles = p.tiles(frequent(5));
        assert_eq!(tiles.len(), TILES);
        assert!(tiles.iter().all(|t| t.pinned));
        // Уже закреплённый переезжает, даже когда места заняты.
        assert!(p.pin("https://pin7.example".into(), "", Some(0), None));
        assert_eq!(p.urls()[0], "https://pin7.example");
        assert_eq!(p.urls().len(), TILES);
    }

    #[test]
    fn unpin_edit_and_undo_keep_places() {
        let mut p = Pinned::default();
        for u in ["a.example", "b.example", "c.example"] {
            assert!(pin(&mut p, u));
        }
        assert!(!pin(&mut p, "b.example"), "второй раз ничего не меняет");
        assert!(p.unpin("https://b.example"));
        assert!(!p.unpin("https://b.example"));
        assert_eq!(p.urls(), ["https://a.example", "https://c.example"]);
        // «Вернуть» ставит на прежнее место.
        assert!(p.pin("https://b.example".into(), "", Some(1), None));
        assert_eq!(
            p.urls(),
            [
                "https://a.example",
                "https://b.example",
                "https://c.example"
            ]
        );
        // «Изменить…»: новый адрес и название на месте старого.
        assert!(p.pin(
            "https://bb.example/page".into(),
            "  Моя\n  страница ",
            None,
            Some("https://b.example"),
        ));
        assert_eq!(
            p.urls(),
            [
                "https://a.example",
                "https://bb.example/page",
                "https://c.example"
            ]
        );
        let tiles = p.tiles(Vec::new());
        assert_eq!(tiles[1].title, "Моя страница");
        assert_eq!(tiles[0].title, "a.example");
        // Только название — тот же адрес, то же место.
        assert!(p.pin(
            "https://c.example".into(),
            "Ц",
            None,
            Some("https://c.example")
        ));
        assert_eq!(p.urls()[2], "https://c.example");
        assert_eq!(p.tiles(Vec::new())[2].title, "Ц");
    }

    #[test]
    fn survives_restart_and_hand_edits() {
        let dir = std::env::temp_dir().join(format!("axiom-pinned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let paths = Paths { root: dir.clone() };

        let mut p = Pinned::default();
        assert!(pin(&mut p, "github.com"));
        assert!(p.pin("https://ya.ru".into(), "Яндекс", Some(0), None));
        assert!(p.save(&paths).is_ok());
        let again = Pinned::load(&paths);
        assert_eq!(again.items, p.items);
        assert_eq!(again.urls(), ["https://ya.ru", "https://github.com"]);

        // Руками вписали мусор, повтор и лишнее — читаются только годные.
        let mut raw = vec![
            Pin {
                url: "javascript:alert(1)".into(),
                title: String::new(),
            },
            Pin {
                url: "https://ya.ru/".into(),
                title: "Яндекс".into(),
            },
            Pin {
                url: "https://ya.ru".into(),
                title: "повтор".into(),
            },
        ];
        raw.extend((0..20).map(|i| Pin {
            url: format!("https://x{i}.example"),
            title: "x".repeat(500),
        }));
        assert!(write_json(&dir.join(FILE), &raw).is_ok());
        let read = Pinned::load(&paths);
        assert_eq!(read.items.len(), TILES);
        assert_eq!(read.items[0].url, "https://ya.ru");
        assert_eq!(read.items[0].title, "Яндекс");
        assert!(
            read.items[1..]
                .iter()
                .all(|p| p.title.chars().count() == MAX_TITLE)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
