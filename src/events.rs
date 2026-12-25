//! События, которые приходят в главный цикл из колбэков webview и фоновых потоков.

use std::{thread, time::Duration};

use tao::event_loop::EventLoopProxy;

use crate::{
    downloads::DownloadEvent,
    tabs::{TabId, fullscreen::Owner, sleep::PageState},
    ui::hotkeys::Hotkey,
};

/// Интервал служебного таймера: усыпление вкладок, сохранение сессии и истории.
pub const TICK: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum UserEvent {
    /// Сырой JSON от служебного webview интерфейса окна (источник уже проверен).
    Ui(crate::tabs::WinId, String),
    /// Горячая клавиша, нажатая внутри страницы или панели ИИ.
    Hotkey(Hotkey),
    /// Клавиатура досталась самому окну Axiom (HWND), и вернуть её в webview, где она
    /// была, нельзя (`ui::hotkeys::install_window`).
    #[cfg(windows)]
    KeyboardOnWindow(isize),
    /// Блокировка рекламы: движок собран, списки проверены, что-то заблокировано.
    Adblock(crate::adblock::Event),
    #[cfg(windows)]
    Extensions(crate::app::extensions::Event),
    /// Прокси вкладок перестал или снова начал отвечать (`net::relay`).
    Proxy(crate::net::Health),
    /// WARP: шаг установки, её итог, туннель подключился или отвалился.
    Warp(crate::net::WarpEvent),
    TabTitle(TabId, String),
    /// Страница вкладки получила фокус (по ней щёлкнули): вторая половина разделённого
    /// вида становится активной (`tabs::split::watch`).
    PageFocused(TabId),
    TabLoad {
        id: TabId,
        started: bool,
        url: String,
    },
    /// Во вкладке начался переход (Windows: `NavigationStarting`) — раньше, чем `TabLoad`.
    #[cfg(windows)]
    TabNavigating(TabId),
    /// Сайт попросил открыть новое окно (`target=_blank`, `window.open`).
    OpenTab {
        url: String,
        ai: bool,
        /// Вкладка-источник; `None` — панель ИИ.
        from: Option<TabId>,
    },
    /// Сайт открыл новое окно, и под него уже создан webview со связью с открывшей
    /// страницей (`tabs::popups::open_linked`): забрать во вкладку.
    #[cfg_attr(not(windows), allow(dead_code))]
    PopupTab {
        id: TabId,
        url: String,
        from: TabId,
        ai: bool,
        /// Открыть в фоне. `None` — ещё не знаем: спросить страницу, не средний ли
        /// это клик или Ctrl+клик (`tabs::links`), и прислать событие снова с ответом.
        background: Option<bool>,
    },
    /// Окно сайта закрылось само (`window.close()`): закрыть его вкладку.
    #[cfg_attr(not(windows), allow(dead_code))]
    PopupClosed(TabId),
    /// Панель ИИ не пустила к себе страницу не из AI Mode (переход отменён):
    /// если по ней кликнули, она откроется во вкладке (см. `ai_panel::pages`).
    AiLeft(String),
    /// Страница ответила, как открывать её ссылку: в фоне (средний клик, Ctrl+клик) или впереди.
    PageTab {
        url: String,
        ai: bool,
        from: Option<TabId>,
        background: bool,
    },
    /// Масштаб страницы: WebView2 поменял его сам или Ctrl+колёсико на Linux.
    TabZoom(TabId, crate::tabs::zoom::Event),
    /// Страница вкладки начала или перестала играть звук.
    TabAudio {
        id: TabId,
        playing: bool,
    },
    /// Вкладка замолчала [`crate::tabs::sound::HOLD`] назад: погасить значок звука,
    /// если звук так и не вернулся.
    TabQuiet(TabId),
    /// Страница ответила, что играет (`tabs::media::QUERY`), — для островка.
    TabMedia {
        id: TabId,
        raw: String,
    },
    /// Страница вывела видео поверх себя для островка; `raw` — его размер (`tabs::mini`).
    MiniReady {
        id: TabId,
        raw: String,
    },
    /// Результат подготовки видео для островка.
    MiniShown {
        id: TabId,
        serial: u32,
        ready: bool,
    },
    /// Кадр выезда или уезда острова с видео; `run` — какого (`tabs::mini::Show::run`).
    MiniFrame {
        id: TabId,
        run: u32,
    },
    /// Мышь ушла с чёлки и острова (или показ остановили).
    MiniEnded(TabId),
    /// Страница ответила перед усыплением: позиция прокрутки и нет ли недописанного текста.
    SleepChecked(TabId, crate::tabs::sleep::Request, Option<PageState>),
    #[cfg(windows)]
    ScreenCapture(TabId),
    FindResult(bool),
    /// Страница развернула элемент на весь экран (видео) или свернула его.
    Fullscreen {
        owner: Owner,
        on: bool,
    },
    /// Загрузка файла началась, продвинулась или закончилась.
    Download(DownloadEvent),
    /// Пора сверить идущие загрузки с их файлами (Windows, `downloads::poll`).
    #[cfg(windows)]
    DownloadsPoll,
    /// «Удалить файлы» на странице загрузок: какие файлы ушли в корзину (фоновый поток).
    DownloadsTrashed(Vec<(crate::downloads::DownloadId, bool)>),
    /// Адреса от второго запуска `axiom.exe <url>` (клик по ссылке в другой программе).
    External(Vec<String>),
    /// Проверка или скачивание обновления продвинулись (фоновый поток).
    Update(crate::update::UpdateEvent),
    /// Установка в систему завершилась (фоновый поток: PowerShell для ярлыка — секунды).
    Installed(Result<(), String>),
    /// «Браузер по умолчанию»: `Ok(true)` — готово сразу (Linux), `Ok(false)` —
    /// открыты параметры Windows (фоновый поток: их запуск — около секунды).
    MadeDefault(Result<bool, String>),
    /// Импорт из другого браузера завершился (выполняется в фоновом потоке).
    Imported(
        crate::storage::import::Browser,
        Result<crate::storage::import::Imported, String>,
    ),
    /// Перевод страницы: ответ страницы, перевод от Google или таймер.
    Translate(crate::translate::Event),
    /// Человек выбрал наш пункт в меню правого щелчка по странице вкладки.
    PageMenu(TabId, crate::tabs::page_menu::Item),
    /// Окно так и не получило `ready` от интерфейса — показываем его принудительно.
    ShowFallback,
    /// Снимок страницы под окном интерфейса готов или не успел.
    Snapshot(crate::tabs::snapshot::Event),
    /// Запасной таймер: интерфейс так и не сообщил, что лист закрытых настроек ушёл.
    SettingsLeft,
    /// Просыпающаяся вкладка: пора спросить страницу, нарисовалась ли она, или ответ.
    Waking(TabId, crate::tabs::waking::Event),
    /// Ссылка на приложение (`mailto:`, `tg:`…): запрос страницы или итог запуска.
    AppLink(crate::tabs::external::Event),
    /// Локальный менеджер паролей: ответ фонового хранилища или итог вставки.
    /// В коробке: событие менеджера паролей большое, а `UserEvent` копируется в
    /// очередь целиком (clippy `large_enum_variant` на Linux).
    Passwords(Box<crate::app::passwords::Event>),
    /// Отправленная форма входа (односторонний канал страницы, секреты в Debug скрыты).
    PasswordSubmit(crate::tabs::passwords::Submission),
    PasswordField {
        tab: TabId,
        origin: String,
        x: f64,
        y: f64,
    },
    /// Сайт просит микрофон, камеру, место, уведомления…: решить или спросить.
    Permission(crate::tabs::permissions::Request),
    /// Панель ИИ ушла на другую страницу: её запросы разрешений устарели.
    PermissionPageLeft(crate::tabs::TabId),
    /// Решения, которые WebView2 запомнил сам (до того, как Axiom стал отвечать).
    #[cfg_attr(not(windows), allow(dead_code))]
    PermissionsSaved(Vec<crate::tabs::permissions::Saved>),
    /// Переход по ссылке с метками слежки отменён: загрузить чистый адрес.
    /// Только WebView2: на Linux переходы внутри вкладки не переписываются.
    #[cfg_attr(not(windows), allow(dead_code))]
    Untracked {
        id: TabId,
        url: String,
    },
    /// «Сообщить о проблеме»: отчёт отправлен, отложен или не принят (фоновый поток).
    Reported(crate::reports::Outcome),
    /// Движок ответил, какие у него процессы (диспетчер задач). `browser` — главный
    /// процесс окружения, `serial` — номер замера; `None` — ответа нет.
    #[cfg_attr(not(windows), allow(dead_code))]
    TaskProcs {
        serial: u64,
        browser: u32,
        procs: Option<Vec<crate::taskman::engine::EngineProc>>,
    },
    /// Поисковая система ответила подсказками на набранный текст (`suggest`).
    Completions(crate::suggest::Answer),
    /// Посредник ИИ ответил на вопрос помощника (`agent`).
    Agent(crate::agent::Reply),
    /// Вопрос из строки панели ИИ не вписался в разговор: поля Google на странице нет.
    AiAskNew(String),
    AiImage {
        win: crate::tabs::WinId,
        request: u64,
        status: &'static str,
    },
    /// Страница панели ИИ загрузилась или сменилась тема: снять её цвета.
    AiLookCheck,
    /// Цвета страницы панели ИИ (`ai_panel::composer::LOOK`).
    AiLook(crate::ai_panel::composer::Look),
    /// Свои сообщения разработчику изменились: новое, пришёл ответ, ответ прочитан.
    Answers,
    /// Linux: процесс попросили завершиться (SIGTERM при выключении компьютера, Ctrl+C
    /// в терминале) — закрыться как по крестику, сохранив вкладки.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Quit,
    /// Windows: умер браузерный процесс WebView2 — окно и вкладки мертвы,
    /// Axiom перезапускается и восстанавливает вкладки (issue #17).
    #[cfg_attr(not(windows), allow(dead_code))]
    EngineLost,
    Tick,
}

pub fn spawn_ticker(proxy: EventLoopProxy<UserEvent>) {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(2));
        if proxy.send_event(UserEvent::ShowFallback).is_err() {
            return;
        }
        loop {
            thread::sleep(TICK);
            if proxy.send_event(UserEvent::Tick).is_err() {
                return;
            }
        }
    });
}
