//! Загрузки в WebView2: событие `DownloadStarting` и объект загрузки с прогрессом.
//!
//! wry уже ставит свой обработчик (разрешить и спрятать окно загрузок Edge),
//! наш срабатывает после него: уточняет путь и следит за прогрессом.
//! Все события WebView2 приходят в потоке интерфейса, поэтому объекты
//! загрузок хранятся в thread-local.
//!
//! Оборванную загрузку Chromium перезапускает сам (до пяти раз), и WebView2
//! сообщает о каждой попытке как о новой загрузке с новым объектом. Попытку
//! с тем же адресом и путём считаем продолжением: номер прежний, а события
//! от устаревших объектов игнорируются.
//!
//! Файл опасного типа (`.exe`, `.msi`, `.bat`…), скачанный без явного действия
//! пользователя, Edge не сохраняет, пока в его окне загрузок не нажмут
//! «Оставить», а это окно мы прячем — загрузка так и висела бы «идущей».
//! Поэтому проверку типа файла (`SaveFileSecurityCheckStarting`) для таких
//! файлов придерживаем и спрашиваем в своём списке.
//!
//! SmartScreen (проверка файлов и адресов на серверах Microsoft) в движке
//! выключен (`msSmartScreenProtection` в `tabs::webview::browser_args`): его
//! вопросы тоже ждали бы ответа в спрятанном окне Edge, и загрузка зависала.
//! Репутацию файла никто не проверяет, остаются отметка «из интернета» (MOTW),
//! антивирус и наши проверки: тип файла по списку и, после загрузки, начало
//! файла — программа под безобидным именем спрашивается так же, как `.exe`.
//!
//! Окно загрузок Edge открывается и без `DownloadStarting`: ссылка `target=_blank`
//! на файл открывает новое окно, WebView2 закрывает его, когда выясняется, что
//! это загрузка, и передаёт её открывшей странице вместе со своим окном.
//! Поэтому, где Edge спрашивать не нужно, его окно закрываем, как только оно
//! откроется (`hide_edge_dialog`).
//!
//! Тогда же объект загрузки замолкает: вкладку, открытую только ради файла
//! (ссылка с `target=_blank`, `window.open`), WebView2 закрывает и отдаёт загрузку
//! открывшей странице, а события прежнего объекта больше не приходят. Он навсегда
//! «идёт», насчитал столько, сколько успел, и отменить его нельзя
//! (`0x8007139F`) — а файл тем временем докачивается. Поэтому, пока идут загрузки,
//! раз в [`POLL_EVERY`] сверяем их с файлами (`poll`): WebView2 пишет прямо
//! в файл, который ему назначили, и держит его открытым, пока качает.
//!
//! Назначаем ему, как Chrome, временное имя `имя.crdownload` ([`in_progress`]):
//! WebView2 сам временного файла не заводит и пишет сразу под настоящим именем,
//! и недокачанный файл лежал в «Загрузках» как готовый — с иконкой, его можно было
//! запустить, а Axiom тем временем честно писал «скачивается». Настоящее имя файл
//! получает, когда скачан целиком (`settle`).

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};

