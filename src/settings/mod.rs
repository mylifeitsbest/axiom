//! Настройки браузера. Внешний вид хранится как JSON. Из него Rust читает
//! только настройки, нужные и вне интерфейса (значок окна, плитки и тему сайтов).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    ipc::SettingsIn,
    storage,
    tabs::{
        identity::{self, Agent, Referer},
        omnibox::{self, Engine, Search},
        sleep,
    },
};

pub const FILE: &str = "settings.json";
const MAX_SLEEP_MINUTES: u32 = 24 * 60;
/// Ползунок «Фоновых вкладок в памяти»: 1–30 и «без ограничения» (0).
const MAX_LIVE_TABS: u32 = 30;
/// Сколько доменов можно увести напрямую мимо прокси.
const MAX_BYPASS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThemeColors {
    pub window: String,
    pub page: String,
    /// Тема интерфейса Axiom (dark, light или auto).
    pub scheme: String,
}

impl Default for ThemeColors {
    fn default() -> Self {
        Self {
            window: "#141418".into(),
            page: "#19191e".into(),
            scheme: "dark".into(),
        }
    }
}

impl ThemeColors {
    pub fn theme(&self) -> wry::Theme {
        match self.scheme.as_str() {
            "light" => wry::Theme::Light,
            "auto" => wry::Theme::Auto,
            _ => wry::Theme::Dark,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Тема, раскладка, шрифты, свой CSS — всё, что настраивает интерфейс.
    pub appearance: Map<String, Value>,
    /// Поисковая система адресной строки.
    #[serde(deserialize_with = "omnibox::lenient_engine")]
    pub search_engine: Engine,
    /// Свой адрес поиска с `%s` на месте запроса (для `custom`). Хранится,
    /// даже когда выбрана другая система, чтобы к нему можно было вернуться.
    pub search_custom: String,
    /// Запрос из адресной строки уходит и в поисковую систему, и в AI Mode.
    pub double_search: bool,
    /// Подсказки поисковой системы в адресной строке: набранное уходит в неё
    /// ещё до Enter (см. `suggest`, PRIVACY.md).
    pub search_suggest: bool,
    /// Помощник отправляет вопросы модели через посредника (см. `agent`, PRIVACY.md).
    pub helper_ai: bool,
    /// Прокси включён — кнопка на панели (см. `net`).
    pub proxy_on: bool,
    /// Через что прокси: встроенный WARP или свой («Настройки → Прокси»).
    #[serde(deserialize_with = "identity::lenient")]
    pub proxy_mode: crate::net::Mode,
    /// Адрес своего прокси: `socks5://host:port` или `http://host:port`.
    pub proxy_custom: String,
    /// Домены, которые идут напрямую, мимо WARP/своего прокси. `yandex.ru`
    /// покрывает и поддомены (`www.yandex.ru`); DNS у них — системный.
    pub proxy_bypass: Vec<String>,
    /// IPv6 внутри туннеля WARP. Выключен: WARP у многих теряет IPv6, и сайты висят.
    pub warp_ipv6: bool,
    /// Прежний «прокси только для ИИ»: читается, чтобы перенести адрес в `proxy`,
    /// и больше не записывается.
    #[serde(skip_serializing)]
    ai_proxy: String,
    /// Был прокси для ИИ: сказать, что его заменила кнопка WARP, и записать настройки.
    #[serde(skip)]
    pub moved_ai_proxy: bool,
    /// Закрытая панель ИИ при следующем открытии начинает новый разговор,
    /// а не показывает прежний (см. `App::ai_step`).
    pub ai_new_chat: bool,
    /// Самые посещаемые сайты из истории на плитках новой вкладки, после закреплённых.
    /// Выключены — на новой вкладке только закреплённые сайты и «+» (см. `App::newtab_tiles`).
    pub newtab_frequent: bool,
    /// Шапка Google в панели ИИ (значки, «Войти», вкладки «Режим ИИ / Все / Картинки…»).
    /// По умолчанию спрятана: ответу — всё место панели (см. `ai_panel::header`).
    pub ai_google_header: bool,
    /// Новая пустая вкладка закрывает прежние пустые вкладки окна (см. `App::new_tab`):
    /// сколько ни жми Ctrl+T, пустая вкладка одна.
    pub newtab_single: bool,
    /// Главная для новых обычных вкладок и окон. Пусто — встроенная страница.
    pub home_page: String,
    /// Открывать вкладки прошлого запуска. Выключено — Axiom, запущенный человеком,
    /// начинает с новой вкладки (закреплённые остаются). Перезапуск самим Axiom
    /// (обновление, WARP, сбой движка) и запуск после вылета вкладки возвращают всегда.
    pub restore_tabs: bool,
    /// Окно при запуске — развёрнутым на весь экран, как бы его ни закрыли.
    /// Самый первый запуск (сессии ещё нет) открывает развёрнутое окно и без этого.
    pub start_maximized: bool,
    /// Своя папка для загрузок; пусто — системная «Загрузки» (см. `downloads::folder`).
    /// Папки нет (флешку вынули) — файлы снова идут в системную.
    pub download_dir: String,
    /// Через сколько минут неактивности усыплять вкладку (0 — никогда).
    pub sleep_minutes: u32,
    /// Сколько фоновых вкладок держать загруженными (0 — без ограничения).
    /// Лишние, самые давние, засыпают сразу.
    pub live_tabs: u32,
    /// Сайты, вкладки которых не засыпают, как с «не усыплять»: `youtube.com` —
    /// это и `www.youtube.com`, и `m.youtube.com` (см. `tabs::sleep::site`).
    #[serde(deserialize_with = "sleep::lenient_sites")]
    pub no_sleep_sites: Vec<String>,
    /// Цвета темы, чтобы новые webview не мигали белым.
    pub colors: ThemeColors,
    /// Пройдено ли приветствие первого запуска.
    pub onboarded: bool,
    /// Принудительно затемнять сайты без своей тёмной темы (WebView2, после перезапуска).
    pub force_dark: bool,
    /// Отдельная команда, чтобы старое окно не включило менеджер при смене темы.
    pub password_manager: bool,
    /// Узнавать у GitHub о новых версиях (раз в несколько часов).
    pub check_updates: bool,
    /// Следить и за бета-версиями (каждый коммит в main, до выпуска версии).
    /// `None` — ещё не решали: бета-версия при первом запуске включает их сама,
    /// и копия остаётся в этом канале, даже если потом поставят обычный выпуск.
    pub beta: Option<bool>,
    /// Linux: обходы WebKitGTK для NVIDIA (мигание, окно закрывается само).
    /// Применяются при запуске, см. `system::gpu`.
    pub gpu: crate::system::gpu::Gpu,
    /// Linux: интерфейс (панель, вкладки, островок) рисует процессор, а не видеокарта.
    /// Без своего GL-контекста и буферов композитора процесс интерфейса занимает
    /// заметно меньше памяти; анимации считает процессор. Применяется при запуске.
    pub ui_cpu: bool,
    /// Перевод страниц: язык, автоперевод, предлагать ли перевод.
    pub translate: crate::translate::Prefs,
    /// Убирать метки слежки (`utm_*`, `fbclid`, `gclid`…) из открываемых адресов.
    pub strip_tracking: bool,
    /// Отправлять разработчику отчёт, если Axiom вылетит (см. `reports`).
    pub crash_reports: bool,
    /// Раз в час отмечаться на сервере статистики (см. `stats`, PRIVACY.md).
    pub usage_stats: bool,
    /// Блокировать рекламу во вкладках (см. `adblock`).
    pub adblock: bool,
    /// Раз в несколько дней скачивать свежие списки фильтров рекламы (PRIVACY.md).
    pub adblock_updates: bool,
    /// Сайты, где реклама не блокируется: `example.com` — и его поддомены.
    #[serde(deserialize_with = "sleep::lenient_sites")]
    pub adblock_sites: Vec<String>,
    /// Каким браузером вкладки представляются сайтам.
    #[serde(deserialize_with = "identity::lenient")]
    pub user_agent: Agent,
    /// Своя строка User-Agent (для `custom`). Хранится и при другом выборе.
    pub user_agent_custom: String,
    /// Что вкладки шлют в заголовке Referer.
    #[serde(deserialize_with = "identity::lenient")]
    pub referer: Referer,
    /// Свой адрес для Referer (для `custom`).
    pub referer_custom: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Map::new(),
            search_engine: Engine::DuckDuckGo,
            search_custom: String::new(),
            double_search: true,
            search_suggest: true,
            helper_ai: true,
            proxy_on: false,
            proxy_mode: crate::net::Mode::Warp,
            proxy_custom: String::new(),
            proxy_bypass: Vec::new(),
            warp_ipv6: false,
            ai_proxy: String::new(),
            moved_ai_proxy: false,
            ai_new_chat: true,
            ai_google_header: false,
            newtab_frequent: true,
            newtab_single: true,
            home_page: String::new(),
            restore_tabs: true,
            start_maximized: false,
            download_dir: String::new(),
            sleep_minutes: 5,
            live_tabs: 3,
            no_sleep_sites: Vec::new(),
            colors: ThemeColors::default(),
            onboarded: false,
            force_dark: false,
            password_manager: true,
            check_updates: true,
            beta: None,
            gpu: crate::system::gpu::Gpu::Auto,
            ui_cpu: false,
            translate: crate::translate::Prefs::default(),
            strip_tracking: true,
            crash_reports: true,
            usage_stats: true,
            adblock: true,
            adblock_updates: true,
            adblock_sites: Vec::new(),
            user_agent: Agent::Default,
            user_agent_custom: String::new(),
            referer: Referer::Default,
            referer_custom: String::new(),
        }
    }
}

