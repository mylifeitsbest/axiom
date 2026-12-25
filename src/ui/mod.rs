//! Служебный webview интерфейса: раздача файлов `ui/` по протоколу `axiom://`
//! и проверка, что IPC пришёл именно отсюда.

pub mod hotkeys;
pub mod wallpaper;

use std::borrow::Cow;

use wry::http::{Request, Response, StatusCode, header::CONTENT_TYPE};

/// На Windows wry отдаёт свой протокол как `https://axiom.localhost/`.
#[cfg(windows)]
pub const ORIGIN: &str = "https://axiom.localhost/";
#[cfg(not(windows))]
pub const ORIGIN: &str = "axiom://localhost/";

/// Профиль WebView2 интерфейса (папка `webview/EBWebView/WV2Profile_ui`). Окружение у интерфейса
/// общее со вкладками — свой набор служебных процессов движка стоил бы ~60 МБ, — а
/// профиль свой: расширения ставятся только в профиль вкладок, и в интерфейс с
/// командами браузера им хода нет.
#[cfg(windows)]
pub const PROFILE: &str = "ui";

pub fn url() -> String {
    // Только для разработки: открыть нужный экран сразу (`AXIOM_UI_HASH=settings:look`).
    #[cfg(debug_assertions)]
    if let Ok(hash) = std::env::var("AXIOM_UI_HASH")
        && hash.bytes().all(|b| b.is_ascii_alphanumeric() || b == b':')
    {
        return format!("{ORIGIN}index.html#{hash}");
    }
    format!("{ORIGIN}index.html")
}

/// Интерфейс окна: у окна инкогнито — с пометкой, чтобы он с первого кадра выглядел
/// как окно инкогнито (см. `ui/app.js`).
pub fn url_for(private: bool) -> String {
    let url = url();
    if !private {
        return url;
    }
    match url.split_once('#') {
        Some((page, hash)) => format!("{page}?incognito#{hash}"),
        None => format!("{url}?incognito"),
    }
}

/// Источник сообщения — страница интерфейса, а не сайт.
pub fn is_ui_origin(url: &str) -> bool {
    url.starts_with(ORIGIN)
}

/// Картинки извне — только фавиконки сайтов (`<origin>/favicon.ico`): интерфейс
/// других картинок из сети не грузит, а свой CSS человека (тоже часть интерфейса)
/// не сможет ничего унести на чужой сервер под видом картинки по другому адресу.
/// Свой CSS ещё и чистится перед применением (`applyUserCss` в `ui/app.js`).
/// `blob:` — превью файлов, выбранных в «Сообщить о проблеме»: адреса `blob:`
/// создаёт только сама страница интерфейса.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
                   img-src 'self' data: blob: https://*:*/favicon.ico http://*:*/favicon.ico; \
                   media-src blob:; \
                   font-src 'self'; connect-src 'none'; \
                   base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

struct Asset {
    path: &'static str,
    mime: &'static str,
    #[cfg_attr(debug_assertions, allow(dead_code))]
    bytes: &'static [u8],
}

const ASSETS: &[Asset] = &[
    Asset {
        path: "/window-icons.png",
        mime: "image/png",
        bytes: include_bytes!("../../ui/window-icons.png"),
    },
    Asset {
        path: "/index.html",
        mime: "text/html; charset=utf-8",
        bytes: include_bytes!("../../ui/index.html"),
    },
    Asset {
        path: "/styles.css",
        mime: "text/css; charset=utf-8",
        bytes: include_bytes!("../../ui/styles.css"),
    },
    Asset {
        path: "/app.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/app.js"),
    },
    Asset {
        path: "/icons.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/icons.js"),
    },
    Asset {
        path: "/motion.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/motion.js"),
    },
    Asset {
        path: "/settings.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/settings.js"),
    },
    Asset {
        path: "/agent.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/agent.js"),
    },
    Asset {
        path: "/helper.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/helper.js"),
    },
    Asset {
        path: "/downloads.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/downloads.js"),
    },
    Asset {
        path: "/update.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/update.js"),
    },
    Asset {
        path: "/answers.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/answers.js"),
    },
    Asset {
        path: "/betainvite.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/betainvite.js"),
    },
    Asset {
        path: "/translate.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/translate.js"),
    },
    Asset {
        path: "/zoom.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/zoom.js"),
    },
    Asset {
        path: "/snapshot.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/snapshot.js"),
    },
    Asset {
        path: "/newtab.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/newtab.js"),
    },
    Asset {
        path: "/tabmenu.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/tabmenu.js"),
    },
    Asset {
        path: "/bookmarks.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/bookmarks.js"),
    },
    Asset {
        path: "/applink.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/applink.js"),
    },
    Asset {
        path: "/passwords.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/passwords.js"),
    },
    Asset {
        path: "/passwords.css",
        mime: "text/css; charset=utf-8",
        bytes: include_bytes!("../../ui/passwords.css"),
    },
    Asset {
        path: "/permissions.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/permissions.js"),
    },
    Asset {
        path: "/adblock.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/adblock.js"),
    },
    Asset {
        path: "/warp.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/warp.js"),
    },
    Asset {
        path: "/barfit.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/barfit.js"),
    },
    Asset {
        path: "/island.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/island.js"),
    },
    Asset {
        path: "/history.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/history.js"),
    },
    Asset {
        path: "/history.css",
        mime: "text/css; charset=utf-8",
        bytes: include_bytes!("../../ui/history.css"),
    },
    Asset {
        path: "/tasks.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/tasks.js"),
    },
    Asset {
        path: "/tasks.css",
        mime: "text/css; charset=utf-8",
        bytes: include_bytes!("../../ui/tasks.css"),
    },
    Asset {
        path: "/dlpage.js",
        mime: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../ui/dlpage.js"),
    },
    Asset {
        path: "/dlpage.css",
        mime: "text/css; charset=utf-8",
        bytes: include_bytes!("../../ui/dlpage.css"),
    },
];