use tao::event_loop::EventLoopProxy;
use webview2_com::{
    BytesReceivedChangedEventHandler, DownloadStartingEventHandler,
    IsDefaultDownloadDialogOpenChangedEventHandler, Microsoft::Web::WebView2::Win32::*,
    SaveFileSecurityCheckStartingEventHandler, StateChangedEventHandler, take_pwstr,
};
use windows_core::{BOOL, HSTRING, Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

use super::{DownloadEvent, DownloadId, Outcome, has_type, next_id, unique_path};
use crate::{events::UserEvent, tabs::TabId};

/// Как часто отправлять прогресс в интерфейс.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

/// Типы, которые Edge без жеста пользователя или без прошлых визитов на сайт
/// не сохраняет молча: `DANGEROUS` и `ALLOW_ON_USER_GESTURE` для Windows
/// в `download_file_types.asciipb` Chromium (сверено в ноябре 2026), кроме [`QUIET`].
/// Спрашиваем о них всегда: узнать, остановил бы файл сам Edge, нельзя.
/// `.ini`, `.cfg`, `.local` и `.manifest` там именно `DANGEROUS`: положенные
/// в «Загрузки» рядом с установщиком, они меняют то, как он запустится.
/// По алфавиту, через пробел.
const CHROMIUM: &str = "\
    accda accdb accde accdr ad ade adp app application appref-ms appx appxbundle asp asx bas \
    bat bgi cer cfg chi chm class cmd com cpi cpl crt crx der diagcab diagcfg diagpkg dll \
    drv efi eml exe fon fxp gadget grp hlp hta htt img inf ini ins inx iqy isp isu jar jnlp \
    job js jse library-ms lnk local mad maf mag mam manifest maq mar mas mat mau mav maw mda \
    mdb mde mdt mdw mdz mht mhtml mmc mof msc msg msh msh1 msh1xml msh2 msh2xml mshxml msi \
    msix msixbundle msp mst ocx ops oxt paf partial pcd pif pl plg prf prg ps1 ps1xml ps2 \
    ps2xml psc1 psc2 psm1 pst py pyc pyd pyo pyw pyz pyzw rb reg rgs scf scr sct \
    search-ms settingcontent-ms shb shs slk spl swf sys u3p url vb vbe vbs vbscript vdx vsd \
    vsdm vsdx vsmacros vss vssm vssx vst vstm vstx vsw vsx vtx website ws wsc wsf wsh xbap \
    xll xnk xrm-ms xsl";

/// Не из Chromium: образы дисков (Windows подключает `.iso`, `.vhd` и `.vhdx`
/// двойным щелчком, а внутри может быть что угодно, и отметки «из интернета»
/// на файлах внутри уже нет) и установщики — Windows и других систем.
const MOUNTED: &str =
    "aab apk apks appinstaller dmg esd ipa iso msu ova pkg vhd vhdx vmdk wim xapk";

/// Из списка Chromium, но это данные, а не программы: XML, его схема и части
/// документов Office. Спрашивать о них — ложная тревога, а молчать нельзя:
/// без жеста Edge придержал бы их в спрятанном окне. Пропускаем без вопроса.
const QUIET: &str = "rels xml xsd";

/// Проверка файла опасного типа, отложенная до ответа пользователя.
struct Pending {
    args: ICoreWebView2SaveFileSecurityCheckStartingEventArgs,
    deferral: ICoreWebView2Deferral,
    events: EventLoopProxy<UserEvent>,
}

impl Pending {
    /// Отвечает WebView2: сохранить файл или отменить загрузку.
    fn finish(self, keep: bool) -> windows_core::Result<()> {
        // SAFETY: объекты события живы, пока не завершена отсрочка; поток интерфейса.
        unsafe {
            if keep {
                // Снимает для этого файла проверку Edge целиком. SmartScreen выключен,
                // так что от неё остаётся только вопрос о типе — на него и ответил человек.
                self.args.SetSuppressDefaultPolicy(true)?;
            } else {
                self.args.SetCancelSave(true)?;
            }
            self.deferral.Complete()
        }
    }
}

struct Tracked {
    /// Объекты всех попыток, последняя — текущая. Прежние держим до конца загрузки:
    /// если отпустить их раньше, WebView2 перестаёт сообщать о её завершении.
    operations: Vec<ICoreWebView2DownloadOperation>,
    url: String,
    /// Где файл окажется, когда скачается.
    path: PathBuf,
    /// Куда движок пишет, пока качает (`имя.crdownload`); `None` — прямо в `path`.
    partial: Option<PathBuf>,
    /// Файл скачан, но переименовать его не дали (держит антивирус): с какого
    /// момента пробуем снова (см. [`settle`]).
    finishing: Option<Instant>,
    /// Последнее состояние, о котором сообщили интерфейсу.
    paused: bool,
    /// Проверка типа файла ждёт решения пользователя.
    pending: Option<Pending>,
    /// Пользователь разрешил сохранить: повторные попытки уже не спрашиваем.
    kept: bool,
    /// Пользователь отказался: прерывание загрузки — это «удалено», а не ошибка.
    discarded: bool,
}

impl Tracked {
    fn current(&self) -> Option<&ICoreWebView2DownloadOperation> {
        self.operations.last()
    }

    /// Файл, в который сейчас пишет движок.
    fn file(&self) -> &Path {
        self.partial.as_deref().unwrap_or(&self.path)
    }
}

/// Расширение недокачанного файла — как у Chrome: его знают и проводник, и люди.
const PARTIAL: &str = "crdownload";

/// `setup.exe` → `setup.exe.crdownload`: под этим именем файл лежит, пока качается.
pub fn in_progress(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(PARTIAL);
    PathBuf::from(name)
}

/// Временное имя для файла `path`, если с ним путь не станет слишком длинным
/// (имя файла — не длиннее 255 знаков, весь путь — короче 260): иначе движок
/// не создал бы файл, и пусть лучше качает под настоящим именем.
fn partial_for(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    let partial = in_progress(path);
    let len = |s: &std::ffi::OsStr| s.encode_wide().count();
    let fits = partial.file_name().is_some_and(|n| len(n) <= 255) && len(partial.as_os_str()) < 260;
    fits.then_some(partial)
}

/// Имя занято: есть такой файл, его недокачанная копия или его уже качает
/// другая загрузка.
fn taken(path: &Path) -> bool {
    path.exists()
        || in_progress(path).exists()
        || TRACKED.with(|t| t.borrow().values().any(|d| same_file(&d.path, path)))
}

/// Скачанный файл получает настоящее имя. Занял его за это время кто-то
/// другой — с номером: `rename` молча заменил бы чужой файл.
fn finish_file(partial: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let path = super::unique_by(path, |p| p.exists());
    std::fs::rename(partial, &path)?;
    Ok(path)
}

thread_local! {
    static TRACKED: RefCell<HashMap<DownloadId, Tracked>> = RefCell::new(HashMap::new());
}

/// Событие пришло от текущей попытки загрузки, а не от устаревшей.
fn is_current(id: DownloadId, operation: &ICoreWebView2DownloadOperation) -> bool {
    TRACKED.with(|t| {
        t.borrow()
            .get(&id)
            .and_then(Tracked::current)
            .is_some_and(|current| current.as_raw() == operation.as_raw())
    })
}

/// Подписывает webview на загрузки. `tab` — чья это вкладка (для панели ИИ `None`).
pub fn install(webview: &WebView, tab: Option<TabId>, events: EventLoopProxy<UserEvent>) {
    let Ok(core) = webview.webview().cast::<ICoreWebView2_4>() else {
        return;
    };
    let can_ask = watch_checks(&core, &events);
    let handler = DownloadStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // SAFETY: args — живой COM-объект события, вызываем его в потоке интерфейса.
        unsafe { on_starting(&args, tab, can_ask, &events) }
    }));
    let mut token = 0i64;
    // SAFETY: core принадлежит webview, обработчик живёт, пока жив webview.
    if let Err(err) = unsafe { core.add_DownloadStarting(&handler, &mut token) } {
        eprintln!("загрузки недоступны: {err}");
    }
    // Без события проверки Edge сам спрашивает в своём окне про опасные файлы.
    if can_ask {
        hide_edge_dialog(&core, webview.controller());
    }
}