impl Settings {
    pub fn load(paths: &storage::Paths) -> Self {
        storage::read_json::<Settings>(&paths.root.join(FILE))
            .map(Settings::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &storage::Paths) -> anyhow::Result<()> {
        storage::write_json(&paths.root.join(FILE), self)
    }

    /// Выбор прокси для `net`.
    pub fn proxy_choice(&self) -> crate::net::Choice {
        crate::net::Choice {
            mode: self.proxy_mode,
            custom: self.proxy_custom.clone(),
            ipv6: self.warp_ipv6,
            bypass: self.proxy_bypass.clone(),
        }
    }

    /// Применяет присланные интерфейсом значения. Адрес прокси проверяется отдельно.
    pub fn apply(&mut self, incoming: SettingsIn) {
        // Прокси: интерфейс без этих полей их не шлёт — тогда не трогаем.
        // Адрес своего прокси приложение уже проверило.
        if let Some(mode) = incoming.proxy_mode {
            if mode != self.proxy_mode && mode == crate::net::Mode::Warp {
                self.proxy_on = false;
            }
            self.proxy_mode = mode;
        }
        if let Some(custom) = incoming.proxy_custom {
            let custom = custom.trim().to_string();
            // Вписали новый адрес своего прокси — его затем и вписали: включаем.
            if self.proxy_mode == crate::net::Mode::Custom
                && !custom.is_empty()
                && custom != self.proxy_custom
            {
                self.proxy_on = true;
            }
            self.proxy_custom = custom;
        }
        if let Some(list) = incoming.proxy_bypass {
            self.proxy_bypass = clean_bypass(&list);
        }
        if let Some(on) = incoming.warp_ipv6 {
            self.warp_ipv6 = on;
        }
        self.appearance = incoming.appearance;
        self.search_engine = incoming.search_engine;
        self.search_custom = incoming.search_custom.trim().to_string();
        self.fix_search();
        self.double_search = incoming.double_search;
        self.sleep_minutes = incoming.sleep_minutes.min(MAX_SLEEP_MINUTES);
        self.live_tabs = incoming.live_tabs.min(MAX_LIVE_TABS);
        // Интерфейс без списка сайтов поле не шлёт — тогда не трогаем.
        if let Some(sites) = incoming.no_sleep_sites {
            self.no_sleep_sites = sleep::clean_sites(&sites);
        }
        self.onboarded |= incoming.onboarded;
        self.force_dark = incoming.force_dark;
        self.check_updates = incoming.check_updates;
        // Интерфейс без этого переключателя поле не шлёт — тогда не трогаем.
        if let Some(on) = incoming.strip_tracking {
            self.strip_tracking = on;
        }
        if let Some(on) = incoming.crash_reports {
            self.crash_reports = on;
        }
        if let Some(on) = incoming.usage_stats {
            self.usage_stats = on;
        }
        if let Some(on) = incoming.adblock {
            self.adblock = on;
        }
        if let Some(on) = incoming.adblock_updates {
            self.adblock_updates = on;
        }
        if let Some(on) = incoming.search_suggest {
            self.search_suggest = on;
        }
        if let Some(on) = incoming.helper_ai {
            self.helper_ai = on;
        }
        if let Some(on) = incoming.ai_new_chat {
            self.ai_new_chat = on;
        }
        if let Some(on) = incoming.ai_google_header {
            self.ai_google_header = on;
        }
        if let Some(on) = incoming.newtab_frequent {
            self.newtab_frequent = on;
        }
        if let Some(on) = incoming.newtab_single {
            self.newtab_single = on;
        }
        if let Some(input) = incoming.home_page {
            self.home_page = storage::pinned::normalize(&input).unwrap_or_default();
        }
        if let Some(on) = incoming.restore_tabs {
            self.restore_tabs = on;
        }
        if let Some(on) = incoming.start_maximized {
            self.start_maximized = on;
        }
        // Переключатель есть не у всех: у кого его нет, приходит null.
        if let Some(on) = incoming.beta {
            self.beta = Some(on);
        }
        if let Some(gpu) = incoming.gpu {
            self.gpu = gpu;
        }
        if let Some(on) = incoming.ui_cpu {
            self.ui_cpu = on;
        }
        if let Some(agent) = incoming.user_agent {
            self.user_agent = agent;
        }
        if let Some(custom) = incoming.user_agent_custom {
            self.user_agent_custom = custom.trim().to_string();
        }
        if let Some(referer) = incoming.referer {
            self.referer = referer;
        }
        if let Some(custom) = incoming.referer_custom {
            self.referer_custom = custom;
        }
        self.fix_identity();
    }

    /// Блокировка рекламы.
    pub fn adblock(&self) -> crate::adblock::Prefs {
        crate::adblock::Prefs {
            enabled: self.adblock,
            // Свежие списки — после приветствия: до него хватает встроенных, а
            // неподписанная программа, которая в первые секунды первого запуска
            // сама качает файлы, для поведенческих антивирусов похожа на троян.
            updates: self.adblock_updates && self.onboarded,
            sites: self.adblock_sites.clone(),
        }
    }

    /// Подмена User-Agent и Referer для вкладок.
    pub fn identity(&self) -> identity::Prefs {
        identity::Prefs {
            agent: self.user_agent,
            agent_custom: self.user_agent_custom.clone(),
            referer: self.referer,
            referer_custom: self.referer_custom.clone(),
        }
    }

    /// Своя строка — печатный ASCII до 512 знаков, свой Referer — адрес http(s);
    /// без годного своего значения — как есть.
    fn fix_identity(&mut self) {
        if !identity::valid_agent(&self.user_agent_custom) {
            self.user_agent_custom.clear();
        }
        if self.user_agent == Agent::Custom && self.user_agent_custom.is_empty() {
            self.user_agent = Agent::Default;
        }
        self.referer_custom = identity::clean_referer(&self.referer_custom).unwrap_or_default();
        if self.referer == Referer::Custom && self.referer_custom.is_empty() {
            self.referer = Referer::Default;
        }
    }

    /// Следить ли за бета-версиями. Первый запуск бета-версии
    /// включает их сам; выключенные вручную так и остаются выключенными.
    pub fn beta_channel(&mut self, beta_build: bool) -> bool {
        if self.beta.is_none() && beta_build {
            self.beta = Some(true);
        }
        self.beta == Some(true)
    }

    /// Куда уходит поиск из адресной строки.
    pub fn search(&self) -> Search<'_> {
        Search {
            engine: self.search_engine,
            custom: &self.search_custom,
        }
    }

