# Политика конфиденциальности Axiom

Коротко: страницы, история, закладки, пароли и куки хранятся только на вашем компьютере. Сам Axiom отправляет совсем немного, и всё это можно выключить в настройках («Система», подсказки поиска — «Поиск и ИИ», списки фильтров рекламы — «Безопасность»). Об этом же говорит приветствие при первом запуске.

_English version below._

## Что Axiom отправляет сам

**Статистика использования** — на сервер разработчика (`179-254-172-240.sslip.io`).
- Когда: раз в час, пока Axiom открыт, и при запуске.
- Что: версия Axiom (у бета-версии — с номером сборки, например `0.6.3-beta.190`), система (Windows или Linux) и несколько отметок «да/нет»: новая установка; первый запуск за день, неделю, месяц; только что обновился; первый запуск этой версии сегодня; переносили ли данные из другого браузера (один раз, без названия браузера и без того, что перенесено); отметка «в счёт часа», по которой видно, сколько браузеров открыто; если включены бета-версии — «бетатестер: первый запуск за день, неделю, месяц», «включил бету» и, когда её выключат, «выключил бету» (по ним видно, сколько людей в бете).
- Чего нет: номера браузера или иного идентификатора, адресов, истории, имени пользователя. По этим данным нельзя узнать конкретного человека.
- Выключить: «Статистика использования». Тогда фоном на сервер разработчика не уходит ничего, в том числе вопрос об ответах на старые сообщения (см. ниже). Ответы на сообщения, которые вы отправили сами, приходят и при выключенной статистике.

**Отчёты об ошибках** — на сервер разработчика.
- Когда: только если Axiom вылетел или упал процесс страницы, при следующем запуске.
- Что: что сломалось и где (сообщение, место в коде, стек), конец журнала `axiom.log`, версия и система. На Linux, если вылет принял systemd-coredump, — ещё имя упавшего процесса Axiom или его движка, сигнал и стек (без командной строки и дампа памяти). Адреса страниц, пути с именем пользователя, почта и токены вычищаются ещё до записи отчёта на диск.
- Выключить: «Отправлять отчёты об ошибках». Тогда отчёты удаляются, никуда не уходя.

**Проверка обновлений** — на GitHub (`github.com`), у бета-тестеров — ещё и на сервер разработчика.
- Когда: раз в 6 часов, у бета-тестеров — раз в полчаса.
- Что: обычный запрос страницы последнего выпуска; в заголовке `User-Agent` — версия Axiom. Обновление скачивается только после нажатия «Обновить». У бета-тестеров (их заявку одобрили) номер беты и сама бета запрашиваются с сервера разработчика вместе со случайным ключом заявки — по нему сервер отдаёт бету только своим.
- Бета-сборка, у которой нет одобренной заявки (бета была открытой или доступ отозвали), сама скачивает последний выпуск с GitHub и возвращается на него. Тем, кто был в открытой бете, перед этим окошко предлагает оставить ник в Telegram для группы бета-тестеров (см. ниже).
- Выключить: «Проверять автоматически».

**Подсказки поиска** — в выбранную поисковую систему (по умолчанию DuckDuckGo): `duckduckgo.com/ac`, `www.google.com/complete/search`, `suggest.yandex.ru`, `www.bing.com/osjson.aspx`, `search.brave.com/api/suggest`, `www.startpage.com/osuggestions` или `ac.ecosia.org`.
- Когда: пока вы набираете текст в адресной строке или в поиске новой вкладки, ещё до Enter.
- Что: набранный текст (до 120 знаков) и та же строка браузера (`User-Agent`), что у вкладок. Куки не отправляются. Похожее на адрес сайта (`example.com/…`) не отправляется вовсе; со своим адресом поиска подсказок нет.
- Выключить: «Настройки → Поиск и ИИ → Подсказки поисковой системы». Ваши прошлые запросы из истории подсказываются без сети и при выключенных подсказках.