/// Закрывает окно загрузок Edge у этого webview, как только оно откроется:
/// у нас своя панель (см. описание модуля). Окно забирало себе клавиатуру —
/// возвращаем её странице, если она на экране.
fn hide_edge_dialog(core: &ICoreWebView2_4, controller: ICoreWebView2Controller) {
    let Ok(core) = core.cast::<ICoreWebView2_9>() else {
        return;
    };
    let handler =
        IsDefaultDownloadDialogOpenChangedEventHandler::create(Box::new(move |sender, _| {
            let Some(core) = sender.and_then(|s| s.cast::<ICoreWebView2_9>().ok()) else {
                return Ok(());
            };
            let mut open = BOOL::default();
            let mut visible = BOOL::default();
            // SAFETY: живые объекты webview, поток интерфейса, указатели на локальные переменные.
            unsafe {
                core.IsDefaultDownloadDialogOpen(&mut open)?;
                if !open.as_bool() {
                    return Ok(());
                }
                core.CloseDefaultDownloadDialog()?;
                controller.IsVisible(&mut visible)?;
                if visible.as_bool() {
                    controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)?;
                }
            }
            Ok(())
        }));
    let mut token = 0i64;
    // SAFETY: core принадлежит webview, обработчик живёт, пока жив webview.
    if let Err(err) = unsafe { core.add_IsDefaultDownloadDialogOpenChanged(&handler, &mut token) } {
        eprintln!("окно загрузок Edge не спрятать: {err}");
    }
}

/// Подписывает на проверку типа сохраняемого файла. `false` — WebView2 старше
/// 1.0.2849 и этого события не знает.
fn watch_checks(core: &ICoreWebView2_4, events: &EventLoopProxy<UserEvent>) -> bool {
    let Ok(core) = core.cast::<ICoreWebView2_26>() else {
        return false;
    };
    let events = events.clone();
    let handler = SaveFileSecurityCheckStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // SAFETY: args — живой COM-объект события, вызываем его в потоке интерфейса.
        unsafe { on_check(&args, &events) }
    }));
    let mut token = 0i64;
    // SAFETY: core принадлежит webview, обработчик живёт, пока жив webview.
    unsafe { core.add_SaveFileSecurityCheckStarting(&handler, &mut token) }.is_ok()
}

/// «Сохранить всё равно» для файла опасного типа.
pub fn keep(id: DownloadId) {
    decide(id, true);
}

/// Отменяет идущую загрузку.
pub fn cancel(id: DownloadId) -> bool {
    // Файл опасного типа ещё ждёт решения: отменить — значит не сохранять.
    if decide(id, false) {
        return true;
    }
    // Клонируем объект из карты: Cancel может сразу вызвать StateChanged, а тот правит карту.
    let Some(operation) = TRACKED.with(|t| t.borrow().get(&id).and_then(Tracked::current).cloned())
    else {
        return false;
    };
    // SAFETY: живой объект загрузки, поток интерфейса.
    unsafe { operation.Cancel() }.is_ok()
}

/// Управляем только идущей загрузкой и пользовательской паузой. Возобновлять
/// прерванные из-за ошибки операции этой кнопкой нельзя.
pub fn set_paused(id: DownloadId, paused: bool) -> bool {
    let Some(operation) = TRACKED.with(|t| {
        t.borrow()
            .get(&id)
            .filter(|d| d.pending.is_none() && d.finishing.is_none() && !d.discarded)
            .and_then(Tracked::current)
            .cloned()
    }) else {
        return false;
    };
    // SAFETY: живой объект загрузки, поток интерфейса. Карту уже отпустили:
    // Pause и Resume могут сразу вызвать обработчик StateChanged.
    unsafe {
        match transfer(&operation) {
            Ok(Transfer::Active { paused: current }) if current == paused => true,
            Ok(Transfer::Active { paused: false }) => operation.Pause().is_ok(),
            Ok(Transfer::Active { paused: true }) => operation.Resume().is_ok(),
            _ => false,
        }
    }
}