    /// Поисковый запрос, если `url` — страница результатов любой системы или своего адреса.
    pub fn query(&self, url: &str) -> Option<String> {
        omnibox::search_query(url, &self.search_custom)
    }

    /// Свой адрес — только http(s) и с `%s`; без годного адреса — DuckDuckGo.
    fn fix_search(&mut self) {
        if !omnibox::valid_template(&self.search_custom) {
            self.search_custom.clear();
        }
        if self.search_engine == Engine::Custom && self.search_custom.is_empty() {
            self.search_engine = Engine::DuckDuckGo;
        }
    }

    pub fn home_url(&self, private: bool) -> String {
        if private || self.home_page.is_empty() {
            return omnibox::NEWTAB.to_owned();
        }
        if self.strip_tracking
            && let Some(clean) = crate::tabs::tracking::clean(&self.home_page)
        {
            return clean;
        }
        self.home_page.clone()
    }

    pub fn follow_browser_theme(&self) -> bool {
        self.appearance
            .get("followBrowserTheme")
            .and_then(Value::as_bool)
            == Some(true)
    }

    /// В старых профилях colors содержит тёмную тему окна даже при выключенном
    /// затемнении. До явного выбора не передаём её сайтам, в том числе при старте.
    pub fn site_look(&self, force_dark: bool) -> crate::tabs::webview::Look {
        let follow = self.follow_browser_theme();
        // Фон webview виден и после загрузки на страницах без своего фона.
        let background = if follow || (cfg!(windows) && force_dark) {
            crate::ipc::parse_hex(&self.colors.page).unwrap_or((25, 25, 30, 255))
        } else {
            (255, 255, 255, 255)
        };
        crate::tabs::webview::Look {
            background,
            theme: if follow {
                self.colors.theme()
            } else {
                wry::Theme::Light
            },
            force_dark,
        }
    }

