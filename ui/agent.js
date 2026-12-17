'use strict';
// ИИ-агент помощника. Вопрос уходит модели — через Rust и посредника на Cloudflare
// (src/agent.rs, server/helper-ai), — а она отвечает фразой и действиями: открыть
// сайт, переключить или закрыть вкладки, команда браузера, поменять настройку.
// Здесь — разговор с моделью и выполнение её действий теми же командами, что у
// кнопок интерфейса. Выключено, нет сети или кончился лимит — помощник отвечает
// сам, без сети (ui/helper.js).
//
// Модели уходит вопрос, несколько подходящих к нему настроек и, только если она
// попросила, — названия и сайты вкладок этого окна. Адресов страниц, истории,
// содержимого страниц в запросе нет.

// Одна строка панели ИИ: просьба к браузеру — помощнику, вопрос — Google AI Mode.
// Решается здесь, без сети: вопросы к серверу помощника не уходят вовсе. Сомнительное —
// помощнику: модель сама отдаст в Google то, что не про браузер (действие `ai`).
// → 'do' (помощник) или 'ask' (Google). `recent` — помощник только что что-то сделал:
// короткое «и эту тоже», «обратно» — продолжение просьбы.
const ROUTE_LEAD = /^(?:(?:ну|а|и|так|вот|теперь|тогда|еще|пожалуйста|плиз|пж|давай|давайте|слушай|эй|окей|ок|ok|please|бро|братан|помощник)(?:[\s,!.]+|$))+/;
const ROUTE_ASKING = /^(?:(?:ты\s+)?(?:можешь|можете|сможешь)|можно|мог(?:ла|ли)?\s+бы|будь\s+добр[аы]?|(?:я\s+)?хочу,?\s+чтобы\s+ты|нужно|надо)\s+/;
const ROUTE_VERB = new RegExp('^(?:' + [
  'откр(?:ой|ойте|ыть)', 'закр(?:ой|ойте|ыть)', 'верн(?:и|ите|уть|ись)', 'вкл(?:юч(?:и|ите|ить))?', 'выкл(?:юч(?:и|ите|ить))?',
  'отключ(?:и|ите|ить)', 'переключ(?:и|ись|ите|ить|иться)', 'перей(?:ди|дите|ти)', 'зай(?:ди|дите|ти)', 'пока(?:жи|жите|зать)',
  'постав(?:ь|ьте|ить)', 'убер(?:и|ите)', 'убрать', 'смен(?:и|ите|ить)', 'помен(?:яй|яйте|ять)', 'измен(?:и|ите|ить)', 'сдела(?:й|йте|ть)',
  'закреп(?:и|ите|ить)', 'откреп(?:и|ите|ить)', 'заглуш(?:и|ите|ить)', 'обнов(?:и|ите|ить)', 'перезагруз(?:и|ите|ить)',
  '(?:про)?дублир(?:уй|уйте|овать)', 'увелич(?:ь|ьте|ить)', 'уменьш(?:и|ите|ить)', 'очист(?:и|ите|ить)', 'удал(?:и|ите|ить)',
  'добав(?:ь|ьте|ить)', 'сохран(?:и|ите|ить)', 'запуст(?:и|ите|ить)', 'спряч(?:ь|ьте)', 'спрятать', 'скр(?:ой|ойте|ыть)',
  'развер(?:ни|ните|нуть)', 'свер(?:ни|ните|нуть)', 'отмен(?:и|ите|ить)', 'найди(?:те)?\\s+(?:на\\s+странице|вкладк)',
  'open', 'close', 'reopen', 'restore', 'switch', 'turn\\s+(?:on|off)', 'enable', 'disable', 'mute', 'unmute', 'reload', 'refresh',
  'pin', 'unpin', 'go\\s+to', 'undo',
].join('|') + ')(?![а-яa-z])');
// Слова про сам браузер: «как включить тёмную тему», «вкладки сбоку», «реклама мешает».
const ROUTE_THING = new RegExp('^(?:' + [
  'вкладк', 'вкладоч', 'настройк', 'шрифт', 'масштаб', 'реклам', 'блокировщ', 'прокси', 'инкогнито', 'закладк', 'загрузк',
  'расширени', 'браузер', 'axiom', 'аксиом', 'warp', 'варп', 'впн', 'vpn', 'островок', 'островк', 'адресн', 'поисковик',
  'тем(?:а|у|ы|е|ой)$', 'режим$', 'панел[ьиюе]', 'окн[оаеу]$', 'окон$', 'страниц[аеуы]?$', 'обои$',
].join('|') + ')');
// Продолжение только что сделанного: «и эту тоже», «обратно», «их тоже закрой».
const ROUTE_FOLLOW = /^(?:и|еще|тоже|обратно|назад|снова)(?:\s|$)|(?:^|\s)(?:тоже|обратно|снова|ее|его|их|эту|этот|эти|остальные)(?:\s|$)/;
const ROUTE_QUESTION = /^(?:что|чем|как|какой|какая|какое|какие|кто|где|когда|почему|зачем|сколько|откуда|куда|ли|what|how|why|who|where|when|which|is|are|does|do|can)$/;
function agentRoute(raw, recent = false) {
  const low = String(raw || '').toLowerCase().replace(/ё/g, 'е').trim();
  let t = low.replace(ROUTE_LEAD, '').replace(ROUTE_ASKING, '').trim();
  if (!t) return 'ask';
  // Голый адрес — открыть его.
  if (/^(?:https?:\/\/)?(?:localhost|[a-z0-9-]+(?:\.[a-z0-9-]+)+)(?::\d+)?(?:\/\S*)?$/.test(t)) return 'do';
  if (ROUTE_VERB.test(t)) return 'do';
  const words = t.split(/[^a-zа-я0-9]+/).filter(Boolean);
  if (words.some((w) => ROUTE_THING.test(w))) return 'do';
  if (recent && words.length <= 5 && ROUTE_FOLLOW.test(low) && !t.endsWith('?') && !ROUTE_QUESTION.test(words[0] || '')) return 'do';
  return 'ask';
}