/// Передаёт решение пользователя отложенной проверке. `false` — решать нечего.
fn decide(id: DownloadId, keep: bool) -> bool {
    // Достаём из карты до вызова WebView2: ответ может сразу вызвать StateChanged.
    let Some(pending) = TRACKED.with(|t| {
        let mut tracked = t.borrow_mut();
        let download = tracked.get_mut(&id)?;
        let pending = download.pending.take()?;
        download.kept = keep;
        download.discarded = !keep;
        Some(pending)
    }) else {
        return false;
    };
    let events = pending.events.clone();
    if pending.finish(keep).is_err() {
        return false;
    }
    if keep {
        let _ = events.send_event(UserEvent::Download(DownloadEvent::Decision {
            id,
            waiting: false,
        }));
    }
    true
}

unsafe fn on_starting(
    args: &ICoreWebView2DownloadStartingEventArgs,
    tab: Option<TabId>,
    can_ask: bool,
    events: &EventLoopProxy<UserEvent>,
) -> windows_core::Result<()> {
    // SAFETY (весь блок): методы живых COM-объектов, указатели на локальные переменные.
    unsafe {
        let mut cancelled = BOOL::default();
        args.Cancel(&mut cancelled)?;
        if cancelled.as_bool() {
            return Ok(());
        }
        let operation = args.DownloadOperation()?;
        let mut raw = PWSTR::null();
        operation.Uri(&mut raw)?;
        let url = take_pwstr(raw);

        let mut raw = PWSTR::null();
        args.ResultFilePath(&mut raw)?;
        let mut path = PathBuf::from(take_pwstr(raw));
        // Путь предлагает движок: файл кладём только в «Загрузки», от пути — имя.
        if let Some(inside) = into_downloads(&path) {
            path = inside;
        }
        // Новая попытка той же загрузки пишет туда же, куда прежняя. Тот же файл,
        // скачанный ещё раз, пока идёт первый, движок назовёт настоящим именем
        // первого — оно на диске ещё свободно, — и это отдельная загрузка.
        let resumed = TRACKED.with(|t| {
            t.borrow()
                .iter()
                .find(|(_, d)| d.url == url && d.file() == path)
                .map(|(&id, d)| (id, d.path.clone(), d.partial.clone()))
        });
        // Без события проверки о файле опасного типа спросит Edge (см. ниже), а он
        // судит по расширению — такой файл качается под настоящим именем.
        let edge_asks = !can_ask && (is_risky(&path) || is_quiet(&path));
        let fresh = resumed.is_none();
        let (id, path, partial) = match resumed {
            Some(attempt) => attempt,
            None => {
                // WebView2 перезаписал бы файл с тем же именем — добавляем номер.
                let path = super::unique_by(&path, taken);
                let partial = if edge_asks { None } else { partial_for(&path) };
                (next_id(), path, partial)
            }
        };
        let file = partial.as_deref().unwrap_or(&path);
        args.SetResultFilePath(&HSTRING::from(file.as_os_str()))?;
        // Окно загрузок Edge не показываем: у нас своя панель.
        if !edge_asks {
            args.SetHandled(true)?;
        }

        if fresh {
            let (_, total) = bytes(&operation)?;
            let _ = events.send_event(UserEvent::Download(DownloadEvent::Started {
                id,
                url: url.clone(),
                path: path.clone(),
                total,
                tab,
                private: false,
            }));
        }

        let progress_events = events.clone();
        let last = Cell::new(None::<Instant>);
        let progress = BytesReceivedChangedEventHandler::create(Box::new(move |operation, _| {
            let Some(operation) = operation else {
                return Ok(());
            };
            if last.get().is_some_and(|t| t.elapsed() < PROGRESS_EVERY)
                || !is_current(id, &operation)
            {
                return Ok(());
            }
            last.set(Some(Instant::now()));
            let (received, total) = bytes(&operation)?;
            let _ = progress_events.send_event(UserEvent::Download(DownloadEvent::Progress {
                id,
                received,
                total,
            }));
            Ok(())
        }));
        let mut token = 0i64;
        operation.add_BytesReceivedChanged(&progress, &mut token)?;

        let state_events = events.clone();
        let state = StateChangedEventHandler::create(Box::new(move |operation, _| {
            let Some(operation) = operation else {
                return Ok(());
            };
            if !is_current(id, &operation) {
                return Ok(());
            }
            if let Some(event) = observe(id, &operation)? {
                let _ = state_events.send_event(UserEvent::Download(event));
            }
            Ok(())
        }));
        operation.add_StateChanged(&state, &mut token)?;
        start_polling(events);

        TRACKED.with(|t| {
            t.borrow_mut()
                .entry(id)
                .or_insert_with(|| Tracked {
                    operations: Vec::new(),
                    url,
                    path,
                    partial,
                    finishing: None,
                    paused: false,
                    pending: None,
                    kept: false,
                    discarded: false,
                })
                .operations
                .push(operation)
        });
    }
    Ok(())
}