    pub fn show_tiles(&self) -> bool {
        self.appearance.get("homeTiles").and_then(Value::as_bool) != Some(false)
    }

    fn sanitized(mut self) -> Self {
        self.home_page = storage::pinned::normalize(&self.home_page).unwrap_or_default();
        self.fix_search();
        self.sleep_minutes = self.sleep_minutes.min(MAX_SLEEP_MINUTES);
        self.live_tabs = self.live_tabs.min(MAX_LIVE_TABS);
        self.no_sleep_sites = sleep::clean_sites(&self.no_sleep_sites);
        self.proxy_bypass = clean_bypass(&self.proxy_bypass);
        self.adblock_sites = sleep::clean_sites(&self.adblock_sites);
        self.translate = self.translate.sanitized();
        // Папка загрузок — только полный путь; остальное — системная «Загрузки».
        if !std::path::Path::new(self.download_dir.trim()).is_absolute() {
            self.download_dir.clear();
        }
        self.fix_identity();
        // Прокси только для ИИ больше нет — его заменил WARP по кнопке. Сказать
        // об этом один раз; поле больше не записывается.
        self.moved_ai_proxy = !std::mem::take(&mut self.ai_proxy).trim().is_empty();
        if crate::net::address::parse(&self.proxy_custom).is_err() {
            self.proxy_custom.clear();
        }
        if crate::ipc::parse_hex(&self.colors.window).is_none()
            || crate::ipc::parse_hex(&self.colors.page).is_none()
        {
            self.colors = ThemeColors::default();
        }
        self
    }
}

