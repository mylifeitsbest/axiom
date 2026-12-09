// Axiom: фоновая часть расширения из магазина Firefox. Две вещи, которые в Firefox
// есть, а в движке Chromium называются иначе или отсутствуют.
(() => {
  const api = globalThis.browser;
  if (!api) return;
  const modern = chrome.runtime.getManifest().manifest_version >= 3;
  const define = (name, value) => {
    try {
      Object.defineProperty(api, name, { value, configurable: true });
    } catch {}
  };
  const silent = { addListener() {}, removeListener() {}, hasListener: () => false };

  // browser.menus — в Chromium то же самое называется contextMenus и не знает мест только
  // Firefox (вкладка, закладка, меню «Инструменты») и значков пунктов.
  const native = api.contextMenus;
  if (native && !api.menus) {
    const known = new Set(['all', 'page', 'frame', 'selection', 'link', 'editable', 'image', 'video', 'audio',
      ...(modern ? ['action'] : ['browser_action', 'page_action'])]);
    const place = (context) => {
      if (context === 'password') return 'editable';
      if (modern && (context === 'browser_action' || context === 'page_action')) return 'action';
      if (!modern && context === 'action') return 'browser_action';
      return context;
    };
    const clean = (properties) => {
      if (!properties || typeof properties !== 'object') return properties;
      const out = { ...properties };
      delete out.icons;
      delete out.command;
      delete out.viewTypes;
      if (Array.isArray(out.contexts)) out.contexts = [...new Set(out.contexts.map(place))].filter((c) => known.has(c));
      return out;
    };
    define('menus', {
      ACTION_MENU_TOP_LEVEL_LIMIT: 6,
      ContextType: native.ContextType,
      ItemType: native.ItemType,
      create(properties, callback) {
        const item = clean(properties);
        // Пункт только для мест Firefox: в Axiom ему негде появиться.
        if (Array.isArray(item?.contexts) && !item.contexts.length) {
          if (typeof callback === 'function') setTimeout(callback);
          return item.id;
        }
        return native.create(item, callback);
      },
      update: (id, properties) => native.update(id, clean(properties)),
      remove: (id) => native.remove(id),
      removeAll: () => native.removeAll(),
      refresh: () => Promise.resolve(),
      getTargetElement: () => null,
      overrideContext() {},
      onClicked: native.onClicked,
      onShown: silent,
      onHidden: silent,
    });
  }

  // browser.contentScripts.register — скрипты для сайтов, заданные на ходу (так uBlock Origin
  // внедряет скриптлеты). В Manifest V2 у Chromium такого нет: вставляем их сами через
  // tabs.executeScript, когда подходящий фрейм начинает загрузку. Скрипт для самой страницы
  // (world: 'MAIN') — элементом <script>; сайт, запрещающий встроенные скрипты, его не пустит.
  const tabs = chrome.tabs;
  if (!api.contentScripts && tabs && typeof tabs.executeScript === 'function') {
    const registered = new Set();
    const escape = (text) => text.replace(/[.+?^${}()|[\]\\]/g, '\\$&');
    const pattern = (match) => {
      if (match === '<all_urls>') return /^(?:https?|wss?|ftp|file):/;
      const parts = /^(\*|https?|wss?|ftp|file):\/\/([^/]*)(\/.*)$/.exec(match);
      if (!parts) return null;
      const scheme = parts[1] === '*' ? 'https?' : parts[1];
      const host = parts[2] === '*' ? '[^/]*'
        : parts[2].startsWith('*.') ? `(?:[^/]*\\.)?${escape(parts[2].slice(2))}` : escape(parts[2]);
      const path = parts[3].split('*').map(escape).join('.*');
      return new RegExp(`^${scheme}://${host}(?::\\d+)?${path}$`);
    };
    const test = (patterns, url) => patterns.some((p) => p && p.test(url));
    const main = (code) => `(() => { const s = document.createElement('script'); s.textContent = ${JSON.stringify(code)};`
      + ' (document.head || document.documentElement).append(s); s.remove(); })();';
    const quiet = () => void chrome.runtime.lastError;
    const inject = (tabId, frameId, url) => {
      for (const entry of registered) {
        if (frameId !== 0 && !entry.allFrames) continue;
        if (!test(entry.matches, url) || test(entry.excludeMatches, url)) continue;
        const where = { frameId, runAt: entry.runAt, matchAboutBlank: entry.matchAboutBlank };
        for (const css of entry.css) tabs.insertCSS(tabId, { ...css, ...where }, quiet);
        for (const js of entry.js) {
          if (entry.world === 'MAIN' && js.code) tabs.executeScript(tabId, { code: main(js.code), ...where }, quiet);
          else if (entry.world !== 'MAIN') tabs.executeScript(tabId, { ...js, ...where }, quiet);
        }
      }
    };
    let listening = false;
    const listen = () => {
      if (listening) return;
      listening = true;
      if (chrome.webNavigation) {
        chrome.webNavigation.onCommitted.addListener((d) => inject(d.tabId, d.frameId, d.url));
      } else {
        tabs.onUpdated.addListener((tabId, change, tab) => {
          if (change.status === 'loading' && tab.url) inject(tabId, 0, tab.url);
        });
      }
    };
    const files = (list) => (Array.isArray(list) ? list : [])
      .map((item) => (item.file ? { file: item.file } : typeof item.code === 'string' ? { code: item.code } : null))
      .filter(Boolean);
    define('contentScripts', {
      register(options) {
        const entry = {
          matches: (options.matches || []).map(pattern),
          excludeMatches: (options.excludeMatches || []).map(pattern),
          js: files(options.js),
          css: files(options.css),
          allFrames: !!options.allFrames,
          matchAboutBlank: !!(options.matchAboutBlank || options.matchOriginAsFallback),
          runAt: options.runAt || 'document_idle',
          world: options.world,
        };
        registered.add(entry);
        listen();
        return Promise.resolve({
          unregister() {
            registered.delete(entry);
            return Promise.resolve();
          },
        });
      },
    });
  }
})();