/// Одно событие на смену состояния, независимо от того, кто заметил её первым:
/// StateChanged или сверка в poll.
fn observe(
    id: DownloadId,
    operation: &ICoreWebView2DownloadOperation,
) -> windows_core::Result<Option<DownloadEvent>> {
    let outcome = match transfer(operation)? {
        Transfer::Active { paused } => {
            let file = TRACKED.with(|t| {
                let mut tracked = t.borrow_mut();
                let d = tracked.get_mut(&id)?;
                if d.paused == paused {
                    return None;
                }
                d.paused = paused;
                Some(d.file().to_path_buf())
            });
            // Счётчик WebView2 отстаёт до следующего BytesReceivedChanged.
            // При остановке учитываем уже записанные на диск байты.
            return Ok(file.map(|file| DownloadEvent::Pause {
                id,
                paused,
                received: std::fs::metadata(file).ok().map(|m| m.len()),
            }));
        }
        Transfer::Finished(outcome) => outcome,
    };
    let mut raw = PWSTR::null();
    // SAFETY: живой объект загрузки, указатель на локальную переменную.
    unsafe { operation.ResultFilePath(&mut raw)? };
    let path = PathBuf::from(take_pwstr(raw));
    let (received, _) = bytes(operation)?;
    Ok(settle(id, outcome, path, received))
}

/// Сколько пробовать дать скачанному файлу настоящее имя (см. [`settle`]).
const FINISH_WAIT: Duration = Duration::from_secs(10);

/// Загрузка кончилась: скачанный файл получает настоящее имя, за загрузкой
/// больше не следим и сообщаем, чем она кончилась. `file` — куда писал движок.
/// `None` — файл скачан, но переименовать его пока не дают (только что закрытый
/// файл проверяет антивирус): попробуем снова на следующей сверке (`poll`).
fn settle(
    id: DownloadId,
    mut outcome: Outcome,
    file: PathBuf,
    received: u64,
) -> Option<DownloadEvent> {
    let mut path = file;
    let names = TRACKED.with(|t| {
        let tracked = t.borrow();
        let d = tracked.get(&id)?;
        Some((d.path.clone(), d.partial.clone()?))
    });
    if let Some((target, partial)) = names
        && same_file(&path, &partial)
    {
        if outcome != Outcome::Done {
            // В списке — настоящее имя; недокачанный файл, если остался, так и
            // лежит под временным, как у Chrome.
            path = target;
        } else {
            match finish_file(&partial, &target) {
                Ok(done) => path = done,
                Err(err) => {
                    let since = TRACKED.with(|t| {
                        let mut tracked = t.borrow_mut();
                        let d = tracked.get_mut(&id)?;
                        Some(*d.finishing.get_or_insert_with(Instant::now))
                    });
                    if since.is_some_and(|s| s.elapsed() < FINISH_WAIT) {
                        return None;
                    }
                    // Файл скачан целиком: готов, пусть и под временным именем.
                    eprintln!("загрузка {}: не переименовать: {err}", partial.display());
                }
            }
        }
    }
    let tracked = TRACKED.with(|t| t.borrow_mut().remove(&id));
    let kept = tracked.as_ref().is_some_and(|d| d.kept);
    if tracked.is_some_and(|d| d.discarded) && outcome != Outcome::Done {
        outcome = Outcome::Discarded;
    }
    // Безобидное имя, а внутри программа: спрашиваем, как о `.exe`.
    // О файлах опасного типа уже спросили (или спросил Edge).
    Some(
        if outcome == Outcome::Done && !kept && !is_risky(&path) && super::program_inside(&path) {
            DownloadEvent::Disguised {
                id,
                path,
                received,
                program: true,
            }
        } else {
            DownloadEvent::Finished {
                id,
                outcome,
                path: Some(path),
                received: Some(received),
            }
        },
    )
}

/// Как часто сверять идущие загрузки с их файлами (см. [`poll`]).
const POLL_EVERY: Duration = Duration::from_millis(500);

/// Идёт хоть одна загрузка — поток сверки будит интерфейс.
static POLLING: AtomicBool = AtomicBool::new(false);
/// Номер потока сверки: прежний поток, увидев новый номер, заканчивается.
static POLLER: AtomicU64 = AtomicU64::new(0);

/// Запускает поток, который каждые [`POLL_EVERY`] просит интерфейс сверить загрузки.
fn start_polling(events: &EventLoopProxy<UserEvent>) {
    if POLLING.swap(true, Ordering::Relaxed) {
        return;
    }
    let mine = POLLER.fetch_add(1, Ordering::Relaxed) + 1;
    let events = events.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(POLL_EVERY);
            if !POLLING.load(Ordering::Relaxed)
                || POLLER.load(Ordering::Relaxed) != mine
                || events.send_event(UserEvent::DownloadsPoll).is_err()
            {
                return;
            }
        }
    });
}