**Списки фильтров рекламы** — с сервера списков EasyList (`easylist-downloads.adblockplus.org`, запасной адрес для EasyList — `easylist.to`).
- Когда: раз в 4 дня (первая проверка — через 20 секунд после запуска), не вышло — через час. И по кнопке «Проверить» в «Настройки → Безопасность».
- Что: обычные запросы файлов `easylist.txt` и `advblock.txt` (RuAdList); в заголовке `User-Agent` — версия Axiom, в `If-Modified-Since` — когда скачан ваш прежний список, чтобы неизменный не качался заново. О вас, о вкладках и об открытых сайтах ничего не уходит: какие запросы блокировать, Axiom решает сам, у себя.
- Выключить: «Настройки → Безопасность → Обновлять списки фильтров». Тогда блокировка работает по спискам, встроенным в Axiom (они обновляются вместе с ним). Сама блокировка рекламы — там же, «Блокировать рекламу»; она ничего не отправляет.

**Ответы на «Сообщить о проблеме»** — на сервер разработчика.
- Когда: только если вы отправляли сообщение, раз в 20 минут в течение месяца после отправки.
- Что: случайный ключ вашего сообщения. С браузером и статистикой он не связан.
- Если Axiom обновился с версии, где ключей ещё не было, он спрашивает и об ответах на старые сообщения. В этом запросе ваших данных нет: сервер присылает проверочные хэши, сверка идёт на вашем компьютере, и только при совпадении браузер отправляет строку своего журнала, которая уже была в том сообщении.

**Заявка на бета-тест** — на сервер разработчика.
- Когда: только если вы подали заявку («Настройки → Система → Бета-тест») или оставили ник в приглашении для бывших бета-тестеров. Пока заявка ждёт решения, Axiom раз в минуту спрашивает, что решили.
- Что: случайный ключ заявки (с браузером и статистикой он не связан), что вы написали (как связаться — ник в Telegram или почта, — и пару слов о себе), версия Axiom и система. На сервере ключ хранится только хэшем, а контакт видит только разработчик.

## Что уходит только по вашему действию

