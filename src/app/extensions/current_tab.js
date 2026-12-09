// Axiom: «какая вкладка сейчас открыта» — для окна расширения и для его фона.
//
// В WebView2 каждая вкладка Axiom и окно расширения — отдельные окна API расширений, и все
// они типа «popup». А расширения узнают открытую страницу так:
//   tabs.query({active: true, currentWindow: true})   (или lastFocusedWindow, windowType: 'normal')
// и получают пустой список (окон «normal» нет) или само окно расширения: текущим и
// последним в фокусе WebView2 считает его.
// Отвечаем, как Chrome: вкладкой, над которой открыто окно. Её адрес Axiom вписывает в само
// окно (`page`), а фон расширения спрашивает окно через BroadcastChannel. Вкладку ищем по
// адресу среди тех, что API и так отдаёт расширению: адрес оно видит, только если ему
// разрешён этот сайт; иначе — прежний ответ.
(() => {
  // Адрес вкладки под окном расширения; в фоне расширения — null.
  const page = __AXIOM_PAGE__;
  const api = globalThis.chrome;
  const tabs = api && api.tabs;
  if (!tabs || typeof tabs.query !== 'function' || !api.runtime) return;
  const CURRENT = -2; // windows.WINDOW_ID_CURRENT
  const channel = typeof BroadcastChannel === 'function' ? new BroadcastChannel('axiom:current-tab') : null;
  const bare = (url) => String(url).split('#')[0];
  const path = (url) => {
    try {
      const parsed = new URL(url);
      return parsed.origin + parsed.pathname;
    } catch {
      return '';
    }
  };
  // Окно расширения — страница его кнопки на панели (так её выбирает и Axiom).
  const manifest = api.runtime.getManifest();
  const button = ['action', 'browser_action', 'page_action']
    .map((key) => manifest[key])
    .find((value) => value && typeof value === 'object');
  const popup = button && typeof button.default_popup === 'string' && button.default_popup
    ? path(api.runtime.getURL(button.default_popup)) : '';
  const isPopup = (tab) => !!popup && !!tab
    && [tab.url, tab.pendingUrl].some((url) => typeof url === 'string' && path(url) === popup);
  // Ответ не про страницу: окно расширения или пустая about:blank — так выглядит скрытый
  // служебный webview Axiom. «Текущим» для фона WebView2 считает окно, показанное последним.
  const stray = (tab) => isPopup(tab) || (!!tab && tab.url === 'about:blank');

  let under;
  if (page !== null) {
    // Окно расширения: фону, который спросил, — адрес страницы под окном.
    if (channel) {
      channel.onmessage = ({ data }) => {
        if (data && typeof data.ask === 'number') channel.postMessage({ answer: data.ask, page });
      };
    }
    under = () => Promise.resolve(page);
  } else {
    // Фон: спрашиваем открытое окно расширения (у Axiom оно одно); нет ответа — нет окна.
    let asked = 0;
    const waiting = new Map();
    if (channel) {
      channel.onmessage = ({ data }) => {
        const reply = data && waiting.get(data.answer);
        if (reply) reply(typeof data.page === 'string' ? data.page : '');
      };
    }
    under = () => new Promise((resolve) => {
      if (!channel) {
        resolve('');
        return;
      }
      const id = ++asked;
      const finish = (value) => {
        clearTimeout(timer);
        waiting.delete(id);
        resolve(value);
      };
      const timer = setTimeout(() => finish(''), 500);
      waiting.set(id, finish);
      channel.postMessage({ ask: id });
    });
  }

  const answer = async (wanted, ask) => {
    const info = Object.assign({}, wanted);
    // Окон «normal» в WebView2 нет: вкладки Axiom — окна «popup».
    const normal = info.windowType === 'normal';
    if (normal) delete info.windowType;
    const list = await ask(info);
    const current = info.currentWindow === true || info.lastFocusedWindow === true
      || info.windowId === CURRENT;
    const focused = page !== null || list.some(stray);
    if (current && focused && (info.active === true || info.highlighted === true)) {
      const target = await under();
      if (target) {
        const rest = Object.assign({}, info);
        delete rest.currentWindow;
        delete rest.lastFocusedWindow;
        if (rest.windowId === CURRENT) delete rest.windowId;
        const all = await ask(rest);
        const tab = all.find((item) => item.url === target)
          || all.find((item) => item.url && bare(item.url) === bare(target));
        if (tab) return [tab];
      }
    }
    // Окно расширения в Chrome — не вкладка и уж точно не окно «normal».
    return normal ? list.filter((tab) => !isPopup(tab)) : list;
  };

  const wrap = (namespace, promised) => {
    const query = namespace && namespace.query;
    if (typeof query !== 'function') return;
    const ask = (info) => (promised
      ? Promise.resolve(query.call(namespace, info)).then((list) => list || [])
      : new Promise((resolve, reject) => {
        query.call(namespace, info, (list) => {
          const error = api.runtime.lastError;
          if (error) reject(error); else resolve(list || []);
        });
      }));
    namespace.query = function (info, callback) {
      const wanted = info && typeof info === 'object' ? info : null;
      if (!wanted || (wanted.windowType !== 'normal' && wanted.currentWindow !== true
        && wanted.lastFocusedWindow !== true && wanted.windowId !== CURRENT)) {
        return query.apply(this, arguments);
      }
      const found = answer(wanted, ask);
      if (typeof callback !== 'function') return found;
      found.then(callback, () => query.call(namespace, info, callback));
    };
  };
  wrap(tabs, false);
  // `browser.*` (расширения для Firefox) в WebView2 — отдельный объект с промисами.
  const other = globalThis.browser && globalThis.browser.tabs;
  if (other && other !== tabs) wrap(other, true);
})();