/// Сверяет идущие загрузки с их файлами на диске: о загрузке, объект которой
/// замолчал (см. описание модуля), узнаём по файлу — сколько скачано и что готово.
pub fn poll() -> Vec<DownloadEvent> {
    let running: Vec<_> = TRACKED.with(|t| {
        t.borrow()
            .iter()
            // Файл опасного типа ждёт решения человека: тут сверять нечего.
            .filter(|(_, d)| d.pending.is_none())
            .filter_map(|(&id, d)| Some((id, d.current()?.clone(), d.file().to_path_buf())))
            .collect()
    });
    let mut events = Vec::new();
    for (id, operation, path) in running {
        // Движок сам знает, что загрузка кончилась, а событие до нас не дошло.
        if let Ok(Some(event)) = observe(id, &operation) {
            events.push(event);
            continue;
        }
        // На паузе движок может отпустить недокачанный файл. Без Content-Length
        // проверка по диску приняла бы его за готовый и сняла с наблюдения.
        if TRACKED.with(|t| t.borrow().get(&id).is_none_or(|d| d.paused)) {
            continue;
        }
        let (received, total) = bytes(&operation).unwrap_or((0, None));
        let disk = std::fs::metadata(&path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len());
        match orphan_state(received, total, disk, || released(&path)) {
            Orphan::Alive => {}
            Orphan::Growing(disk) => events.push(DownloadEvent::Progress {
                id,
                received: disk,
                total,
            }),
            Orphan::Done(disk) => events.extend(settle(id, Outcome::Done, path, disk)),
        }
    }
    if TRACKED.with(|t| t.borrow().is_empty()) {
        POLLING.store(false, Ordering::Relaxed);
    }
    events
}

/// Что видно по файлу загрузки, объект которой говорит «идёт».
#[derive(Debug, PartialEq, Eq)]
enum Orphan {
    /// Ничего нового: файла ещё нет или в нём не больше, чем насчитал объект.
    Alive,
    /// Файл растёт быстрее, чем считает объект (тот замолчал): столько уже скачано.
    Growing(u64),
    /// Файл скачан целиком, и движок его отпустил — загрузка кончилась,
    /// сколько бы ни насчитал объект (замолчать он мог и на последнем байте).
    Done(u64),
}

/// `received` и `total` — что говорит объект загрузки, `disk` — размер файла,
/// `released` — движок закрыл файл (спрашиваем, только когда файл уже целый:
/// живая загрузка держит его открытым до самого конца).
fn orphan_state(
    received: u64,
    total: Option<u64>,
    disk: Option<u64>,
    released: impl FnOnce() -> bool,
) -> Orphan {
    let Some(disk) = disk else {
        return Orphan::Alive;
    };
    if total.is_none_or(|t| disk >= t) && released() {
        Orphan::Done(disk)
    } else if disk > received {
        Orphan::Growing(disk)
    } else {
        Orphan::Alive
    }
}

/// Движок закрыл файл загрузки: пока он качает, файл открыт им на запись,
/// и открыть его, запретив запись другим, нельзя.
fn released(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_DELETE: u32 = 0x4;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(path)
        .is_ok()
}

/// Проверка типа сохраняемого файла: о файле опасного типа спрашиваем пользователя.
unsafe fn on_check(
    args: &ICoreWebView2SaveFileSecurityCheckStartingEventArgs,
    events: &EventLoopProxy<UserEvent>,
) -> windows_core::Result<()> {
    // SAFETY (весь блок): методы живого COM-объекта, указатели на локальные переменные.
    unsafe {
        let mut raw = PWSTR::null();
        args.FilePath(&mut raw)?;
        let path = PathBuf::from(take_pwstr(raw));
        // Загрузку узнаём только по пути, куда пишет движок: адреса самой загрузки
        // в этом событии нет, а `DocumentOriginUri` — адрес страницы, с адресом
        // загрузки он не совпадёт.
        let found = TRACKED.with(|t| {
            let tracked = t.borrow();
            tracked
                .iter()
                .find(|(_, d)| d.file() == path)
                .or_else(|| tracked.iter().find(|(_, d)| same_file(d.file(), &path)))
                .map(|(&id, d)| (id, d.kept, d.path.clone()))
        });
        // Тип — по настоящему имени: пока файл качается, он `….crdownload`, и Edge
        // по такому имени ничего не заподозрит — спрашиваем сами.
        let real = found.as_ref().map_or(&path, |(_, _, real)| real);
        // Данные из списка Chromium: Edge без жеста придержал бы их, а спрашивать незачем.
        if is_quiet(real) {
            return args.SetSuppressDefaultPolicy(true);
        }
        // Остальные типы Edge пропускает сам, не задерживая загрузку.
        if !is_risky(real) {
            return Ok(());
        }
        // Не загрузка из нашего списка — решает Edge.
        let Some((id, kept, _)) = found else {
            return Ok(());
        };
        if kept {
            // Новая попытка после обрыва связи: пользователь уже разрешил.
            return args.SetSuppressDefaultPolicy(true);
        }
        let pending = Pending {
            args: args.clone(),
            deferral: args.GetDeferral()?,
            events: events.clone(),
        };
        let stale = TRACKED.with(|t| {
            t.borrow_mut()
                .get_mut(&id)
                .and_then(|d| d.pending.replace(pending))
        });
        // Прежняя попытка тоже ждала ответа — её место заняла новая.
        if let Some(stale) = stale {
            let _ = stale.finish(false);
        }
        let _ = events.send_event(UserEvent::Download(DownloadEvent::Decision {
            id,
            waiting: true,
        }));
    }
    Ok(())
}