function createAgent(ax, api) {
  // Команды браузера, которые модель может нажать (`hotkey` в Rust).
  const KEYS = new Set(['new_tab', 'new_window', 'new_incognito_window', 'restore_tab', 'next_tab', 'prev_tab', 'back', 'forward', 'reload',
    'hard_reload', 'find', 'history', 'downloads', 'task_manager', 'bookmark', 'bookmarks_bar', 'fullscreen', 'print', 'mute', 'zoom_in',
    'zoom_out', 'zoom_reset', 'toggle_ai', 'devtools', 'view_source']);
  const KEY_NOTE = {
    new_tab: 'Открыта новая вкладка.', new_window: 'Открыто новое окно.', new_incognito_window: 'Открыто окно инкогнито.', restore_tab: 'Закрытая вкладка вернулась.',
    back: 'Назад.', forward: 'Вперёд.', reload: 'Страница обновляется.', hard_reload: 'Страница обновляется без кэша.', bookmark: 'Закладка переключена.',
    zoom_in: 'Масштаб больше.', zoom_out: 'Масштаб меньше.', zoom_reset: 'Обычный масштаб.',
  };
  const TAB_OPS = new Set(['switch', 'close', 'reload', 'duplicate', 'pin', 'unpin', 'mute', 'unmute', 'close_others', 'close_right']);
  // Служебные экраны Axiom: модели — словами, без адреса.
  const SCREENS = { 'axiom://newtab': 'новая вкладка', 'axiom://settings': 'настройки Axiom', 'axiom://history': 'история', 'axiom://downloads': 'загрузки', 'axiom://tasks': 'диспетчер задач' };
  const MAX_STEPS = 3;

  let seq = 0;
  const waiting = new Map();

  // Ответ Rust на `agent_ask`.
  function reply(m) {
    const done = waiting.get(m.id);
    if (!done) return;
    waiting.delete(m.id);
    done(m);
  }
  function request(body) {
    return new Promise((resolve) => {
      const id = ++seq;
      // Rust отвечает всегда (curl ждёт не дольше 45 с); это — на случай, если интерфейс
      // перезагрузили посреди вопроса.
      const timer = setTimeout(() => { waiting.delete(id); resolve({ error: 'net' }); }, 60000);
      waiting.set(id, (m) => { clearTimeout(timer); resolve(m); });
      ax.send({ cmd: 'agent_ask', id, body: JSON.stringify(body) });
    });
  }

  const enabled = () => !ax.incognito && ax.B.helper_ai !== false;
  const hostOf = (u) => { try { return new URL(u).hostname.replace(/^www\./, ''); } catch { return ''; } };
  const tabs = () => ax.tabs().filter((t) => t && Number.isFinite(t.id));
  const active = () => tabs().find((t) => t.id === ax.activeId()) || null;

  function tabList() {
    const cur = ax.activeId();
    return tabs().map((t) => {
      const o = { id: t.id, title: String(t.title || '').slice(0, 80), site: SCREENS[t.url] || hostOf(t.url) };
      if (t.id === cur) o.active = true;
      if (t.pinned) o.pinned = true;
      if (t.audible) o.sound = true;
      if (t.muted) o.muted = true;
      return o;
    });
  }

  // Вопрос → ответ модели с выполненными действиями: { text, undo, rows, secs }
  // или { error }, если ответить должен сам помощник.
  async function run(q, turns, at) {
    const cur = active();
    const ctx = { here: cur ? SCREENS[cur.url] || 'страница сайта' : 'нет вкладок', tabs: tabs().length };
    const found = api.find(q);
    if (found.length) ctx.settings = found;
    const body = { v: 1, q, turns: turns.slice(-4), ctx, more: [] };
    let sentTabs = false;
    for (let step = 0; step < MAX_STEPS; step++) {
      const m = await request(body);
      if (m.error || !m.reply) return { error: m.error || 'upstream' };
      const r = m.reply;
      const need = r.need === 'tabs' && !sentTabs ? 'tabs' : r.need && typeof r.need.settings === 'string' ? r.need : null;
      if (need && step < MAX_STEPS - 1) {
        const got = {};
        if (need === 'tabs') { got.tabs = tabList(); sentTabs = true; } else got.settings = api.find(need.settings);
        body.more.push({ ask: JSON.stringify({ say: String(r.say || ''), do: [], need }), got });
        continue;
      }
      return execute(r, at);
    }
    return { error: 'upstream' };
  }

  function execute(r, at) {
    const notes = [];
    const undos = [];
    const rows = [];
    const secs = [];
    for (const a of Array.isArray(r.do) ? r.do : []) {
      let out = null;
      try { out = act(a, at); } catch (err) { console.error(err); }
      if (!out) continue;
      if (out.note) notes.push(out.note);
      if (out.undo) undos.push(out.undo);
      if (out.row && !rows.includes(out.row)) rows.push(out.row);
      if (out.sec) secs.push(out.sec);
    }
    const say = String(r.say || '').trim();
    // Фраза модели — главное; заметки о действиях — когда она промолчала или что-то не вышло.
    const text = [say || notes.filter((n) => !n.bad).map((n) => n.text).join(' '), ...notes.filter((n) => n.bad).map((n) => n.text)]
      .filter(Boolean).join(' ') || 'Готово.';
    const undo = undos.length ? () => { for (const u of undos.reverse()) u(); } : null;
    // «Открой настройки внешнего вида» — сразу туда, карточка раздела остаётся в чате.
    return { text, undo, rows, secs: secs.length ? secs : undefined, reveal: secs[0]?.id };
  }

  const note = (text, bad = false) => ({ text, bad });

  function act(a, at) {
    switch (a.a) {
      case 'open': return open(a);
      case 'tab': return tabAct(a);
      case 'key': {
        if (!KEYS.has(a.k)) return null;
        if (a.k === 'new_incognito_window' && ax.incognito) return null;
        ax.send({ cmd: 'hotkey', action: a.k });
        return { note: note(KEY_NOTE[a.k] || 'Готово.') };
      }
      case 'set': {
        const res = api.set(String(a.ref || ''), a.value, at);
        if (!res) return { note: note('Такой настройки не нашлось.', true) };
        return { note: note(res.text, !!res.bad), undo: res.undo, row: res.row };
      }
      case 'show': {
        const row = api.row(String(a.ref || ''));
        return row ? { row } : null;
      }
      case 'section': {
        const s = api.section(String(a.id || ''));
        return s ? { sec: s } : null;
      }
      case 'ai': {
        const q = String(a.q || '').trim().slice(0, 2000);
        if (!q || ax.incognito) return null;
        if (ax.askGoogle) ax.askGoogle(q);
        else ax.send({ cmd: 'ai', open: true, query: q });
        return { note: note('Спрашиваю Google AI Mode.') };
      }
      case 'find': {
        const q = String(a.q || '').trim().slice(0, 300);
        if (!q) return null;
        ax.findOnPage(q);
        return { note: note(`Ищу на странице «${q}».`) };
      }
      default: return null;
    }
  }

  // Сайт или поиск. Только http(s) и обычные адреса: `file:`, `javascript:` и прочее
  // модель не открывает.
  function open(a) {
    let input = '';
    if (typeof a.url === 'string' && a.url.trim()) input = a.url.trim();
    else if (typeof a.q === 'string' && a.q.trim()) input = a.q.trim();
    if (!input) return null;
    input = input.slice(0, 2000);
    // Схема — только http(s); «site.ru:8080» и «localhost:3000» — адрес с портом, не схема.
    const scheme = /^([a-z][a-z0-9+.-]*):/i.exec(input)?.[1]?.toLowerCase();
    if (scheme && scheme !== 'http' && scheme !== 'https' && !/^(localhost|[\w-]+(\.[\w-]+)+):\d+(\/|$)/i.test(input)) {
      return { note: note('Такой адрес открыть нельзя.', true) };
    }
    const here = a.new === false && active();
    ax.send(here ? { cmd: 'navigate', input } : { cmd: 'new_tab', input });
    const site = hostOf(/^https?:/i.test(input) ? input : '');
    return { note: note(site ? `Открываю ${site}.` : `Ищу «${input}».`) };
  }

  function tabAct(a) {
    if (!TAB_OPS.has(a.op)) return null;
    const all = tabs();
    const ids = (Array.isArray(a.ids) ? a.ids : a.id != null ? [a.id] : []).map(Number).filter((id) => all.some((t) => t.id === id));
    if (Array.isArray(a.ids) && a.ids.length && !ids.length) return { note: note('Таких вкладок уже нет.', true) };
    const list = ids.length ? ids.map((id) => all.find((t) => t.id === id)) : [active()].filter(Boolean);
    if (!list.length) return null;
    const first = list[0];
    const n = list.length;
    const restore = (k) => () => { for (let i = 0; i < k; i++) ax.send({ cmd: 'restore_tab' }); };
    switch (a.op) {
      case 'switch':
        ax.send({ cmd: 'activate_tab', id: first.id });
        return { note: note(`Переключаю на «${first.title || hostOf(first.url) || 'вкладку'}».`) };
      case 'close':
        for (const t of list) ax.send({ cmd: 'close_tab', id: t.id });
        return { note: note(n > 1 ? `Закрыто вкладок: ${n}.` : 'Вкладка закрыта.'), undo: restore(n) };
      case 'close_others': {
        const k = all.filter((t) => t.id !== first.id && !t.pinned).length;
        if (!k) return { note: note('Других вкладок нет.') };
        ax.send({ cmd: 'close_other_tabs', id: first.id });
        return { note: note(`Закрыто вкладок: ${k}.`), undo: restore(k) };
      }
      case 'close_right': {
        const k = all.slice(all.indexOf(first) + 1).filter((t) => !t.pinned).length;
        if (!k) return { note: note('Справа вкладок нет.') };
        ax.send({ cmd: 'close_tabs_right', id: first.id });
        return { note: note(`Закрыто вкладок: ${k}.`), undo: restore(k) };
      }
      case 'reload':
        for (const t of list) ax.send({ cmd: 'reload_tab', id: t.id });
        return { note: note(n > 1 ? 'Вкладки обновляются.' : 'Вкладка обновляется.') };
      case 'duplicate':
        for (const t of list) ax.send({ cmd: 'duplicate_tab', id: t.id });
        return { note: note('Копия вкладки открыта.') };
      case 'pin':
      case 'unpin': {
        const pin = a.op === 'pin';
        const todo = list.filter((t) => !!t.pinned !== pin);
        for (const t of todo) ax.send({ cmd: 'pin_tab', id: t.id, pinned: pin });
        const undo = todo.length ? () => { for (const t of todo) ax.send({ cmd: 'pin_tab', id: t.id, pinned: !pin }); } : null;
        return { note: note(pin ? 'Вкладка закреплена.' : 'Вкладка откреплена.'), undo };
      }
      case 'mute':
      case 'unmute': {
        const mute = a.op === 'mute';
        const todo = list.filter((t) => !!t.muted !== mute);
        for (const t of todo) ax.send({ cmd: 'toggle_mute', id: t.id });
        const undo = todo.length ? () => { for (const t of todo) ax.send({ cmd: 'toggle_mute', id: t.id }); } : null;
        return { note: note(mute ? 'Звук выключен.' : 'Звук включён.'), undo };
      }
      default: return null;
    }
  }

  return { enabled, run, reply };
}