/// Домены для прямого маршрута: нижний регистр, без схемы/пути/порта,
/// без `*.`; `yandex.ru` покрывает поддомены. Битые и IP-адреса отбрасываем.
pub fn clean_bypass(list: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in list {
        let mut text = raw.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(rest) = text.strip_prefix("*.") {
            text = rest;
        }
        let with_scheme = if text.contains("://") {
            text.to_owned()
        } else {
            format!("https://{text}")
        };
        let Ok(url) = url::Url::parse(&with_scheme) else {
            continue;
        };
        let Some(host) = url.host_str() else {
            continue;
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty()
            || host.len() > 253
            || host.parse::<std::net::IpAddr>().is_ok()
            || (!host.contains('.') && host != "localhost")
        {
            continue;
        }
        if !out.contains(&host) {
            out.push(host);
            if out.len() >= MAX_BYPASS {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incoming(engine: &str, custom: &str) -> serde_json::Result<SettingsIn> {
        serde_json::from_value(serde_json::json!({
            "appearance": {},
            "double_search": true,
            "proxy": "",
            "sleep_minutes": 5,
            "live_tabs": 3,
            "search_engine": engine,
            "search_custom": custom,
        }))
    }

    #[test]
    fn dark_ui_only_reaches_sites_after_opt_in() -> serde_json::Result<()> {
        let mut s: Settings = serde_json::from_str(
            r##"{"appearance":{"mode":"dark"},"colors":{"scheme":"dark","page":"#19191e"}}"##,
        )?;
        for profile in [&Settings::default(), &s] {
            let look = profile.site_look(false);
            assert!(matches!(profile.colors.theme(), wry::Theme::Dark));
            assert!(matches!(look.theme, wry::Theme::Light));
            assert_eq!(look.background, (255, 255, 255, 255));
            assert!(!look.force_dark);
        }
        let mut change = incoming("duckduckgo", "")?;
        change
            .appearance
            .insert("followBrowserTheme".into(), true.into());
        s.apply(change);
        assert!(matches!(s.site_look(false).theme, wry::Theme::Dark));
        assert_eq!(s.site_look(false).background, (25, 25, 30, 255));
        s.colors.scheme = "auto".into();
        assert!(matches!(s.site_look(false).theme, wry::Theme::Auto));
        s.appearance
            .insert("followBrowserTheme".into(), false.into());
        assert!(matches!(s.site_look(false).theme, wry::Theme::Light));
        assert!(s.site_look(true).force_dark);
        Ok(())
    }

    #[test]
    fn home_is_optional_and_never_used_for_private_tabs() -> serde_json::Result<()> {
        let mut s = Settings::default();
        assert_eq!(s.home_url(false), omnibox::NEWTAB);
        assert!(s.show_tiles());
        let mut change = incoming("duckduckgo", "")?;
        change.home_page = Some("example.org/news?utm_source=abc&n=1".into());
        change.appearance.insert("homeTiles".into(), false.into());
        s.apply(change);
        assert!(!s.show_tiles());
        assert_eq!(s.home_url(false), "https://example.org/news?n=1");
        assert_eq!(s.home_url(true), omnibox::NEWTAB);
        s.apply(incoming("duckduckgo", "")?);
        assert_eq!(s.home_url(false), "https://example.org/news?n=1");
        for bad in [
            "",
            "file:///test",
            "data:text/html,test",
            "https://user:pw@a.test",
            "word",
        ] {
            let mut change = incoming("duckduckgo", "")?;
            change.home_page = Some(bad.into());
            s.apply(change);
            assert_eq!(s.home_url(false), omnibox::NEWTAB);
            s.home_page = bad.into();
            s = s.sanitized();
            assert_eq!(s.home_url(false), omnibox::NEWTAB);
        }
        Ok(())
    }

    #[test]
    fn applies_search_engine() -> serde_json::Result<()> {
        let mut s = Settings::default();
        s.apply(incoming("yandex", "")?);
        assert_eq!(s.search_engine, Engine::Yandex);

        s.apply(incoming("custom", " https://example.com/?q=%s ")?);
        assert_eq!(s.search_engine, Engine::Custom);
        assert_eq!(s.search().custom, "https://example.com/?q=%s");
        assert_eq!(
            s.query("https://example.com/?q=rust").as_deref(),
            Some("rust")
        );

        // Свой адрес без %s или не http(s) — откат на DuckDuckGo.
        for bad in ["https://example.com/", "javascript:alert(%s)", ""] {
            s.apply(incoming("custom", bad)?);
            assert_eq!(s.search_engine, Engine::DuckDuckGo, "{bad}");
            assert!(s.search_custom.is_empty());
        }
        Ok(())
    }

    #[test]
    fn applies_ui_cpu() -> serde_json::Result<()> {
        let mut s = Settings::default();
        assert!(!s.ui_cpu);
        let mut on = incoming("duckduckgo", "")?;
        on.ui_cpu = Some(true);
        s.apply(on);
        assert!(s.ui_cpu);
        // Интерфейс без этого поля его не трогает.
        s.apply(incoming("duckduckgo", "")?);
        assert!(s.ui_cpu);
        Ok(())
    }

    #[test]
    fn applies_identity() -> serde_json::Result<()> {
        let with = |extra: serde_json::Value| -> serde_json::Result<SettingsIn> {
            let mut v = serde_json::json!({
                "appearance": {}, "double_search": true, "proxy": "",
                "sleep_minutes": 5, "live_tabs": 3,
            });
            if let (Some(v), Some(extra)) = (v.as_object_mut(), extra.as_object()) {
                v.extend(extra.clone());
            }
            serde_json::from_value(v)
        };
        let mut s = Settings::default();
        s.apply(with(serde_json::json!({
            "user_agent": "custom", "user_agent_custom": "  Mozilla/5.0 Test  ",
            "referer": "custom", "referer_custom": "google.com",
        }))?);
        assert_eq!(s.user_agent, Agent::Custom);
        assert_eq!(s.user_agent_custom, "Mozilla/5.0 Test");
        assert_eq!(s.referer, Referer::Custom);
        assert_eq!(s.referer_custom, "https://google.com/");

        // Старый интерфейс без этих полей — ничего не меняется.
        s.apply(with(serde_json::json!({}))?);
        assert_eq!((s.user_agent, s.referer), (Agent::Custom, Referer::Custom));

        // Негодные свои значения — «как есть», неизвестный выбор не трогает прежний.
        s.apply(with(serde_json::json!({
            "user_agent": "custom", "user_agent_custom": "Bad\r\nX: 1",
            "referer": "custom", "referer_custom": "javascript:alert(1)",
        }))?);
        assert_eq!(
            (s.user_agent, s.referer),
            (Agent::Default, Referer::Default)
        );
        assert!(s.user_agent_custom.is_empty() && s.referer_custom.is_empty());
        s.apply(with(
            serde_json::json!({"user_agent": "iphone", "referer": "site"}),
        )?);
        s.apply(with(
            serde_json::json!({"user_agent": "netscape", "referer": 1}),
        )?);
        assert_eq!((s.user_agent, s.referer), (Agent::Iphone, Referer::Site));

        // Файл настроек с мусором читается целиком.
        let file = r#"{"user_agent":"netscape","referer":"custom","referer_custom":"","sleep_minutes":30}"#;
        let s = serde_json::from_str::<Settings>(file)?.sanitized();
        assert_eq!(
            (s.user_agent, s.referer),
            (Agent::Default, Referer::Default)
        );
        assert_eq!(s.sleep_minutes, 30);
        Ok(())
    }

    #[test]
    fn sanitises_sleep_settings() -> serde_json::Result<()> {
        let with = |extra: serde_json::Value| -> serde_json::Result<SettingsIn> {
            let mut v = serde_json::json!({
                "appearance": {}, "double_search": true, "proxy": "",
                "sleep_minutes": 5, "live_tabs": 3,
            });
            if let (Some(v), Some(extra)) = (v.as_object_mut(), extra.as_object()) {
                v.extend(extra.clone());
            }
            serde_json::from_value(v)
        };
        let mut s = Settings::default();
        assert!(s.no_sleep_sites.is_empty());
        s.apply(with(serde_json::json!({
            "live_tabs": 25, "sleep_minutes": 100_000,
            "no_sleep_sites": [" https://www.YouTube.com/watch ", "junk", "youtube.com", "m.vk.com"],
        }))?);
        assert_eq!(s.live_tabs, 25);
        assert_eq!(s.sleep_minutes, MAX_SLEEP_MINUTES);
        assert_eq!(s.no_sleep_sites, ["youtube.com", "m.vk.com"]);
        // Больше 30 — 30; 0 — без ограничения.
        s.apply(with(serde_json::json!({"live_tabs": 500}))?);
        assert_eq!(s.live_tabs, MAX_LIVE_TABS);
        s.apply(with(serde_json::json!({"live_tabs": 0}))?);
        assert_eq!(s.live_tabs, 0);
        // Без поля список не трогают, пустой — очищает.
        assert_eq!(s.no_sleep_sites, ["youtube.com", "m.vk.com"]);
        s.apply(with(serde_json::json!({"no_sleep_sites": []}))?);
        assert!(s.no_sleep_sites.is_empty());

        // Файл: мусор в списке выброшен, лимит живых вкладок урезан, остальное цело.
        let file = r#"{"live_tabs":99,"sleep_minutes":30,"no_sleep_sites":["WWW.GitHub.com",7,"ftp://x.org","github.com"]}"#;
        let s = serde_json::from_str::<Settings>(file)?.sanitized();
        assert_eq!(s.live_tabs, MAX_LIVE_TABS);
        assert_eq!(s.sleep_minutes, 30);
        assert_eq!(s.no_sleep_sites, ["github.com"]);
        let s =
            serde_json::from_str::<Settings>(r#"{"no_sleep_sites":{"a":1},"sleep_minutes":30}"#)?
                .sanitized();
        assert!(s.no_sleep_sites.is_empty());
        assert_eq!(s.sleep_minutes, 30);
        // Старый файл без списка.
        let old = serde_json::from_str::<Settings>(r#"{"live_tabs":0}"#)?.sanitized();
        assert!(old.no_sleep_sites.is_empty());
        assert_eq!(old.live_tabs, 0);
        Ok(())
    }

    #[test]
    fn password_manager_choice_survives_older_windows() -> serde_json::Result<()> {
        assert!(serde_json::from_str::<Settings>("{}")?.password_manager);
        let mut off =
            serde_json::from_str::<Settings>(r#"{"password_manager":false}"#)?.sanitized();
        off.apply(incoming("duckduckgo", "")?);
        assert_eq!(serde_json::to_value(&off)?["password_manager"], false);
        Ok(())
    }

    #[test]
    fn new_ai_chat_by_default() -> serde_json::Result<()> {
        assert!(Settings::default().ai_new_chat);
        // Файл настроек прежних версий: без поля — включено.
        let old = serde_json::from_str::<Settings>(r#"{"double_search":false}"#)?.sanitized();
        assert!(old.ai_new_chat);
        let off = serde_json::from_str::<Settings>(r#"{"ai_new_chat":false}"#)?.sanitized();
        assert!(!off.ai_new_chat);
        assert_eq!(serde_json::to_value(&off)?["ai_new_chat"], false);

        let with = |on: Option<bool>| -> serde_json::Result<SettingsIn> {
            let mut v = incoming("duckduckgo", "")?;
            v.ai_new_chat = on;
            Ok(v)
        };
        let mut s = Settings::default();
        s.apply(with(Some(false))?);
        assert!(!s.ai_new_chat);
        // Интерфейс без переключателя поле не шлёт — не трогаем.
        s.apply(with(None)?);
        assert!(!s.ai_new_chat);
        s.apply(with(Some(true))?);
        assert!(s.ai_new_chat);
        Ok(())
    }

    #[test]
    fn google_header_hidden_by_default() -> serde_json::Result<()> {
        assert!(!Settings::default().ai_google_header);
        // Файл настроек прежних версий: без поля — спрятана.
        let old = serde_json::from_str::<Settings>(r#"{"ai_new_chat":false}"#)?.sanitized();
        assert!(!old.ai_google_header);
        let on = serde_json::from_str::<Settings>(r#"{"ai_google_header":true}"#)?.sanitized();
        assert!(on.ai_google_header);
        assert_eq!(serde_json::to_value(&on)?["ai_google_header"], true);

        let with = |on: Option<bool>| -> serde_json::Result<SettingsIn> {
            let mut v = incoming("duckduckgo", "")?;
            v.ai_google_header = on;
            Ok(v)
        };
        let mut s = Settings::default();
        s.apply(with(Some(true))?);
        assert!(s.ai_google_header);
        // Интерфейс без переключателя поле не шлёт — не трогаем.
        s.apply(with(None)?);
        assert!(s.ai_google_header);
        s.apply(with(Some(false))?);
        assert!(!s.ai_google_header);
        Ok(())
    }

    #[test]
    fn newtab_frequent_on_by_default() -> serde_json::Result<()> {
        assert!(Settings::default().newtab_frequent);
        // Файл настроек прежних версий: без поля — частые сайты на месте.
        let old = serde_json::from_str::<Settings>(r#"{"ai_new_chat":false}"#)?.sanitized();
        assert!(old.newtab_frequent);
        let off = serde_json::from_str::<Settings>(r#"{"newtab_frequent":false}"#)?.sanitized();
        assert!(!off.newtab_frequent);
        assert_eq!(serde_json::to_value(&off)?["newtab_frequent"], false);

        let with = |on: Option<bool>| -> serde_json::Result<SettingsIn> {
            let mut v = incoming("duckduckgo", "")?;
            v.newtab_frequent = on;
            Ok(v)
        };
        let mut s = Settings::default();
        s.apply(with(Some(false))?);
        assert!(!s.newtab_frequent);
        // Интерфейс без переключателя поле не шлёт — не трогаем.
        s.apply(with(None)?);
        assert!(!s.newtab_frequent);
        s.apply(with(Some(true))?);
        assert!(s.newtab_frequent);
        Ok(())
    }

    #[test]
    fn unknown_engine_keeps_other_settings() -> serde_json::Result<()> {
        let file =
            r#"{"search_engine":"altavista","search_custom":"ftp://x/%s","sleep_minutes":30}"#;
        let s = serde_json::from_str::<Settings>(file)?.sanitized();
        assert_eq!(s.search_engine, Engine::DuckDuckGo);
        assert!(s.search_custom.is_empty());
        assert_eq!(s.sleep_minutes, 30);
        // Старый файл без поисковой системы.
        let old = serde_json::from_str::<Settings>(r#"{"double_search":false}"#)?;
        assert_eq!(old.search_engine, Engine::DuckDuckGo);
        Ok(())
    }

    #[test]
    fn ai_proxy_gives_way_to_warp() -> serde_json::Result<()> {
        let file = r#"{"ai_proxy":"socks5://127.0.0.1:1080","proxy":"http://a:1","proxy_on":true}"#;
        let s = serde_json::from_str::<Settings>(file)?.sanitized();
        // Сказать один раз, что прокси для ИИ заменила кнопка WARP.
        assert!(s.moved_ai_proxy);
        // «Включён» относится к WARP и остаётся как было.
        assert!(s.proxy_on);
        // Ни прежнее поле, ни адрес из беты больше не записываются.
        let saved = serde_json::to_value(&s)?;
        assert!(saved.get("ai_proxy").is_none());
        assert!(saved.get("proxy").is_none());
        assert!(saved.get("moved_ai_proxy").is_none());
        let plain = serde_json::from_str::<Settings>(r#"{"ai_proxy":""}"#)?.sanitized();
        assert!(!plain.moved_ai_proxy && !plain.proxy_on);
        Ok(())
    }

    #[test]
    fn bypass_cleans_and_normalizes() {
        let list = vec![
            " Yandex.RU ".into(),
            "https://vk.com/path".into(),
            "*.gosuslugi.ru".into(),
            "127.0.0.1".into(),
            "bad host".into(),
        ];
        assert_eq!(
            clean_bypass(&list),
            vec!["yandex.ru", "vk.com", "gosuslugi.ru"]
        );
    }

    #[test]
    fn proxy_choice() -> serde_json::Result<()> {
        use crate::net::Mode;
        // Непонятный режим — WARP, а не потеря всех настроек; негодный адрес — забыт.
        let file = r#"{"proxy_mode":"tor","proxy_custom":"ftp://x:1","sleep_minutes":30}"#;
        let s = serde_json::from_str::<Settings>(file)?.sanitized();
        assert_eq!(s.proxy_mode, Mode::Warp);
        assert!(s.proxy_custom.is_empty());
        assert_eq!(s.sleep_minutes, 30);
        assert!(!s.warp_ipv6);

        let with = |extra: serde_json::Value| -> serde_json::Result<SettingsIn> {
            let mut v = serde_json::json!({
                "appearance": {}, "double_search": true, "sleep_minutes": 5, "live_tabs": 3,
            });
            if let (Some(v), Some(extra)) = (v.as_object_mut(), extra.as_object()) {
                v.extend(extra.clone());
            }
            serde_json::from_value(v)
        };
        let mut s = Settings::default();
        s.apply(with(serde_json::json!({
            "proxy_mode": "custom", "proxy_custom": " socks5://127.0.0.1:18080 "
        }))?);
        assert_eq!(s.proxy_mode, Mode::Custom);
        assert_eq!(s.proxy_custom, "socks5://127.0.0.1:18080");
        // Вписали адрес — его затем и вписали: включён.
        assert!(s.proxy_on);
        // Старый интерфейс без полей прокси их не трогает.
        s.proxy_on = false;
        s.apply(with(serde_json::json!({}))?);
        assert_eq!(s.proxy_mode, Mode::Custom);
        assert!(!s.proxy_on);
        s.proxy_on = true;
        s.apply(with(
            serde_json::json!({ "proxy_mode": "warp", "warp_ipv6": true }),
        )?);
        assert_eq!(s.proxy_mode, Mode::Warp);
        assert!(s.warp_ipv6);
        assert!(!s.proxy_on);
        assert_eq!(
            s.proxy_choice().custom,
            "socks5://127.0.0.1:18080",
            "адрес своего прокси хранится и при WARP"
        );
        Ok(())
    }
}