/// Путь в «Загрузках» вместо предложенного `path`, если тот лежит не прямо в них.
/// WebView2 и сам чистит имя от `..` и разделителей, но проверять — нам.
fn into_downloads(path: &Path) -> Option<PathBuf> {
    let dir = super::folder()?;
    let name = path.file_name().filter(|n| !n.is_empty());
    match (name, path.parent()) {
        (Some(_), Some(parent)) if same_file(parent, &dir) => None,
        (name, _) => Some(unique_path(
            &dir.join(name.unwrap_or_else(|| std::ffi::OsStr::new("download"))),
        )),
    }
}

/// Один и тот же путь для Windows: `/` вместо `\`, префикс `\\?\` (`\\?\UNC\`)
/// и регистр латинских букв не важны. Остальной регистр не сравниваем: лучше
/// не узнать загрузку (тогда решает Edge), чем спросить о чужой.
fn same_file(a: &Path, b: &Path) -> bool {
    fn plain(path: &Path) -> String {
        let text = path.to_string_lossy().replace('/', "\\");
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{share}")
        } else {
            text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
        }
    }
    plain(a).eq_ignore_ascii_case(&plain(b))
}

fn is_risky(path: &Path) -> bool {
    has_type(path, CHROMIUM) || has_type(path, MOUNTED)
}

fn is_quiet(path: &Path) -> bool {
    has_type(path, QUIET)
}

/// Получено байт и сколько всего (если сервер прислал размер).
fn bytes(operation: &ICoreWebView2DownloadOperation) -> windows_core::Result<(u64, Option<u64>)> {
    let (mut received, mut total) = (0i64, 0i64);
    // SAFETY: живой объект загрузки, указатели на локальные переменные.
    unsafe {
        operation.BytesReceived(&mut received)?;
        operation.TotalBytesToReceive(&mut total)?;
    }
    let total = u64::try_from(total).ok().filter(|&t| t > 0);
    Ok((u64::try_from(received).unwrap_or(0), total))
}

#[derive(Debug, PartialEq, Eq)]
enum Transfer {
    Active { paused: bool },
    Finished(Outcome),
}

fn transfer(operation: &ICoreWebView2DownloadOperation) -> windows_core::Result<Transfer> {
    let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
    // SAFETY: живой объект загрузки, указатель на локальную переменную.
    unsafe { operation.State(&mut state)? };
    if state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
        return Ok(Transfer::Active { paused: false });
    }
    if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
        return Ok(Transfer::Finished(Outcome::Done));
    }
    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
    // SAFETY: см. выше.
    unsafe { operation.InterruptReason(&mut reason)? };
    Ok(interrupted(reason))
}

fn interrupted(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> Transfer {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED => Transfer::Active { paused: true },
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED => {
            Transfer::Finished(Outcome::Cancelled)
        }
        _ => Transfer::Finished(Outcome::Failed(describe(reason).into())),
    }
}

