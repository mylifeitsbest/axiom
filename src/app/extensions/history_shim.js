// Axiom: chrome.history на страницах расширения — история самого браузера, а не движка
// (см. history.rs). Только расширению, которое объявило разрешение history; браузер
// всё равно проверяет это сам и отвечает только его страницам.
(() => {
  if (location.protocol !== 'chrome-extension:') return;
  const api = globalThis.chrome;
  const webview = api && api.webview;
  if (!webview || typeof webview.postMessage !== 'function') return;
  let permissions;
  try {
    permissions = api.runtime.getManifest().permissions;
  } catch {
    return;
  }
  if (!Array.isArray(permissions) || !permissions.includes('history')) return;

  const post = webview.postMessage.bind(webview);
  const pending = new Map();
  const listeners = { visited: new Set(), removed: new Set() };
  let seq = 0;
  webview.addEventListener('message', (event) => {
    const message = event.data;
    if (!message || typeof message !== 'object' || message.axiomHistory !== 1) return;
    if (typeof message.event === 'string') {
      for (const listener of [...(listeners[message.event] || [])]) {
        try {
          listener(message.data);
        } catch (error) {
          console.error(error);
        }
      }
      return;
    }
    const call = pending.get(message.id);
    if (!call) return;
    pending.delete(message.id);
    if (typeof message.error === 'string') call.reject(new Error(message.error));
    else call.resolve(message.result);
  });

  // Неверные аргументы — исключение сразу, как у Chrome.
  const fail = (method, text) => {
    throw new TypeError(`Error in invocation of history.${method}: ${text}`);
  };
  const details = (method, value) => {
    if (!value || typeof value !== 'object') fail(method, 'details must be an object.');
    return value;
  };
  const time = (method, value, name, required) => {
    if (value === undefined && !required) return undefined;
    if (typeof value !== 'number' || !Number.isFinite(value)) fail(method, `${name} must be a number.`);
    return value;
  };
  const url = (method, value) => {
    const given = details(method, value);
    if (typeof given.url !== 'string') fail(method, 'url must be a string.');
    return { url: given.url };
  };
  const check = {
    search(value) {
      const query = details('search', value);
      if (typeof query.text !== 'string') fail('search', 'text must be a string.');
      const maxResults = time('search', query.maxResults, 'maxResults', false);
      if (maxResults !== undefined && maxResults < 0) fail('search', 'maxResults must be at least 0.');
      return {
        text: query.text,
        startTime: time('search', query.startTime, 'startTime', false),
        endTime: time('search', query.endTime, 'endTime', false),
        maxResults,
      };
    },
    getVisits: (value) => url('getVisits', value),
    addUrl(value) {
      const given = url('addUrl', value);
      if (typeof value.title === 'string') given.title = value.title;
      return given;
    },
    deleteUrl: (value) => url('deleteUrl', value),
    deleteRange(value) {
      const range = details('deleteRange', value);
      return {
        startTime: time('deleteRange', range.startTime, 'startTime', true),
        endTime: time('deleteRange', range.endTime, 'endTime', true),
      };
    },
    deleteAll: () => undefined,
  };
  // Списки при ошибке — пустые: runtime.lastError здесь не выставить.
  const lists = new Set(['search', 'getVisits']);

  // Как в Chrome: обещание, а если последний аргумент — функция, ещё и колбэк.
  const method = (name) => function (...args) {
    const callback = typeof args[args.length - 1] === 'function' ? args.pop() : null;
    const request = check[name](args[0]);
    const result = new Promise((resolve, reject) => {
      seq += 1;
      pending.set(seq, { resolve, reject });
      post(JSON.stringify({ axiomHistory: 1, id: seq, method: name, args: request }));
    });
    if (!callback) return result;
    result.then(
      (value) => (value === undefined || value === null ? callback() : callback(value)),
      (error) => {
        console.error(error);
        if (lists.has(name)) callback([]);
        else callback();
      },
    );
    return undefined;
  };
  const event = (name) => ({
    addListener(listener) {
      if (typeof listener === 'function') listeners[name].add(listener);
    },
    removeListener(listener) {
      listeners[name].delete(listener);
    },
    hasListener: (listener) => listeners[name].has(listener),
    hasListeners: () => listeners[name].size > 0,
  });

  const history = {
    search: method('search'),
    getVisits: method('getVisits'),
    addUrl: method('addUrl'),
    deleteUrl: method('deleteUrl'),
    deleteRange: method('deleteRange'),
    deleteAll: method('deleteAll'),
    onVisited: event('visited'),
    onVisitRemoved: event('removed'),
  };
  const define = (target, name, value) => {
    try {
      Object.defineProperty(target, name, { value, configurable: true, enumerable: true, writable: true });
    } catch (error) {
      console.error('Axiom: chrome.history недоступен', error);
    }
  };
  // У движка свой chrome.history — по его собственной истории. Тот же объект страница
  // видит и как browser.history. Сам chrome.history Chromium вешает заново всякий раз,
  // когда меняется набор расширений, но объект API у страницы один и тот же: меняем
  // его содержимое, а не его самого.
  const native = api.history;
  if (native && typeof native === 'object') {
    for (const [name, value] of Object.entries(history)) define(native, name, value);
    return;
  }
  history.TransitionType = Object.freeze({
    LINK: 'link',
    TYPED: 'typed',
    AUTO_BOOKMARK: 'auto_bookmark',
    AUTO_SUBFRAME: 'auto_subframe',
    MANUAL_SUBFRAME: 'manual_subframe',
    GENERATED: 'generated',
    AUTO_TOPLEVEL: 'auto_toplevel',
    FORM_SUBMIT: 'form_submit',
    RELOAD: 'reload',
    KEYWORD: 'keyword',
    KEYWORD_GENERATED: 'keyword_generated',
  });
  for (const namespace of new Set([api, globalThis.browser])) {
    if (namespace && typeof namespace === 'object') define(namespace, 'history', history);
  }
})();