- **«Сообщить о проблеме»** — ваш текст, по желанию журнал и файлы. У фото и видео место съёмки и данные камеры вырезаются до отправки.
- **Перевод страниц** — текст страницы уходит в Google Переводчик (`translate.googleapis.com`), когда вы нажали «Перевести» или включили автоперевод для языка. Язык страницы Axiom определяет сам, ничего не отправляя. [Политика Google](https://policies.google.com/privacy).
- **Поиск из адресной строки** — в выбранную поисковую систему (по умолчанию DuckDuckGo). Пока включён «Двойной поиск», запрос уходит ещё и в Google AI Mode в панели ИИ.
- **Сайты, которые вы открываете**, — как в любом браузере.
- **Плитки новой вкладки** — значок каждой плитки (`/favicon.ico`) запрашивается у самого сайта, пока открыта новая вкладка: у сайтов из вашей истории и у тех, что вы закрепили или добавили плиткой «+». Убрали или открепили плитку — её значок больше не запрашивается.
- **Прокси WARP** (щит на панели) — только после того, как вы нажали «Включить WARP» и приняли условия Cloudflare:
  - один раз Axiom скачивает [usque](https://github.com/Diniboy1123/usque) 4.2.1 — открытый клиент WARP — с GitHub, сверяет его SHA-256 и регистрирует бесплатный аккаунт WARP у Cloudflare (`api.cloudflareclient.com`); ключи аккаунта лежат в профиле, в `warp/config.json`, и никуда больше не уходят;
  - для обхода DPI без zapret Axiom скачивает [ByeDPI/ciadpi](https://github.com/hufrea/byedpi) 0.17.3 (MIT) с GitHub и сверяет SHA-256. Он запускается только при включённом WARP, слушает `127.0.0.1` и сам наружу ничего не шлёт; [лицензия](LICENSES/byedpi.txt). Если GitHub напрямую не открывается, тот же запрос повторяется через ciadpi или через релей Axiom на `127.0.0.1` — адреса те же, меняется только то, как нарезаны пакеты. Перед регистрацией Axiom одновременно открывает `https://api.cloudflareclient.com/` напрямую и каждым способом обхода (пустой запрос без данных о вас) и регистрируется тем, который ответил;
  - каждый раз, когда WARP подключился, Axiom скачивает через туннель 256 КБ с `speed.cloudflare.com` (это тот же Cloudflare), чтобы убедиться, что данные действительно идут; если нет — пробует другой способ обхода DPI;
  - «Скопировать журнал WARP» в окошке щита кладёт в буфер обмена только строки журнала о WARP (без адресов страниц и личного, как в отчёте) — никуда сам не отправляет;
  - пока прокси включён, весь трафик вкладок и панели ИИ, кроме локальной сети, идёт через Cloudflare WARP: сайты видят адрес Cloudflare, а Cloudflare — к каким сайтам вы подключаетесь ([условия](https://www.cloudflare.com/application/terms/), [политика](https://www.cloudflare.com/application/privacypolicy/));
  - вместо WARP можно выбрать свой прокси («Настройки → Прокси»): тогда трафик вкладок идёт через указанный вами сервер, а в Cloudflare не уходит ничего;
  - сайты из «Настройки → Прокси → Сайты напрямую» идут мимо WARP/прокси: они и их DNS видят ваш реальный IP и системный резолвер; это ваш выбор для сайтов, которые не работают через VPN;
  - выключили — usque остановлен и в Cloudflare фоном ничего не уходит. Вкладки при этом идут напрямую через собственный релей Axiom на `127.0.0.1` (чтобы кнопка срабатывала без перезапуска), а сам релей наружу ничего не шлёт.
- **Установка WebView2** (Windows) — если в системе нет WebView2, Axiom спрашивает, установить ли его, и после «Да» скачивает установщик с сайта Microsoft (`go.microsoft.com`) и запускает его. Не установился — предлагает полный установщик (около 290 МБ, тоже с `go.microsoft.com`) и качает его только после второго «Да»; строки об ошибках из журнала установщика Microsoft (`MicrosoftEdgeUpdate.log`) Axiom переписывает в свой журнал `axiom.log`, и с отчётом о том, что Axiom не запустился, они уходят разработчику.

## Расширения Chrome

Chrome Web Store открывается по вашей кнопке в настройках. При нажатии «Установить в Axiom» запрос на скачивание подписанного пакета идёт к Google. Google получает IP-адрес, идентификатор расширения и версию движка. Загрузка пакета завершается до показа диалога установки. Axiom хранит установленные файлы в профиле. Установка из локальной папки не требует скачивания. Код расширения работает в профиле вкладок и может получать доступ к страницам, локальному хранилищу расширения и сети в пределах своих разрешений. Расширение можно выключить или удалить в «Настройки → Расширения».

## Расширения Firefox

Магазин Firefox (`addons.mozilla.org`) открывается по вашей кнопке в настройках. При нажатии «Установить в Axiom» на странице расширения Axiom делает два запроса к Mozilla, и только тогда: спрашивает у API магазина (`addons.mozilla.org/api/v5/addons/addon/…`) адрес файла текущей версии и его SHA-256, затем скачивает этот файл `.xpi` с `addons.mozilla.org` и сверяет его с хешем. Mozilla получает IP-адрес, название расширения из адреса страницы и версию Axiom (в `User-Agent`). Загрузка завершается до показа диалога установки; файлы расширения Axiom хранит в профиле. Сам Axiom обновления расширений у Mozilla не спрашивает, а адрес обновлений из пакета (`update_url`) убирает. Код расширения работает так же, как у расширений Chrome: в профиле вкладок, с доступом к страницам, своему хранилищу и сети в пределах своих разрешений. Выключить или удалить — в «Настройки → Расширения».

## Движок страниц

На Windows страницы показывает Microsoft Edge WebView2, на Linux — WebKitGTK. Проверка адресов и файлов SmartScreen в движке выключена. Что WebView2 сам отправляет в Microsoft, определяют настройки диагностических данных Windows и [заявление Microsoft о конфиденциальности](https://privacy.microsoft.com/privacystatement).

## Что хранит сервер разработчика

- Статистика — только счётчики по дням, версиям и системам; отметки за последние 48 часов лежат по 10-минутным промежуткам.
- IP-адрес на диск не записывается. Сервер держит его в памяти недолго и только затем, чтобы ограничивать частоту запросов.
- Отчёты и сообщения хранятся 90 дней и не больше 2000 штук. Файлам из «Сообщить о проблеме» отведено 2 ГБ, самые старые удаляются первыми.
- Заявки на бета-тест — пока разработчик их не удалит: ключ — хэшем, контакт и пара слов о себе — как вы их написали, когда браузер последний раз спрашивал о заявке.
- Код сервера открыт: [`server/stats.py`](server/stats.py).

Вопросы — в [Issues](https://github.com/mylifeitsbest/axiom/issues).

---

# Axiom privacy policy (English)

Pages, history, bookmarks, passwords and cookies stay on your computer. Axiom itself sends very little, and every item below can be turned off in Settings (System; search suggestions in Search and AI; ad filter lists in Security). The first-run welcome screen shows the same list with the switches.

**Sent automatically:**
- **Usage statistics** to the developer's server (`179-254-172-240.sslip.io`), hourly while Axiom is open and at start: Axiom version, OS (Windows or Linux) and a few yes/no flags (new install; first run today, this week, this month; just updated; first run of this version today; data imported from another browser, once, without the browser's name or the data; an "hourly" flag used to count open browsers; with beta versions on: beta tester's first run today, this week, this month, "joined the beta" and, once beta is turned off, "left the beta", used to count beta testers). No identifier, URLs, history or user name. Switch: «Статистика использования» (usage statistics). When it is off, nothing goes to the developer's server in the background except checks for replies to messages you sent yourself.
- **Crash reports** to the developer's server, only after a crash: error message, code location, stack trace, the tail of `axiom.log`, version and OS; on Linux, if systemd-coredump caught the crash, also the name of the crashed Axiom or engine process, the signal and its stack (no command line, no memory dump). URLs, user-name paths, e-mail addresses and tokens are removed before the report is written to disk. Switch: «Отправлять отчёты об ошибках» (send crash reports); when off, reports are deleted unsent.
- **Search suggestions** to the chosen search engine (DuckDuckGo by default) while you type in the address bar or the new-tab search, before you press Enter: the typed text (up to 120 characters) and the same `User-Agent` as the tabs, no cookies. Input that looks like a site address is never sent; a custom search URL gets no suggestions. Switch: «Подсказки поисковой системы» in Settings → Search and AI. Your own past searches from history are suggested offline either way.
- **Update checks** to GitHub, every 6 hours (beta testers: every 30 minutes); the `User-Agent` header carries the Axiom version. Beta testers (approved application) also ask the developer's server for the latest beta, sending their application's random key, which the server needs to hand out beta builds. A beta build without an approved application downloads the latest release from GitHub and goes back to it; former testers of the open beta are first asked for a Telegram nick for the beta testers group. Switch: «Проверять автоматически» (check automatically).
- **Beta application** to the developer's server, only if you applied (Settings → System → Beta test) or left a Telegram nick in the invitation for former beta testers: a random application key (not linked to the browser or statistics; the server keeps only its hash), your contact and the few words you wrote, Axiom version and OS. While the application is pending, Axiom asks every 20 minutes what was decided.
- **Ad filter lists** from the EasyList list server (`easylist-downloads.adblockplus.org`, fallback for EasyList `easylist.to`), every 4 days (first check 20 seconds after start, retry in an hour on failure) and on «Проверить» in Settings → Security: plain downloads of `easylist.txt` and `advblock.txt` (RuAdList) with the Axiom version in `User-Agent` and `If-Modified-Since` so an unchanged list is not downloaded again. Nothing about you, your tabs or the sites you open is sent: Axiom decides what to block locally. Switch: «Обновлять списки фильтров» in Settings → Security; when off, the lists built into Axiom are used (they update with Axiom). Ad blocking itself («Блокировать рекламу») sends nothing.
- **Replies to "Report a problem"**: only if you sent a message, every 20 minutes for a month, using that message's random reply key, which is not linked to the browser or to the statistics.

**Sent only when you act:** "Report a problem" (your text, optionally the log and files, with photo and video location and camera data removed); installing WebView2 on Windows when it is missing (after you answer "Yes", the installer is downloaded from Microsoft, `go.microsoft.com`, and started; if it fails, Axiom offers the full installer, about 290 MB, also from `go.microsoft.com`, and downloads it only after a second "Yes"; error lines from Microsoft's installer log, `MicrosoftEdgeUpdate.log`, are copied into `axiom.log` and go to the developer with the report that Axiom could not start); page translation (page text goes to Google Translate when you click Translate or enable auto-translate for a language); address-bar search (to the chosen search engine, DuckDuckGo by default, plus Google AI Mode in the side panel while "double search" is on); the sites you open; new-tab tiles (each tile's icon, `/favicon.ico`, is requested from that site while a new tab is open: sites from your history and those you pinned or added with the + tile; a removed or unpinned tile's icon is no longer requested); the WARP proxy (the shield button in the toolbar), only after you press "Enable WARP" and accept Cloudflare's terms: once, Axiom downloads [usque](https://github.com/Diniboy1123/usque) 4.2.1, an open-source WARP client, from GitHub, checks its SHA-256 and registers a free WARP account with Cloudflare (`api.cloudflareclient.com`); the account keys stay in your profile (`warp/config.json`). For DPI bypass without zapret it also downloads [ByeDPI/ciadpi](https://github.com/hufrea/byedpi) 0.17.3 (MIT), checks its SHA-256, and runs it only while WARP is on; it listens on `127.0.0.1` and sends nothing by itself. If GitHub cannot be reached directly, the same request is retried through ciadpi or Axiom's relay on `127.0.0.1` (same addresses, only the packets are cut differently). Before registering, Axiom opens `https://api.cloudflareclient.com/` directly and through each bypass method at once (an empty request with nothing about you) and registers through whichever answered. Each time WARP connects, Axiom downloads 256 KB from `speed.cloudflare.com` through the tunnel to check that data really flows. "Copy WARP log" in the shield popup only puts WARP lines of the log (scrubbed like a report) on the clipboard. While the proxy is on, all traffic of tabs and the AI panel except the local network goes through Cloudflare WARP, so sites see a Cloudflare address and Cloudflare sees which sites you connect to ([terms](https://www.cloudflare.com/application/terms/), [privacy policy](https://www.cloudflare.com/application/privacypolicy/)). When it is off, usque is stopped and nothing goes to Cloudflare in the background; tabs then connect directly, still through Axiom's own relay on `127.0.0.1` (so the button works without a restart), which sends nothing anywhere by itself.

**Chrome extensions:** you can open the Chrome Web Store from Settings. Clicking Install in Axiom downloads a signed package from Google before showing the installation dialog. Google receives your IP address, the extension ID, and the engine version. Axiom keeps installed files in its profile. Extensions run in the tab profile and can access pages, extension storage, and the network within their permissions. You can disable or remove an extension in Settings → Extensions.

**Firefox extensions:** you can open the Firefox add-ons site (`addons.mozilla.org`) from Settings. Only when you click Install in Axiom on an extension page does Axiom make two requests to Mozilla: it asks the store API (`addons.mozilla.org/api/v5/addons/addon/…`) for the address and SHA-256 of the current version's file, then downloads that `.xpi` file from `addons.mozilla.org` and checks it against the hash. Mozilla receives your IP address, the extension name from the page address, and the Axiom version (in `User-Agent`). The download finishes before the installation dialog is shown; Axiom keeps the extension's files in its profile. Axiom does not check Mozilla for extension updates by itself and removes the package's own update address (`update_url`). The extension's code runs like a Chrome extension: in the tab profile, with access to pages, its own storage and the network within its permissions. You can disable or remove it in Settings → Extensions.

**Engine:** pages are rendered by Microsoft Edge WebView2 on Windows and WebKitGTK on Linux. SmartScreen URL and file checks are disabled in the engine. What WebView2 itself sends to Microsoft is governed by Windows diagnostic data settings and the [Microsoft Privacy Statement](https://privacy.microsoft.com/privacystatement).

**Server storage:** statistics are kept only as counters per day, version and OS (plus 10-minute slots for the last 48 hours). IP addresses are not written to disk; they are held briefly in memory for rate limiting only. Reports and messages are kept for 90 days, at most 2000 of them; attached files share a 2 GB quota, oldest deleted first. The server code is public: [`server/stats.py`](server/stats.py).