fn describe(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> &'static str {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT => "Ошибка сети",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNEXPECTED_RESPONSE
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE => "Ошибка сервера",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH => {
            "Соединение оборвалось"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => "Сервер не дал скачать",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM => {
            "Ошибка сертификата сайта"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "Нет места на диске",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => "Нет доступа к папке",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG => "Слишком длинное имя файла",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE => "Файл слишком большой",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED => {
            "Заблокировано системой безопасности"
        }
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN => "Прервано: браузер закрыт",
        _ => "Не удалось скачать",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risky_types() {
        let list = |s: &'static str| -> Vec<&'static str> { s.split_ascii_whitespace().collect() };
        for (name, types) in [
            ("CHROMIUM", list(CHROMIUM)),
            ("MOUNTED", list(MOUNTED)),
            ("QUIET", list(QUIET)),
        ] {
            assert!(
                types.windows(2).all(|w| w[0] < w[1]),
                "{name} не по алфавиту"
            );
        }
        // Весь список Chromium (168 типов) — либо спрашиваем, либо пропускаем молча.
        assert_eq!(list(CHROMIUM).len() + list(QUIET).len(), 168);
        let all = [list(CHROMIUM), list(MOUNTED), list(QUIET)].concat();
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "тип в двух списках");

        for file in [
            r"C:\Загрузки\setup.EXE",
            "install.msi",
            "run.bat",
            "desktop.ini",
            "app.cfg",
            "disk.img",
            "Windows.iso",
            "disk.VHDX",
            "vm.vmdk",
            "app.dmg",
            "game.apk",
            "update.msu",
        ] {
            assert!(is_risky(Path::new(file)), "{file}");
        }
        for file in [
            "photos.zip",
            "firmware.bin",
            "README",
            "notes.txt",
            "feed.xml",
            "a.xsd",
        ] {
            assert!(!is_risky(Path::new(file)), "{file}");
        }
        assert!(is_quiet(Path::new("sitemap.XML")));
        assert!(!is_quiet(Path::new("setup.exe")));
    }

    #[test]
    fn only_a_user_pause_keeps_an_interrupted_download_active() {
        assert_eq!(
            interrupted(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED),
            Transfer::Active { paused: true }
        );
        assert_eq!(
            interrupted(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED),
            Transfer::Finished(Outcome::Cancelled)
        );
        assert!(matches!(
            interrupted(COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT),
            Transfer::Finished(Outcome::Failed(_))
        ));
    }

    #[test]
    fn silent_download_is_read_from_its_file() {
        let never = || -> bool {
            panic!("файл ещё не целый — спрашивать незачем")
        };
        // Файла ещё нет или объект знает не меньше, чем на диске.
        assert_eq!(orphan_state(0, Some(100), None, never), Orphan::Alive);
        assert_eq!(orphan_state(40, Some(100), Some(40), never), Orphan::Alive);
        // Объект замолчал, файл растёт.
        assert_eq!(
            orphan_state(0, Some(100), Some(60), never),
            Orphan::Growing(60)
        );
        // Целый файл, движок его отпустил: готово, даже если объект насчитал все байты (#148).
        assert_eq!(
            orphan_state(100, Some(100), Some(100), || true),
            Orphan::Done(100)
        );
        assert_eq!(
            orphan_state(0, Some(100), Some(100), || true),
            Orphan::Done(100)
        );
        // Целый, но движок ещё держит файл — это живая загрузка перед концом.
        assert_eq!(
            orphan_state(100, Some(100), Some(100), || false),
            Orphan::Alive
        );
        assert_eq!(
            orphan_state(10, Some(100), Some(100), || false),
            Orphan::Growing(100)
        );
        // Размер неизвестен: готово, только когда движок отпустил файл.
        assert_eq!(
            orphan_state(0, None, Some(70), || false),
            Orphan::Growing(70)
        );
        assert_eq!(orphan_state(0, None, Some(70), || true), Orphan::Done(70));
    }

    #[test]
    fn released_file_is_seen() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("axiom-dl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("file.bin");
        let mut writer = std::fs::File::create(&path)?;
        std::io::Write::write_all(&mut writer, b"data")?;
        // Открыт на запись — как файл, который движок ещё качает.
        assert!(!released(&path));
        drop(writer);
        assert!(released(&path));
        std::fs::remove_dir_all(&dir)
    }

    #[test]
    fn partial_names() {
        let file = Path::new(r"C:\Users\me\Downloads\setup.exe");
        let partial = Path::new(r"C:\Users\me\Downloads\setup.exe.crdownload");
        assert_eq!(in_progress(file), partial);
        assert_eq!(partial_for(file).as_deref(), Some(partial));
        // С «.crdownload» имя вышло бы за 255 знаков или путь — за 260:
        // такой файл качается под настоящим именем.
        let long = format!(r"C:\dl\{}.zip", "я".repeat(245));
        assert_eq!(partial_for(Path::new(&long)), None);
        let deep = format!(r"C:\{}\file.zip", "d".repeat(240));
        assert_eq!(partial_for(Path::new(&deep)), None);
    }

    #[test]
    fn finished_file_gets_its_name() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("axiom-dl-finish-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let target = dir.join("setup.exe");
        let partial = in_progress(&target);
        std::fs::write(&partial, b"first")?;
        // Недокачанная копия занимает имя: вторая загрузка того же файла — с номером.
        assert!(taken(&target));
        assert_eq!(finish_file(&partial, &target)?, target);
        assert!(!partial.exists());
        // Имя заняли, пока файл качался: чужой файл не заменяем.
        std::fs::write(&partial, b"second")?;
        assert_eq!(finish_file(&partial, &target)?, dir.join("setup (1).exe"));
        assert_eq!(std::fs::read(&target)?, b"first");
        std::fs::remove_dir_all(&dir)
    }

    #[test]
    fn same_download_path() {
        let same = |a: &str, b: &str| same_file(Path::new(a), Path::new(b));
        let file = r"C:\Users\me\Downloads\setup.exe";
        assert!(same(file, file));
        assert!(same(file, r"c:\users\ME\downloads\SETUP.EXE"));
        assert!(same(file, r"\\?\C:\Users\me\Downloads\setup.exe"));
        assert!(same(file, "C:/Users/me/Downloads/setup.exe"));
        assert!(same(
            r"\\server\share\setup.exe",
            r"\\?\UNC\server\share\setup.exe"
        ));
        assert!(!same(file, r"C:\Users\me\Downloads\setup (1).exe"));
        assert!(!same(file, r"D:\Users\me\Downloads\setup.exe"));
        assert!(!same(r"\\server\share\a.exe", r"C:\server\share\a.exe"));
        // Не латиница: регистр не сравниваем, лучше промахнуться.
        assert!(!same(r"C:\Загрузки\a.exe", r"C:\загрузки\a.exe"));
    }
}
