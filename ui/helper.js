'use strict';
// Помощник в Настройках. Человек пишет обычными словами — «как убрать рекламу»,
// «сделай тёмную», «вкладки сбоку», — помощник отвечает фразой и показывает саму
// настройку: переключатель в ответе настоящий, щелчок по нему меняет настройку.
// Прямую просьбу («включи…», «убери…», «сделай…») он выполняет сам и даёт «Вернуть».
//
// Без нейросети и без сети: всё считается здесь, по тексту строк настроек
// (заголовок, пояснение, data-kw, варианты выбора) и словарю ниже. Новая строка
// настроек находится сама; словарь нужен только для слов, которых в настройках нет
// («кастомизировать», «тормозит», «адблок»), и для того, что важнее в ответе.

function createHelper(ax, h) {
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
  const { esc } = ax;
  const { sheet } = h;

  // ---------- слова ----------
  const norm = (s) => String(s || '').toLowerCase().replace(/ё/g, 'е');
  const split = (s) => norm(s).split(/[^a-zа-я0-9]+/).filter(Boolean);
  // Текст, набранный не в той раскладке: «ntvyfz ntvf» — «темная тема».
  const EN = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
  const RU = 'йцукенгшщзхъфывапролджэячсмитьбюе';
  const toRu = (s) => s.replace(/[a-z[\];',.`]/g, (c) => RU[EN.indexOf(c)] || c);
  const toEn = (s) => s.replace(/[а-я]/g, (c) => { const i = RU.indexOf(c); return i < 0 ? c : EN[i]; });

  // Окончания: «рекламу», «рекламы», «реклама» — одно слово «реклам».
  const ENDS = ['иями', 'ями', 'ами', 'иях', 'иям', 'ием', 'ией', 'ого', 'его', 'ому', 'ему', 'ыми', 'ими', 'ешь', 'ишь', 'ете', 'ите',
    'ает', 'яет', 'ует', 'ают', 'яют', 'уют', 'ать', 'ять', 'ить', 'еть', 'уть', 'ая', 'яя', 'ое', 'ее', 'ые', 'ие', 'ый', 'ий', 'ой', 'ую',
    'юю', 'ов', 'ев', 'ей', 'ам', 'ям', 'ах', 'ях', 'ом', 'ем', 'ть', 'ет', 'ит', 'ут', 'ют', 'ат', 'ят', 'а', 'я', 'о', 'е', 'ы', 'и', 'у', 'ю', 'ь', 'й'];
  function stem(w) {
    if (!/[а-я]/.test(w)) return w;
    if (w.length > 5 && /(ся|сь)$/.test(w)) w = w.slice(0, -2);
    for (const e of ENDS) if (w.endsWith(e) && w.length - e.length >= 3) return w.slice(0, -e.length);
    return w;
  }

  // Расстояние между словами с перестановкой соседних букв: «рекламма», «реклмаа».
  function dist(a, b, max) {
    if (Math.abs(a.length - b.length) > max) return max + 1;
    const d = [Array.from({ length: b.length + 1 }, (_, j) => j)];
    for (let i = 1; i <= a.length; i++) {
      d[i] = [i];
      let low = i;
      for (let j = 1; j <= b.length; j++) {
        let v = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
        if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) v = Math.min(v, d[i - 2][j - 2] + 1);
        d[i][j] = v;
        if (v < low) low = v;
      }
      if (low > max) return max + 1;
    }
    return d[a.length][b.length];
  }

  // Насколько слово запроса похоже на слово настройки: 1 — то же, 0 — непохоже.
  function like(q, w) {
    if (q === w) return 1;
    const n = Math.min(q.length, w.length);
    if (n < 4) return 0;
    if (w.startsWith(q) || q.startsWith(w)) return 0.9;
    let p = 0;
    while (p < n && q[p] === w[p]) p++;
    if (p >= 5 && p >= n * 0.7) return 0.8;
    if (n >= 5 && /[а-я]/.test(q) === /[а-я]/.test(w)) {
      const max = n >= 8 ? 2 : 1;
      if (dist(q, w, max) <= max) return 0.7;
    }
    return 0;
  }

  // Слова без смысла для поиска: обращения, связки, «браузер», «настройка».
  const STOP = new Set(('а и или но да нет ни в во на с со у к ко по о об обо от до за из изо для про при над под через как какой какая какое какие '
    + 'каким где куда когда зачем почему что чтобы чтоб это эта этот эти то та тот те там тут здесь вот ну же ли бы ж уж уже еще есть был была '
    + 'было быть будет мне меня мой моя мое мои мою моих я ты вы вас вам вами он она оно они его ее их им нам нас наш свой свою свои себе себя '
    + 'сам сама само все всех всем весь вся очень просто типа короче слушай пожалуйста плиз pls please подскажи подскажите скажи скажите '
    + 'помоги помогите объясни расскажи можно нельзя надо нужно хочу хотел хотела хотелось хотим хочется сделать настроить настройка настройки '
    + 'настроек настройку настройках поменять изменить сменить браузер браузера браузере браузеру axiom аксиом аксиоме братан братанчик брат '
    + 'бро братишка чувак друг дружище бот помощник ассистент так такой такая такое либо также тоже вообще кстати блин пж плз эй ок окей '
    + 'ладно хорошо давай давайте пусть сейчас теперь опять снова всегда никогда чуть немного раз мой моего штуку штука штуки функцию функция '
    + 'функции опцию опция опции день вечер утро').split(' '));
  // Ответы без поиска.
  const GREET = /^(привет|приветик|приветствую|здравствуй|здравствуйте|здорово|хай|хеллоу|hello|hi|hey|добрый|доброе|салют|ку|йо|хелоу)$/;
  const THANKS = /^(спасибо|спс|пасиб|пасибо|спасибки|благодарю|thanks|thx|мерси|круто|супер|класс|отлично|понял|поняла|ясно|понятно)$/;
  const HELP = /^(помощь|help|умеешь|можешь|кто|ты|что)$/;

  // Глаголы просьбы. Слово «включи…», «убери…» — не про то, что искать, а что сделать.
  const VERBS = [
    ['on', ['включ', 'вруб', 'активир', 'enable']],
    ['off', ['выключ', 'выкл', 'отключ', 'выруб', 'деактив', 'disable']],
    ['hide', ['убер', 'убра', 'убир', 'скро', 'скры', 'спряч', 'прятат', 'мешает', 'мешают', 'беси', 'беся', 'надоел', 'достал', 'раздраж', 'задолб', 'избав']],
    ['show', ['добав', 'верн', 'появ', 'показыв']],
    ['set', ['сдела', 'сдело', 'постав', 'переключ', 'смени', 'помен', 'измени', 'выбер', 'хоч', 'нужн', 'перенес', 'перемест', 'передвин', 'перетащ']],
    ['open', ['откро', 'откры', 'запуст', 'покаж']],
  ];
  // «Блокировать» — и слово настройки, и просьба: остаётся в запросе.
  const BLOCK = ['блокир', 'заблок', 'запрет', 'запрещ'];
  // «Не показывай», «не отправляй»: выключить то, что показывает или отправляет.
  const NEG_HIDE = ['показ', 'присыл', 'отправл', 'отправ', 'провер', 'спраш', 'предлаг', 'предложи', 'сохраня', 'собира'];
  function verbOf(w) {
    if (w === 'вкл' || w === 'on') return 'on';
    if (w === 'off') return 'off';
    if (w === 'без') return 'hide';
    for (const [k, list] of VERBS) if (list.some((p) => w.startsWith(p))) return k;
    if (BLOCK.some((p) => w.startsWith(p))) return 'block';
    return null;
  }

  // Разговорные слова и то, что под ними понимают в настройках.
  const SYN = [
    ['кастомиз', 'внешний вид оформление раскладка'], ['персонализ', 'внешний вид'], ['дизайн', 'внешний вид'], ['оформлен', 'внешний вид'],
    ['красив', 'внешний вид тема'], ['украс', 'внешний вид тема'], ['скин', 'тема'], ['стиль', 'внешний вид тема'], ['интерфейс', 'внешний вид раскладка'],
    ['дарк', 'темный'], ['dark', 'темный'], ['черн', 'темный'], ['ночн', 'темный'], ['мрачн', 'темный'],
    ['лайт', 'светлый'], ['light', 'светлый'], ['бел', 'светлый'], ['дневн', 'светлый'],
    ['адблок', 'реклама'], ['adblock', 'реклама'], ['ublock', 'реклама'], ['баннер', 'реклама'], ['попап', 'реклама'], ['рекламщ', 'реклама'],
    ['впн', 'warp прокси'], ['vpn', 'warp прокси'], ['варп', 'warp'], ['ютуб', 'youtube warp'], ['youtube', 'warp'], ['дискорд', 'warp'],
    ['обход', 'warp прокси'], ['заблокирован', 'warp прокси'], ['блокировк', 'warp реклама'],
    ['тормоз', 'память диспетчер'], ['лаг', 'память диспетчер'], ['жрет', 'память'], ['жрут', 'память'], ['оператив', 'память'], ['озу', 'память'],
    ['ram', 'память'], ['медлен', 'память'], ['виснет', 'память диспетчер'], ['висит', 'память диспетчер'], ['грузит', 'диспетчер процессор'],
    ['плагин', 'расширения'], ['аддон', 'расширения'], ['addon', 'расширения'], ['extension', 'расширения'], ['дополнен', 'расширения'],
    ['хоткей', 'клавиши'], ['шорткат', 'клавиши'], ['горяч', 'клавиши'], ['сочетан', 'клавиши'], ['клавиатур', 'клавиши'],
    ['гугл', 'google'], ['яндекс', 'yandex'], ['дакдак', 'duckduckgo'], ['утк', 'duckduckgo'], ['бинг', 'bing'],
    ['хром', 'chrome'], ['эдж', 'edge'], ['фаерфокс', 'firefox'], ['файрфокс', 'firefox'], ['мозил', 'firefox'], ['лис', 'firefox'],
    ['вертикал', 'сбоку'], ['слев', 'сбоку'], ['боков', 'сбоку'], ['сбок', 'сбоку'],
    ['вниз', 'снизу'], ['внизу', 'снизу'], ['вверх', 'сверху'], ['наверх', 'сверху'],
    ['обои', 'фон картинка'], ['wallpaper', 'фон картинка'], ['картин', 'фон картинка'], ['фотк', 'картинка фон'], ['фото', 'картинка фон'],
    ['букв', 'текст шрифт'], ['мелк', 'размер текста'], ['крупн', 'размер текста'], ['побольш', 'размер больше'], ['поменьш', 'размер меньше'],
    ['нейрос', 'ии'], ['нейронк', 'ии'], ['ai', 'ии'], ['искусствен', 'ии'], ['чатгпт', 'ии'], ['gpt', 'ии'], ['джемини', 'ии'],
    ['импорт', 'перенести'], ['переех', 'перенести'], ['перенос', 'перенести'],
    ['слеж', 'метки слежки статистика'], ['телеметр', 'статистика'], ['апдейт', 'обновления'],
    ['пуш', 'уведомления'], ['микро', 'микрофон'], ['вебк', 'камера'], ['геолок', 'местоположение'], ['локац', 'местоположение'], ['геопоз', 'местоположение'],
    ['челк', 'островок'], ['юзерагент', 'user agent'], ['useragent', 'user agent'],
    ['прозрачн', 'прозрачность стекло'], ['остры', 'скругления углы'], ['блюр', 'размытие'], ['тени', 'объем'], ['стрелк', 'кнопки навигации назад вперед'],
    ['дефолт', 'по умолчанию'], ['основн', 'по умолчанию'], ['бет', 'бета'], ['beta', 'бета'],
    ['баг', 'сообщить о проблеме'], ['глюч', 'сообщить о проблеме'], ['слома', 'сообщить о проблеме'], ['донат', 'поддержать автора'],
    ['английск', 'перевод язык'], ['иностран', 'перевод язык'], ['переводчик', 'перевод'],
    ['анимашк', 'анимаций'], ['плавн', 'анимаций'], ['спящ', 'усыплять сон'], ['засып', 'усыплять сон'],
    ['пароль', 'пароли входы мастер контейнер'], ['менеджер', 'пароли'], ['кук', 'данные'], ['кеш', 'данные'],
    ['mode', 'режим'], ['theme', 'тема'], ['tab', 'вкладки'], ['font', 'шрифт'], ['ads', 'реклама'], ['search', 'поиск'], ['translat', 'перевод'],
    ['histor', 'история'], ['bookmark', 'закладки'], ['download', 'загрузки'], ['shortcut', 'клавиши'], ['hotkey', 'клавиши'], ['memory', 'память'],
  ];

  // Слова разделов (и какие разделы показывать на общий вопрос).
  const SEC_WORDS = {
    look: 'внешний вид кастомизация кастомизировать персонализация оформление дизайн красиво стиль тема темы скин цвет цвета обои фон шрифт интерфейс',
    layout: 'раскладка расположение вкладки панель кнопки компактно порядок кастомизация кастомизировать персонализация интерфейс',
    search: 'поиск поисковик ии нейросеть искусственный интеллект',
    translate: 'перевод переводчик язык английский',
    memory: 'память оперативка тормозит лагает нагрузка сон спящие',
    passwords: 'пароли пароль входы логины мастер менеджер хранилище контейнеры автозаполнение генератор шифрование',
    data: 'данные импорт перенести история закладки загрузки приватность',
    extensions: 'расширения плагины аддоны магазин',
    proxy: 'warp прокси proxy socks впн vpn обход блокировок cloudflare',
    security: 'безопасность реклама блокировщик разрешения микрофон камера местоположение уведомления',
    system: 'система обновления версия установка по умолчанию бета ошибка проблема статистика разработчик',
    keys: 'клавиши горячие сочетания хоткеи шорткаты клавиатура',
  };

  // Что добавить к строкам настроек: слова, которых в них нет, вес в споре
  // и подсказка после ответа. Ключ — то, чем строка управляет (data-key, data-bkey…).
  const HINTS = {
    'key:mode': { w: 'тема темная светлая ночная дневная черная белая', pri: 2, t: 'Режим' },
    preset: { w: 'тема темы оформление пресет готовые', pri: 1 },
    layout: { w: 'вкладки сбоку слева вертикальные боковые строка компактно раскладка расположение', pri: 2 },
    'key:barPos': { w: 'панель снизу внизу сверху вверху адресная строка вкладки', pri: 1, t: 'Панель' },
    'key:accent': { w: 'акцент цвет кнопок выделения основной' },
    'key:hue': { w: 'оттенок цвет фона' },
    'key:oled': { w: 'oled амолед черный чистый' },
    'bkey:force_dark': { w: 'темные сайты затемнить dark reader ночной для сайтов' },
    'key:font': { w: 'шрифт буквы гарнитура' },
    'key:fontSize': { w: 'размер текста шрифта крупнее мельче больше меньше мелкий крупный масштаб буквы' },
    // «Острые» — в словаре (SYN): основа «остр» здесь — начало «островка», и по нему
    // находились скругления.
    'key:radius': { w: 'скругления углы закругленные круглые квадратные' },
    'key:gap': { w: 'отступы поля рамка края' },
    'key:showNav': { w: 'кнопки назад вперед обновить стрелки навигации' },
    'key:showAiBtn': { w: 'кнопка ии нейросеть' },
    'key:bookmarksBar': { w: 'панель закладок закладки избранное', pri: 1 },
    // «Убери островок» — сам островок, а не строки «Видео в островке» и прочие под ним.
    'key:island': { w: 'островок челка вырез', pri: 2 },
    'key:fullUrl': { w: 'полный адрес ссылка домен' },
    'key:speed': { w: 'анимации анимация плавность скорость движение эффекты' },
    'key:bgKind': { w: 'фон обои картинка градиент', pri: 1 },
    engine: { w: 'поисковик поисковая система поиск по умолчанию', pri: 2, t: 'Поисковая система' },
    'bkey:search_suggest': { w: 'подсказки автодополнение' },
    'bkey:helper_ai': { w: 'ии помощник агент нейросеть сеть сервер', pri: 1 },
    'bkey:adblock': {
      w: 'реклама рекламу блокировщик баннеры', pri: 2,
      tip: 'Если на каком-то сайте реклама всё равно есть — проверьте, нет ли его в «Не блокировать на сайтах», и обновите списки фильтров.',
    },
    'bkey:strip_tracking': { w: 'метки слежки трекинг' },
    'act:tasks': { w: 'диспетчер задач тормозит память процессор нагрузка', pri: 1 },
    'act:history': { w: 'история посещений', pri: 1 },
    'act:downloads': { w: 'загрузки скачанные файлы', pri: 1 },
    'bkey:live_tabs': { w: 'память оперативка вкладки лимит фоновые' },
    'bkey:sleep_minutes': { w: 'сон усыплять спящие засыпают таймер' },
    'bkey:newtab_frequent': { w: 'частые сайты плитки новая вкладка экспресс панель' },
    'bkey:check_updates': { w: 'обновления автообновление' },
    'bkey:usage_stats': { w: 'статистика телеметрия' },
    'bkey:crash_reports': { w: 'отчеты ошибки вылеты' },
    import: { w: 'импорт перенести переехать закладки chrome edge firefox yandex opera brave vivaldi', pri: 1 },
    'id:pxSwitch': { w: 'warp варп впн vpn включить прокси', pri: 2, t: 'WARP' },
    about: { w: 'версия о программе поддержать автора донат' },
    'tr:offer': { w: 'перевод переводчик перевести страницу язык предлагать', pri: 1 },
    'tr:to': { w: 'язык перевода переводить' },
  };
  // Кнопки, которые помощник нажимает сам на «открой…».
  const OPENERS = new Set(['tasks', 'history', 'downloads', 'privacy', 'notes']);

  // ---------- запрос ----------
  function known(w) {
    return STOP.has(w) || !!verbOf(w) || GREET.test(w) || THANKS.test(w) || SYN.some(([k]) => w.startsWith(k)) || vocab().has(stem(w));
  }
  let vocabCache = null;
  function vocab() {
    if (!vocabCache) {
      vocabCache = new Set();
      for (const d of collect()) for (const [b] of d.fields) for (const w of b) vocabCache.add(w);
    }
    return vocabCache;
  }

  function parse(raw) {
    let text = norm(raw).trim();
    let swapped = '';
    if (!/[а-я]/.test(text) && /[a-z]/.test(text)) {
      const ru = toRu(text);
      const count = (s) => split(s).filter(known).length;
      if (count(ru) > count(text)) { swapped = ru; text = ru; }
    }
    const ws = split(text);
    const kinds = new Set();
    const content = [];
    let greet = false, thanks = false, help = false;
    for (let i = 0; i < ws.length; i++) {
      const w = ws[i];
      if (w === 'не') {
        const nx = ws[i + 1];
        if (nx && NEG_HIDE.some((p) => nx.startsWith(p))) { kinds.add('hide'); i++; } else if (nx) kinds.add('neg');
        continue;
      }
      if (GREET.test(w)) { greet = true; continue; }
      if (THANKS.test(w)) { thanks = true; continue; }
      if (HELP.test(w)) { help = true; continue; }
      const k = verbOf(w);
      if (k) { kinds.add(k); if (k !== 'block') continue; }
      if (STOP.has(w)) continue;
      content.push(w);
    }
    const intent = kinds.has('neg') ? null : kinds.has('on') ? 'on' : kinds.has('off') ? 'off' : kinds.has('hide') ? 'hide'
      : kinds.has('show') ? 'show' : kinds.has('block') ? 'hide' : kinds.has('set') ? 'set' : null;
    const open = kinds.has('open') && !ws.includes('как') && !ws.includes('где');
    const toks = content.map((w) => {
      const alts = [{ s: stem(w), f: 1 }];
      for (const [k, to] of SYN) if (w.startsWith(k)) for (const x of split(to)) if (!STOP.has(x)) alts.push({ s: stem(x), f: 0.85 });
      // Слово в другой раскладке посреди русской фразы: «включи цфкз».
      if (/^[a-z]+$/.test(w)) alts.push({ s: stem(toRu(w)), f: 0.8 });
      else if (/^[а-я]+$/.test(w) && w.length > 2) alts.push({ s: toEn(w), f: 0.8 });
      return { w, alts };
    });
    return { toks, intent, open, swapped, greet, thanks, help, verb: kinds.size > 0 };
  }

  // ---------- что есть в настройках ----------
  const bag = (s) => [...new Set(split(s).filter((w) => !STOP.has(w)).map(stem))];
  const ITEMS = '.srow, .krow, .about, .presets, .lcards, .imp-card';
  // Списки сайтов, расширений и браузеров — это данные, а не настройки.
  const SKIP = '.ns-list, .bug-box, .msgs, #pmSites, #trAlways, #impList, #extItems, .pm-empty, .pm-findrow';
  const OPTS = '.seg[data-key] button[data-v], .seg button[data-px], .chip[data-engine], .chip[data-ua], .chip[data-ref], .lcard[data-layout-pick], .preset[data-preset]';

  function shown(el, stop) {
    for (let n = el; n && n !== stop; n = n.parentElement) if (n.hidden) return false;
    return true;
  }
  function keyOf(el) {
    if (el.classList.contains('presets')) return 'preset';
    if (el.classList.contains('lcards')) return 'layout';
    if (el.classList.contains('imp-card')) return 'import';
    if (el.classList.contains('about')) return 'about';
    const c = $('[data-key],[data-bkey],[data-tr],[data-order],[data-engine],[data-ua],[data-ref],[data-px],[data-act]', el);
    if (!c) { const own = $('input[id], button[id]', el); return own ? `id:${own.id}` : ''; }
    for (const a of ['key', 'bkey', 'tr', 'order', 'act']) if (c.dataset[a]) return `${a}:${c.dataset[a]}`;
    return c.dataset.engine ? 'engine' : c.dataset.ua ? 'ua' : c.dataset.ref ? 'ref' : 'px';
  }
  // Заголовок над карточкой: «Новая вкладка», «Панель ИИ» — тоже подсказка, о чём строка.
  function headOf(el) {
    const card = el.closest('.card') || el;
    const p = card.previousElementSibling;
    return p?.tagName === 'H4' ? p.textContent : '';
  }
  const optText = (o) => ($('.ln b, .pn', o) || o).textContent.trim();

  function docOf(el, s) {
    let title = '', note = '';
    if (el.classList.contains('krow')) { title = el.firstElementChild?.textContent || ''; note = el.lastElementChild?.textContent || ''; }
    else if (el.classList.contains('presets')) title = 'Готовые темы';
    else if (el.classList.contains('lcards')) title = 'Раскладка';
    else if (el.classList.contains('about')) { title = 'О программе'; note = el.textContent; }
    else if (el.classList.contains('imp-card')) { title = $('.hero-t b', el)?.textContent || ''; note = $('.hero-t small', el)?.textContent || ''; }
    else { title = $('.sl b', el)?.textContent || ''; note = $('.sl small', el)?.textContent || ''; }
    title = title.trim();
    if (!title) return null;
    const key = keyOf(el);
    const hint = HINTS[key] || {};
    const sel = $$('select option', el).map((o) => o.textContent).join(' ');
    return {
      kind: 'row', el, s, key, title: hint.t || title, tip: hint.tip || '', pri: hint.pri || 0,
      krow: el.classList.contains('krow'),
      fields: [[bag(title), 3], [bag(el.dataset.kw), 2], [bag(hint.w), 2.5], [bag(note), 1], [bag(headOf(el)), 1.5], [bag(sel), 2], [bag(s.title), 0.5]],
      options: $$(OPTS, el).map((o) => ({ el: o, text: optText(o), bag: bag(`${optText(o)} ${o.matches('.lcard') ? $('.ln small', o)?.textContent || '' : ''}`) })),
    };
  }

  function collect() {
    const docs = [];
    for (const s of h.sections) {
      if (s.id === 'helper') continue;
      const sec = $(`.ssec[data-sec="${s.id}"]`, sheet);
      if (!sec) continue;
      docs.push({ kind: 'sec', s, title: s.title, pri: 0, options: [], fields: [[bag(s.title), 3], [bag(s.desc), 1], [bag(SEC_WORDS[s.id]), 2.5]] });
      if (s.id === 'passwords') continue;
      for (const el of $$(ITEMS, sec)) {
        if (el.closest(SKIP) || !shown(el, sec)) continue;
        const d = docOf(el, s);
        if (d) docs.push(d);
      }
    }
    return docs;
  }

  function bestIn(t, b) {
    let best = 0;
    for (const a of t.alts) for (const w of b) {
      const m = like(a.s, w) * a.f;
      if (m > best) { best = m; if (best === 1) return 1; }
    }
    return best;
  }

  function score(d, q) {
    let sum = 0, hits = 0, strong = false;
    const per = new Map();
    for (const t of q.toks) {
      let best = 0;
      for (const [b, w] of d.fields) {
        const m = bestIn(t, b);
        if (m * w > best) best = m * w;
        if (w >= 2 && m >= 0.9) strong = true;
      }
      for (const o of d.options) {
        const m = bestIn(t, o.bag);
        if (m >= 0.7) { per.set(o, (per.get(o) || 0) + m); if (m * 2.5 > best) best = m * 2.5; }
      }
      if (best >= 0.7) { sum += best; hits++; }
    }
    if (!hits) return { v: 0 };
    // Вариант выбора, о котором просят: «тёмную» — «Тёмный». Слово есть у всех — не выбор.
    let pick = null, ps = 0, ties = 0;
    for (const [o, v] of per) { if (v > ps) { pick = o; ps = v; ties = 0; } else if (v === ps) ties++; }
    if (ties) pick = null;
    const cover = hits / q.toks.length;
    let v = sum * (0.4 + 0.6 * cover);
    if (sum >= 2 && strong) v += d.pri * 0.5;
    if (pick && q.intent && !needsMore(pick.el)) v += 1.5;
    return { v, pick, cover };
  }

  // Строка подходит к запросу из поля «Найти настройку»: каждое слово есть в ней.
  let fitRaw = null, fitQ = null;
  function fits(el, raw) {
    if (fitRaw !== raw) { fitRaw = raw; fitQ = parse(raw); }
    if (!fitQ.toks.length) return false;
    const sec = el.closest('.ssec');
    const s = h.sections.find((x) => x.id === sec?.dataset.sec);
    const d = s && docOf(el, s);
    if (!d) return false;
    return fitQ.toks.every((t) => d.fields.some(([b, w]) => w >= 1 && bestIn(t, b) >= 0.7) || d.options.some((o) => bestIn(t, o.bag) >= 0.7));
  }

  // ---------- ответ ----------
  function think(raw, at) {
    vocabCache = null;
    const q = parse(raw);
    const pre = q.swapped ? `Читаю как «${q.swapped}». ` : '';
    if (!q.toks.length) {
      if (q.thanks) return { text: 'Пожалуйста! Если нужно что-то ещё — спрашивайте.' };
      if (q.help) return { text: HELLO, examples: true };
      if (q.greet) return { text: 'Привет! Напишите, что хотите поменять, — найду и покажу.', examples: true };
      if (q.verb) return { text: 'А что именно? Например: «включи подсказки», «убери кнопки навигации», «сделай панель снизу».' };
      return lost(pre);
    }
    const scored = collect().map((d) => ({ d, ...score(d, q) })).filter((x) => x.v >= 1.8).sort((a, b) => b.v - a.v);
    if (!scored.length) return lost(pre);
    const rows = scored.filter((x) => x.d.kind === 'row');
    const secs = scored.filter((x) => x.d.kind === 'sec');
    const top = rows[0];
    const topSec = secs[0];
    const hi = q.greet ? 'Привет! ' : '';
    // Общий вопрос («как кастомизировать браузер») — разделы.
    if (!top || (topSec && topSec.v >= top.v)) {
      const list = secs.filter((x) => x.v >= topSec.v * 0.7).slice(0, 3).map((x) => x.d.s);
      return { text: `${hi}${pre}${list.length > 1 ? 'Это настраивается здесь:' : `Это в разделе «${list[0].title}»:`}`, secs: list };
    }
    const list = rows.filter((x) => x.v >= top.v * 0.6).slice(0, 3);
    const clear = list.length === 1 || top.v >= rows[1].v + 1;
    // Просьба и понятно, о чём, — делаем сами.
    if ((q.intent || q.open) && clear && top.cover >= 0.5) {
      const done = act(top, q, at);
      if (done) return { ...done, text: `${hi}${pre}${done.text}`, rows: [top.d] };
    }
    const out = { text: `${hi}${pre}${list.length > 1 ? 'Вот что подходит:' : 'Это здесь:'}`, rows: list.map((x) => x.d) };
    if (list.length === 1 && top.pick && !q.intent) {
      out.text = `${hi}${pre}${top.pick.el.classList.contains('on') ? `Это здесь — сейчас уже «${top.pick.text}».` : `Это здесь — нажмите «${top.pick.text}».`}`;
    }
    if (list.length === 1 && top.d.tip) out.text += ` ${top.d.tip}`;
    // Мало строк, а раздел подходит почти так же — его тоже.
    if (list.length < 3 && topSec && topSec.v >= top.v * 0.8 && !list.some((x) => x.d.s.id === topSec.d.s.id)) out.secs = [topSec.d.s];
    return out;
  }

  const HELLO = 'Спросите про настройки своими словами — найду нужную и покажу прямо здесь. А простое поменяю сразу: «включи…», «убери…», «сделай…».';
  const HELLO_AI = 'Напишите, что сделать, — открою сайт, переключу или закрою вкладки, найду и поменяю настройку. Отвечает ИИ: вопрос уходит на сервер помощника, выключить — в «Поиск и ИИ».';
  function lost(pre) {
    return { text: `${pre}Не получилось понять, о чём это. Попробуйте другими словами — например, «тёмная тема», «вкладки сбоку» или «убрать рекламу». Или загляните в раздел:`, all: true, lost: true };
  }
  // Слова — почти название настройки или раздела («двойной поиск», «горячие клавиши»):
  // это помощнику, а не Google.
  function strong(raw) {
    vocabCache = null;
    const q = parse(String(raw || '').slice(0, 300));
    if (!q.toks.length || q.toks.length > 4) return false;
    return collect().some((d) => { const x = score(d, q); return x.v >= 3 && x.cover >= 0.75; });
  }

  // Выполнить просьбу: переключатель, вариант выбора или кнопку «Открыть».
  function act(x, q, at) {
    const d = x.d;
    if (x.pick && ['set', 'on', 'show'].includes(q.intent)) return pickOption(d, x.pick, at);
    const cb = $('input[type=checkbox]', d.el);
    if (cb && !cb.id && !cb.disabled && q.intent && !d.options.length) {
      // «Убери рекламу» — включить блокировку, «убери кнопки» — выключить кнопки.
      const blocker = /^(блокир|убира|запрещ|не )/.test(norm(d.title));
      const want = q.intent === 'on' || q.intent === 'set' ? true : q.intent === 'off' ? false : q.intent === 'hide' ? blocker : !blocker;
      const state = want ? 'включено' : 'выключено';
      if (cb.checked === want) return { text: `Уже ${state}: «${d.title}».${d.tip ? ` ${d.tip}` : ''}` };
      cb.click();
      return { text: `Готово — ${state}: «${d.title}».`, undo: () => { if (cb.checked === want) cb.click(); } };
    }
    if (q.open) {
      const b = $('button[data-act]', d.el);
      if (b && OPENERS.has(b.dataset.act)) {
        b.click();
        return { text: `Открываю: «${d.title}».` };
      }
    }
    return null;
  }
  // Вариант, который сам по себе ничего не решает: «Картинка» — нужен файл, «Свой» — адрес.
  const needsMore = (b) => b.dataset.v === 'image' || b.dataset.v === 'custom' || b.dataset.px
    || [b.dataset.engine, b.dataset.ua, b.dataset.ref].includes('custom');
  function pickOption(d, o, at) {
    const b = o.el;
    if (needsMore(b)) return null;
    if (b.classList.contains('on')) return { text: `Уже так: ${d.title} — «${o.text}».` };
    let undo = null;
    if (b.dataset.preset) {
      const A = ax.A;
      const was = { mode: A.mode, hue: A.hue, tint: A.tint, accent: A.accent, oled: A.oled, preset: A.preset };
      undo = () => { ax.swap(() => { Object.assign(ax.A, was); ax.applyAppearance(); }, at()); ax.saveSettings(); };
    } else {
      const cur = $$(':scope > .on', b.parentElement)[0];
      if (cur && !needsMore(cur)) undo = () => press(cur, at);
    }
    press(b, at);
    return { text: `Готово — ${d.title}: «${o.text}».`, undo };
  }
  // Щелчок по настоящей кнопке раздела. Смена темы расходится кругом от ответа (at).
  function press(b, at) {
    b.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, view: window, ...at() }));
  }

  // ---------- настройки для ИИ (ui/agent.js) ----------
  // Модель видит несколько подходящих к вопросу строк: короткая ссылка (s1, s2…),
  // название, что это за управление и какое значение сейчас. Меняет она их по ссылке —
  // тем же щелчком по настоящей строке, что и офлайн-команды, с «Вернуть».
  const refOfEl = new WeakMap();
  const elOfRef = new Map();
  function refOf(el) {
    let r = refOfEl.get(el);
    if (!r) { r = `s${elOfRef.size + 1}`; refOfEl.set(el, r); elOfRef.set(r, el); }
    return r;
  }
  function docByRef(ref) {
    const el = elOfRef.get(ref);
    const sec = el?.isConnected && el.closest('.ssec');
    const s = sec && h.sections.find((x) => x.id === sec.dataset.sec);
    return s ? docOf(el, s) : null;
  }
  // Чем управляет строка: переключатель, выбор из вариантов, число, открыть — или
  // только показать человеку (файл, адрес, сочетание клавиш).
  function controlOf(d) {
    if (d.krow) return { kind: 'show' };
    const cb = $('input[type=checkbox]', d.el);
    if (cb && !cb.disabled && !d.options.length) return { kind: 'switch', cb };
    const opts = d.options.filter((o) => !needsMore(o.el));
    if (opts.length) return { kind: 'choice', opts };
    const sel = $('select', d.el);
    if (sel && !sel.disabled) return { kind: 'select', sel };
    const rng = $('input[type=range]', d.el);
    if (rng && !rng.disabled) return { kind: 'number', rng };
    const b = $('button[data-act]', d.el);
    if (b && OPENERS.has(b.dataset.act)) return { kind: 'open', b };
    return { kind: 'show' };
  }
  function describe(d) {
    const c = controlOf(d);
    const o = { ref: refOf(d.el), title: d.title, section: d.s.title };
    const note = d.el.classList.contains('srow') ? ($('.sl small', d.el)?.textContent || '').trim() : '';
    if (note) o.note = note.length > 110 ? `${note.slice(0, 109)}…` : note;
    if (c.kind === 'switch') Object.assign(o, { kind: 'switch', value: c.cb.checked ? 'on' : 'off' });
    else if (c.kind === 'choice') Object.assign(o, { kind: 'choice', value: c.opts.find((x) => x.el.classList.contains('on'))?.text || '', options: c.opts.map((x) => x.text) });
    else if (c.kind === 'select') Object.assign(o, { kind: 'choice', value: c.sel.selectedOptions[0]?.textContent.trim() || '', options: $$('option', c.sel).map((x) => x.textContent.trim()) });
    else if (c.kind === 'number') Object.assign(o, { kind: 'number', value: +c.rng.value, min: +c.rng.min, max: +c.rng.max, step: +c.rng.step || 1 });
    else if (c.kind === 'open') Object.assign(o, { kind: 'choice', value: '', options: ['open'] });
    else o.kind = 'show';
    return o;
  }
  // Строки настроек, подходящие к словам: те же, что нашёл бы офлайн-помощник.
  function find(raw, n = 6) {
    vocabCache = null;
    const q = parse(String(raw || '').slice(0, 300));
    if (!q.toks.length) return [];
    return collect().filter((d) => d.kind === 'row').map((d) => ({ d, ...score(d, q) }))
      .filter((x) => x.v >= 1.2).sort((a, b) => b.v - a.v).slice(0, n).map((x) => describe(x.d));
  }
  const same = (a, b) => norm(a).replace(/[^a-zа-я0-9]+/g, '') === norm(b).replace(/[^a-zа-я0-9]+/g, '');
  // Поменять настройку по ссылке. → { text, undo, row, bad } или null, если ссылки нет.
  function setByRef(ref, value, at) {
    const d = docByRef(ref);
    if (!d) return null;
    const c = controlOf(d);
    const v = String(value ?? '').trim();
    const show = (text) => ({ text, row: d, bad: true });
    if (c.kind === 'switch') {
      const want = /^(on|true|1|да|вкл)/i.test(v);
      const state = want ? 'включено' : 'выключено';
      if (c.cb.checked === want) return { text: `Уже ${state}: «${d.title}».`, row: d };
      c.cb.click();
      // Переключатель, который сам себя вернул (WARP ещё не поставлен), — показать.
      if (c.cb.checked !== want) return show(`«${d.title}» нужно включить вручную — вот эта настройка.`);
      return { text: `Готово — ${state}: «${d.title}».`, undo: () => { if (c.cb.checked === want) c.cb.click(); }, row: d };
    }
    if (c.kind === 'choice') {
      const o = c.opts.find((x) => same(x.text, v)) || c.opts.find((x) => norm(x.text).startsWith(norm(v)) && v);
      if (!o) return show(`В «${d.title}» нет варианта «${v}».`);
      return { ...pickOption(d, o, at), row: d };
    }
    if (c.kind === 'select') {
      const o = $$('option', c.sel).find((x) => same(x.textContent, v) || x.value === v);
      if (!o) return show(`В «${d.title}» нет варианта «${v}».`);
      if (c.sel.value === o.value) return { text: `Уже так: ${d.title} — «${o.textContent.trim()}».`, row: d };
      const was = c.sel.value;
      const put = (x) => { c.sel.value = x; c.sel.dispatchEvent(new Event('input', { bubbles: true })); c.sel.dispatchEvent(new Event('change', { bubbles: true })); };
      put(o.value);
      return { text: `Готово — ${d.title}: «${o.textContent.trim()}».`, undo: () => put(was), row: d };
    }
    if (c.kind === 'number') {
      const n = Number(v.replace(',', '.'));
      if (!Number.isFinite(n)) return show(`Для «${d.title}» нужно число.`);
      const r = c.rng;
      const step = +r.step || 1;
      const x = Math.min(+r.max, Math.max(+r.min, Math.round(n / step) * step));
      const was = +r.value;
      // Вид (data-key) — сразу в настройки: ползунок раздела применяет его только в
      // следующем кадре, а ответ тут же сверяет строки с настройками и вернул бы старое.
      const put = (y) => {
        r.value = String(y);
        if (r.dataset.key) ax.setA(r.dataset.key, +r.value);
        else r.dispatchEvent(new Event('input', { bubbles: true }));
      };
      if (was === x) return { text: `Уже так: «${d.title}».`, row: d };
      put(x);
      // Подпись значения («14 px», «5 мин») обновляет сверка раздела.
      h.sync();
      const shown = $('output', d.el)?.textContent.trim();
      return { text: `Готово — «${d.title}»${shown ? `: ${shown}` : ''}.`, undo: () => put(was), row: d };
    }
    if (c.kind === 'open') {
      c.b.click();
      return { text: `Открываю: «${d.title}».`, row: null };
    }
    return { text: '', row: d };
  }
  const agent = typeof createAgent === 'function' ? createAgent(ax, {
    find,
    set: setByRef,
    row: docByRef,
    section: (id) => h.sections.find((s) => s.id === id && s.id !== 'helper') || null,
  }) : null;
  const aiOn = () => !!agent?.enabled();
  // Почему ответил не ИИ, а сам помощник.
  const WHY = {
    net: 'ИИ не отвечает — нет связи с сервером помощника, отвечаю сам.',
    limit: 'У ИИ на сегодня кончился бесплатный лимит, отвечаю сам.',
    slow: 'Слишком много вопросов подряд — ИИ передохнёт минуту, пока отвечаю сам.',
    upstream: 'ИИ сейчас не отвечает, отвечаю сам.',
    bad: 'ИИ не принял вопрос, отвечаю сам.',
    too_big: 'ИИ не принял вопрос, отвечаю сам.',
  };

  // ---------- чат ----------
  // Чат живёт в двух местах: раздел «Помощник» в Настройках и строка под Google AI Mode
  // в панели ИИ (✨, Ctrl+K, кнопка «Помощник»). Ответы в обоих — копии настоящих строк настроек.
  const targets = [];
  // Пары «настоящий элемент — его копия в ответе»: копии повторяют состояние настоящих.
  const pairs = [];
  // Копия → настоящий элемент. В панели общего обработчика листа нет: щелчок по копии
  // передаётся настоящему элементу, и настройка меняется тем же путём, что в разделе.
  const twin = new WeakMap();
  const EXAMPLES = ['Сделай тёмную тему', 'Хочу вкладки сбоку', 'Убрать рекламу', 'Браузер тормозит', 'Перенести закладки из Chrome', 'Горячие клавиши'];
  const EXAMPLES_AI = ['Открой YouTube', 'Закрой все вкладки, кроме этой', 'Верни закрытую вкладку', 'Сделай тёмную тему', 'Вкладки сбоку', 'Убери рекламу'];
  // Пустой экран панели ИИ: подсказки карточками со значками; последняя — вопрос, на него ответит Google.
  const SUGGEST_AI = [['Открой YouTube', 'play'], ['Верни закрытую вкладку', 'undo'], ['Сделай тёмную тему', 'moon'], ['Вкладки сбоку', 'panel'], ['Убери рекламу', 'shield']];
  const SUGGEST = [['Сделай тёмную тему', 'moon'], ['Хочу вкладки сбоку', 'panel'], ['Убрать рекламу', 'shield'], ['Браузер тормозит', 'cpu'], ['Горячие клавиши', 'keyboard']];
  const SUGGEST_ASK = ['Что такое Rust?', 'sparkles'];
  const chatHtml = (id) => `<div class="hp">
      <div class="hp-log" role="log" aria-live="polite"></div>
      <div class="hp-ask"><input type="text" class="hp-in"${id ? ` id="${id}"` : ''} maxlength="300" spellcheck="false" autocomplete="off" placeholder="Например: сделай тёмную тему" aria-label="Вопрос помощнику">
        <button class="ib hp-go" data-hp="send" title="Спросить (Enter)" aria-label="Спросить">${icon('arrowR')}</button></div>
    </div>`;

  const sectionHtml = () => chatHtml('hpIn');
  let inSheet = null;
  let inPanel = null;
  function bind() {
    inSheet = view($('.hp', sheet), { scroller: () => $('#sscroll'), reveal: (id) => h.show(id) });
  }
  // Панель ИИ: создаётся при первом открытии. `toGoogle(q)` — задать вопрос Google AI Mode
  // в той же панели; в окне инкогнито его нет, и всё разбирает сам помощник.
  function mount(box, { toGoogle = null } = {}) {
    if (!inPanel) {
      box.innerHTML = chatHtml('');
      const input = $('.hp-in', box);
      input.placeholder = toGoogle ? 'Спросите или скажите, что сделать' : 'Например: сделай тёмную тему';
      input.setAttribute('aria-label', toGoogle ? 'Вопрос или просьба' : 'Вопрос помощнику');
      inPanel = view($('.hp', box), { panel: true, toGoogle, scroller: () => $('.hp-log', box), reveal: (id) => h.open(id) });
    }
    return inPanel;
  }

  function view(root, opt) {
    const log = $('.hp-log', root);
    const input = $('.hp-in', root);
    const undos = [];
    let lastBot = null;
    const at = () => {
      const r = (lastBot || input).getBoundingClientRect();
      return { clientX: Math.round(r.left + 48), clientY: Math.round(r.top + Math.min(r.height, 60) / 2) };
    };

    // Только явная отправка из строки может прикрепить снимок. Подсказка,
    // команда из адресной строки и новый разговор никогда его не отправят.
    let image = '';
    let revision = 0;
    let pending = false;
    const goButton = $('.hp-go', root);
    const preview = document.createElement('div');
    preview.className = 'hp-photo';
    preview.hidden = true;
    let sending = false;
    let uploaded = false;
    let poll = 0;
    let deadline = 0;
    const imageStep = action => ax.send({ cmd: 'ai_image', request: revision, action,
      query: input.value.trim(), jpeg: action === 'paste' ? image : undefined });
    function stopImage(cancel) {
      if (sending && cancel) imageStep('cancel');
      clearTimeout(poll);
      clearTimeout(deadline);
      sending = uploaded = input.readOnly = goButton.disabled = false;
    }
    function clearImage() {
      stopImage(true);
      revision++;
      pending = false;
      image = '';
      preview.hidden = true;
      preview.replaceChildren();
      goButton.title = 'Спросить (Enter)';
      goButton.setAttribute('aria-label', 'Спросить');
    }
    if (opt.toGoogle && !ax.incognito) {
      input.title = 'Ctrl+V — добавить фото к вопросу в Google AI Mode';
      $('.hp-ask', root).before(preview);
      input.addEventListener('paste', async (e) => {
        const file = Array.from(e.clipboardData?.files || []).find((f) => f.type.startsWith('image/'));
        if (!file) return;
        e.preventDefault();
        if (sending) return;
        clearImage();
        const current = revision;
        pending = true;
        preview.hidden = false;
        preview.textContent = 'Готовим изображение…';
        const img = new Image();
        const url = URL.createObjectURL(file);
        try {
          if (!/^image\/(png|jpeg|webp|gif|bmp|avif)$/i.test(file.type) || file.size > 25 * 1024 * 1024) throw Error();
          img.src = url;
          await img.decode();
          if (current !== revision) return;
          const canvas = document.createElement('canvas');
          const ctx = canvas.getContext('2d');
          // Перерисовка убирает метаданные. Оставляем запас для текста и JSON
          // в пределах 256 КиБ одного сообщения (src/ipc.rs).
          let scale = Math.min(1, 1800 / Math.max(img.naturalWidth, img.naturalHeight));
          for (let i = 0; i < 7; i++, scale *= .78) {
            canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
            canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
            ctx.fillStyle = '#fff';
            ctx.fillRect(0, 0, canvas.width, canvas.height);
            ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
            const blob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/jpeg', .88));
            if (current !== revision) return;
            if (!blob) throw Error();
            if (blob.size > 180 * 1024) continue;
            const data = await new Promise((resolve, reject) => {
              const reader = new FileReader();
              reader.onerror = reject;
              reader.onload = () => resolve(reader.result);
              reader.readAsDataURL(blob);
            });
            if (current !== revision) return;
            if (!data.startsWith('data:image/jpeg;base64,')) throw Error();
            image = data.split(',')[1];
            pending = false;
            preview.innerHTML = '<img alt="Вставленное изображение"><span>Фото для Google AI Mode<small>Enter — отправить в чат</small></span><button class="ib" title="Убрать изображение" aria-label="Убрать изображение">' + icon('x') + '</button>';
            $('img', preview).src = data;
            $('button', preview).onclick = () => { clearImage(); input.focus(); };
            goButton.title = 'Отправить фото в Google AI Mode (Enter)';
            goButton.setAttribute('aria-label', goButton.title);
            return;
          }
          throw Error();
        } catch {
          if (current !== revision) return;
          clearImage();
          ax.toast('Не удалось вставить изображение. Попробуйте PNG или JPEG до 25 МБ.');
        } finally { URL.revokeObjectURL(url); }
      });
    }
    function imageFailed() {
      stopImage(true);
      revision++;
      $('small', preview).textContent = 'Не отправлено. Enter — повторить';
      ax.toast('Не удалось отправить фото. Проверьте доступ к Google AI Mode и попробуйте ещё раз.');
    }
    function imageReply({ request, status }) {
      if (!sending || request !== revision) return;
      const note = $('small', preview);
      if (status === 'ready') {
        note.textContent = 'Прикрепляем фото…';
        imageStep('paste');
      } else if (status === 'pasted' || status === 'wait') {
        if (status === 'pasted') uploaded = true;
        if (uploaded) note.textContent = 'Google загружает фото…';
        poll = setTimeout(() => imageStep(uploaded ? 'send' : 'check'), 400);
      } else if (status === 'ok') {
        input.value = '';
        stopImage(false);
        clearImage();
        input.focus();
      } else imageFailed();
    }
    function submit() {
      if (pending || sending || busy) return;
      if (!image) { ask(input.value); return; }
      root.classList.add('folded');
      sending = input.readOnly = goButton.disabled = true;
      $('small', preview).textContent = 'Открываем Google AI Mode…';
      deadline = setTimeout(imageFailed, 45000);
      imageStep('prepare');
    }
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.isComposing) { e.preventDefault(); submit(); }
    });
    root.addEventListener('click', onClick);
    if (opt.panel) {
      // Щелчок по копии — настоящему элементу. Флажок копии не переключаем сами:
      // его состояние придёт от настоящего (mirror).
      root.addEventListener('click', (e) => {
        const c = e.target.closest?.(CTL);
        const real = c && twin.get(c);
        if (!real) return;
        e.preventDefault();
        e.stopPropagation();
        if (real.type === 'checkbox') real.click();
        else real.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, view: window, clientX: e.clientX, clientY: e.clientY }));
        // Отменённый щелчок вернёт флажку копии прежнее состояние уже после обработчиков.
        setTimeout(() => h.sync());
      }, true);
      for (const type of ['input', 'change']) {
        root.addEventListener(type, (e) => {
          const real = twin.get(e.target);
          if (!real || real.type === 'checkbox') return;
          e.stopPropagation();
          real.value = e.target.value;
          real.dispatchEvent(new Event(type, { bubbles: true }));
        }, true);
      }
    }
    // Последние вопросы и ответы: ИИ помнит, о чём говорили («а теперь выключи её»).
    const turns = [];
    let busy = false;
    // Когда помощник последний раз что-то сделал: «и эту тоже» сразу после — ему же.
    let lastDo = 0;
    // Номер разговора: «Новый разговор» (reset) его меняет.
    let talk = 0;
    if (opt.panel) hero();
    else bot({ text: aiOn() ? HELLO_AI : HELLO, examples: true }, false);
    // Пустой экран панели: что умеет и с чего начать. Уходит, как только помощнику что-то написали;
    // под ответом Google его нет (CSS, .hello).
    function hero() {
      const list = [...(aiOn() ? SUGGEST_AI : SUGGEST), ...(opt.toGoogle ? [SUGGEST_ASK] : [])];
      const sub = opt.toGoogle ? 'Скажите, что сделать в браузере, или задайте вопрос — на него ответит Google AI Mode. К вопросу можно добавить фото по Ctrl+V.' : 'Скажите, что поменять, — найду настройку и покажу.';
      const note = aiOn() ? 'Просьбы разбирает ИИ помощника на своём сервере. Выключить — «Настройки → Поиск и ИИ».' : 'Помощник отвечает сам, без сети, и только про настройки.';
      const el = document.createElement('div');
      el.className = 'hp-hero hello';
      el.innerHTML = `<span class="hp-hero-ic">${icon('sparkles')}</span><b>Чем помочь?</b><p>${esc(sub)}</p>
        <div class="hp-sugg">${list.map(([t, ic]) => `<button class="hp-sug" data-hp-ask="${esc(t)}">${icon(ic)}<span>${esc(t)}</span></button>`).join('')}</div>
        <small>${esc(note)}</small>`;
      log.append(el);
    }
    // Значок ИИ слева от ответа помощника (только в панели).
    const avatar = () => { const a = document.createElement('span'); a.className = 'hp-av'; a.innerHTML = icon('sparkles'); return a; };
    // Просьба к браузеру — помощнику, вопрос — Google (без сети, см. agentRoute в ui/agent.js).
    function route(text) {
      if (!opt.toGoogle) return 'do';
      if (agentRoute(text, Date.now() - lastDo < 120000) === 'do') return 'do';
      return strong(text) ? 'do' : 'ask';
    }

    function onClick(e) {
      const b = e.target.closest('button');
      if (!b || !root.contains(b)) return;
      if (b.dataset.hp === 'send') submit();
      else if (b.dataset.hpAsk) ask(b.dataset.hpAsk);
      else if (b.dataset.hpGo) go(targets[+b.dataset.hpGo]);
      else if (b.dataset.hpSec) opt.reveal(b.dataset.hpSec);
      else if (b.dataset.hpUndo) {
        const fn = undos[+b.dataset.hpUndo];
        undos[+b.dataset.hpUndo] = null;
        if (!fn) return;
        fn();
        h.sync();
        const note = document.createElement('small');
        note.textContent = 'Вернули как было.';
        b.replaceWith(note);
      }
    }

    function ask(raw) {
      if (sending) return;
      const text = String(raw || '').trim().slice(0, 300);
      if (!text) { input.focus(); return; }
      // Пока ИИ думает над прошлым вопросом, новый не отправляем: набранное остаётся в поле.
      if (busy) return;
      if (input.value.trim() === text) input.value = '';
      if (route(text) === 'ask') { google(text); return; }
      lastDo = Date.now();
      root.classList.add('started');
      root.classList.remove('folded');
      const me = document.createElement('div');
      me.className = 'hp-m me';
      me.innerHTML = `<div class="hp-b">${esc(text)}</div>`;
      log.append(me);
      const wait = document.createElement('div');
      wait.className = 'hp-m bot';
      wait.innerHTML = '<div class="hp-b hp-typing" aria-label="Помощник думает"><i></i><i></i><i></i></div>';
      if (opt.panel) wait.prepend(avatar());
      log.append(wait);
      reveal(me);
      const offline = (why) => {
        let res;
        try { res = think(text, at); } catch (err) { console.error(err); res = lost(''); }
        // Не про настройки, а рядом Google — вопрос ему.
        if (res.lost && opt.toGoogle) return { text: 'Спрашиваю Google AI Mode.', google: text };
        if (why) res = { ...res, text: `${why} ${res.text}` };
        return res;
      };
      const now = talk;
      const done = (res) => {
        if (now !== talk) return;
        wait.remove();
        bot(res, true, me);
        if (res.google) google(res.google);
        if (res.reveal) opt.reveal(res.reveal);
        turns.push({ q: text, a: String(res.text || '').slice(0, 600) || '…' });
        if (turns.length > 4) turns.shift();
      };
      if (!aiOn()) { setTimeout(() => done(offline('')), ax.ms(320)); return; }
      busy = true;
      root.classList.add('busy');
      agent.run(text, turns, at)
        .then((res) => (res.error ? offline(res.error === 'off' ? '' : WHY[res.error] || WHY.upstream) : res))
        .catch((err) => { console.error(err); return offline(WHY.upstream); })
        .then((res) => { busy = false; root.classList.remove('busy'); done(res); });
    }

    // Вопрос — Google: в панели остаётся один разговор, его; строка с ответом помощника
    // уходит (CSS, .folded).
    function google(text) {
      root.classList.add('folded');
      opt.toGoogle(text);
    }

    function bot(res, scroll, me) {
      const m = document.createElement('div');
      m.className = 'hp-m bot';
      const b = document.createElement('div');
      b.className = 'hp-b';
      b.textContent = res.text;
      m.append(b);
      if (opt.panel) m.prepend(avatar());
      log.append(m);
      lastBot = b;
      if (res.undo) {
        undos.push(res.undo);
        const u = document.createElement('button');
        u.className = 'btn hp-undo';
        u.dataset.hpUndo = String(undos.length - 1);
        u.innerHTML = `${icon('undo')}<span>Вернуть</span>`;
        b.append(u);
      }
      for (const d of res.rows || []) m.append(card(d, opt.panel));
      if (res.secs?.length) m.insertAdjacentHTML('beforeend', `<div class="hp-secs">${res.secs.map(secCard).join('')}</div>`);
      if (res.all) m.insertAdjacentHTML('beforeend', `<div class="hp-chips">${h.sections.filter((s) => s.id !== 'helper').map((s) => `<button class="hp-chip" data-hp-sec="${s.id}">${esc(s.title)}</button>`).join('')}</div>`);
      if (res.examples) m.insertAdjacentHTML('beforeend', `<div class="hp-chips">${(aiOn() ? EXAMPLES_AI : EXAMPLES).map((t) => `<button class="hp-chip" data-hp-ask="${esc(t)}">${esc(t)}</button>`).join('')}</div>`);
      if (res.rows?.length) h.sync();
      if (scroll) reveal(me || m);
    }

    // К настоящей строке: раздел, прокрутка, подсветка. Из панели — сначала
    // открыть Настройки (их вкладку создаёт Rust, лист появится не сразу).
    function go(el) {
      const id = el?.isConnected && el.closest('.ssec')?.dataset.sec;
      if (!id) return;
      opt.reveal(id);
      let tries = 0;
      const shine = () => {
        if (!sheet.classList.contains('on') || el.closest('.ssec').hidden) { if (++tries < 60) setTimeout(shine, 50); return; }
        el.scrollIntoView({ block: 'center', behavior: ax.speed() ? 'smooth' : 'auto' });
        el.classList.remove('hp-flash');
        void el.offsetWidth;
        el.classList.add('hp-flash');
        setTimeout(() => el.classList.remove('hp-flash'), 2400);
      };
      requestAnimationFrame(shine);
    }

    // Новое сообщение — в виду; длинный ответ — с его начала.
    function reveal(el) {
      const sc = opt.scroller();
      if (!sc || !el) return;
      requestAnimationFrame(() => {
        const top = sc.scrollTop + el.getBoundingClientRect().top - sc.getBoundingClientRect().top - 12;
        sc.scrollTo({ top: Math.min(top, sc.scrollHeight), behavior: ax.speed() ? 'smooth' : 'auto' });
      });
    }

    return {
      ask,
      clearImage,
      imageReply,
      focus: () => input.focus({ preventScroll: true }),
      // Чат открыли: внизу последнее, курсор в поле.
      opened() {
        const sc = opt.scroller();
        if (sc) sc.scrollTop = sc.scrollHeight;
        requestAnimationFrame(() => input.focus({ preventScroll: true }));
      },
      // Новый разговор (панель ИИ): переписка с помощником уходит, снова «Чем помочь?».
      // Ответ, который ещё думается, в новый разговор не попадёт.
      reset() {
        if (!opt.panel) return;
        clearImage();
        talk++;
        log.textContent = '';
        turns.length = 0;
        lastBot = null;
        lastDo = 0;
        root.classList.remove('started', 'folded');
        hero();
        input.focus({ preventScroll: true });
      },
    };
  }

  const secCard = (s) => `<button class="hp-sec" data-hp-sec="${s.id}">${icon(s.icon)}<span><b>${esc(s.title)}</b><small>${esc(s.desc)}</small></span>${icon('arrowR')}</button>`;

  // Настройку в ответе можно менять прямо там, если её строка живёт только на data-*
  // (их ловит общий обработчик листа). Строку с полем по id (адрес прокси, WARP,
  // установка) показываем кнопкой «Показать» — она ведёт к настоящей строке.
  const CTL = 'input,select,textarea,button,[role=button]';
  function live(el, panel) {
    if (el.classList.contains('krow')) return !panel; // запись клавиш — только в самом листе
    const ctl = $$(CTL, el);
    return ctl.length > 0 && !ctl.some((c) => c.id) && !el.classList.contains('imp-card');
  }

  function card(d, panel) {
    const box = document.createElement('div');
    box.className = 'hp-card';
    const ti = targets.push(d.el) - 1;
    const head = `<div class="hp-where">${icon(d.s.icon)}<span>${esc(d.s.title)}</span>`;
    const where = `${head}<button class="lnk" data-hp-go="${ti}">${panel ? 'В настройках' : 'Открыть в разделе'}</button></div>`;
    if (!live(d.el, panel)) {
      const note = d.el.classList.contains('srow') ? $('.sl small', d.el)?.textContent || '' : '';
      box.innerHTML = `${head}</div><div class="card"><div class="srow"><span class="sl"><b>${esc(d.title)}</b>${note ? `<small>${esc(note)}</small>` : ''}</span>
        <span class="sc"><button class="btn" data-hp-go="${ti}">Показать</button></span></div></div>`;
      return box;
    }
    const c = d.el.cloneNode(true);
    for (const n of [c, ...$$('[id]', c)]) n.removeAttribute('id');
    for (const n of $$('[for]', c)) n.removeAttribute('for');
    for (const n of [c, ...$$('.miss', c)]) n.classList.remove('miss');
    for (const n of $$('.bpos', c)) n.remove();
    c.classList.remove('hp-flash');
    const src = $$(CTL, d.el);
    const dst = $$(CTL, c);
    if (src.length === dst.length) {
      src.forEach((s, i) => {
        pairs.push([s, dst[i]]);
        if (panel) twin.set(dst[i], s);
      });
    }
    pairs.push([d.el, c, true]);
    box.innerHTML = where;
    const wrap = document.createElement('div');
    wrap.className = d.krow ? 'card keys' : d.el.matches('.srow, .about') ? 'card' : 'hp-block';
    wrap.append(c);
    box.append(wrap);
    return box;
  }

  // Копии в ответах повторяют настоящие строки: переключили в разделе — видно и здесь.
  function mirror() {
    for (const [s, d, row] of pairs) {
      if (row) { d.hidden = s.hidden; continue; }
      if (s.type === 'checkbox') d.checked = s.checked;
      else if ((s.tagName === 'SELECT' || s.tagName === 'INPUT') && document.activeElement !== d) d.value = s.value;
      if (s.tagName === 'BUTTON') { d.classList.toggle('on', s.classList.contains('on')); d.disabled = s.disabled; }
    }
  }

  return {
    sectionHtml, bind, mount, fits, mirror, think,
    ask: (t) => inSheet?.ask(t),
    // Ответ Rust на вопрос к ИИ (`agent_reply`).
    agentReply: (m) => agent?.reply(m),
    opened: () => inSheet?.opened(),
  };
}