pub fn serve(request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let path = match request.uri().path() {
        "/" | "" => "/index.html",
        p => p,
    };
    // Снимок страницы под окном. Этот протокол есть только у webview интерфейса,
    // поэтому сайты во вкладках снимок не запросят.
    if let Some((mime, bytes)) = crate::tabs::snapshot::serve(path) {
        return respond(StatusCode::OK, mime, Cow::Owned(bytes));
    }
    // Своя картинка фона окна из профиля — тоже только интерфейсу.
    if let Some((mime, bytes)) = wallpaper::serve(path) {
        return respond(StatusCode::OK, mime, Cow::Owned(bytes));
    }
    if path == "/liquid.css" && crate::update::Version::current().is_beta() {
        let glass = Asset {
            path: "/liquid.css",
            mime: "text/css; charset=utf-8",
            bytes: include_bytes!("../../ui/liquid.css"),
        };
        return respond(StatusCode::OK, glass.mime, load(&glass));
    }
    let Some(asset) = ASSETS.iter().find(|a| a.path == path) else {
        return respond(
            StatusCode::NOT_FOUND,
            "text/plain",
            Cow::Borrowed(b"not found"),
        );
    };
    respond(StatusCode::OK, asset.mime, load(asset))
}

/// В debug-сборке файлы читаются с диска: правки интерфейса видны без пересборки.
#[cfg(debug_assertions)]
fn load(asset: &Asset) -> Cow<'static, [u8]> {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/ui");
    std::fs::read(format!("{file}{}", asset.path))
        .map(Cow::Owned)
        .unwrap_or(Cow::Borrowed(asset.bytes))
}

#[cfg(not(debug_assertions))]
fn load(asset: &Asset) -> Cow<'static, [u8]> {
    Cow::Borrowed(asset.bytes)
}

fn respond(
    status: StatusCode,
    mime: &str,
    body: Cow<'static, [u8]>,
) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, mime)
        .header("Content-Security-Policy", CSP)
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store")
        .body(body)
        .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_check() {
        assert!(is_ui_origin(&url()));
        assert!(is_ui_origin(&url_for(true)));
        assert!(url_for(true).contains("index.html?incognito"));
        assert!(!url_for(false).contains("incognito"));
        assert!(!is_ui_origin("https://evil.example/axiom.localhost/"));
        assert!(!is_ui_origin("https://axiom.localhost.evil.example/"));
    }

    #[test]
    fn images_only_favicons() {
        let img = CSP
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("img-src"))
            .unwrap_or_default();
        // Ни `https:` целиком, ни `*`: из сети — только /favicon.ico. `blob:` — не сеть,
        // а файлы, которые сама страница выбрала для «Сообщить о проблеме».
        for source in img.split_whitespace().skip(1) {
            assert!(
                matches!(source, "'self'" | "data:" | "blob:") || source.ends_with("/favicon.ico"),
                "{source}"
            );
        }
        let media = CSP
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("media-src"));
        assert_eq!(media, Some("media-src blob:"));
    }

    #[test]
    fn serves_known_files_only() {
        let req = |p: &str| {
            Request::builder()
                .uri(format!("{ORIGIN}{p}"))
                .body(Vec::new())
        };
        let ok = req("app.js").map(|r| serve(&r).status());
        assert_eq!(ok.ok(), Some(StatusCode::OK));
        let glass = req("liquid.css").map(|r| serve(&r).status());
        let expected = if option_env!("AXIOM_BETA_BUILD").is_some() {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        };
        assert_eq!(glass.ok(), Some(expected));
        let missing = req("../Cargo.toml").map(|r| serve(&r).status());
        assert_eq!(missing.ok(), Some(StatusCode::NOT_FOUND));
    }

    /// Каждый скрипт и стиль из index.html есть в ASSETS: забытый файл в выпуске
    /// (где читается не с диска, а из ASSETS) молча не загрузился бы.
    #[test]
    fn index_files_are_served() {
        let index = String::from_utf8_lossy(include_bytes!("../../ui/index.html"));
        let mut files = 0;
        for attr in ["src=\"", "href=\""] {
            for part in index.split(attr).skip(1) {
                let name = part.split('"').next().unwrap_or_default();
                if !(name.ends_with(".js") || name.ends_with(".css")) {
                    continue;
                }
                files += 1;
                let path = format!("/{name}");
                assert!(ASSETS.iter().any(|a| a.path == path), "{name} нет в ASSETS");
            }
        }
        assert!(files > 10, "в index.html не нашлись скрипты и стили");
    }
}
