//! «Тёмные сайты принудительно» (WebView2, флаг `WebContentsForceDark`).
//!
//! Chromium затемняет всё светлое на странице, даже если страница и так тёмная:
//! на YouTube в тёмной теме белые ползунок громкости и кнопки становились чёрными
//! и пропадали на тёмном видео. Скрипт в каждом фрейме вкладки выводит из
//! затемнения через `color-scheme: only light`, способ отказа, который Chromium
//! уважает, две вещи:
//! - страницу, у которой фон уже тёмный: её и показываем такой, какой её сделал сайт;
//! - область видеоплеера: кнопки поверх видео остаются своего цвета и на светлых сайтах.
//!
//! Страницы со своей тёмной темой (`color-scheme: dark`) Chromium и так не трогает,
//! их скрипт тоже не трогает.

/// Скрипт для вкладок; подключается, только когда затемнение включено.
#[cfg_attr(not(windows), allow(dead_code))]
pub const PAGE_SCRIPT: &str = r#"(() => {
  const D = document;
  const OFF = 'only light';
  // Ниже этой яркости фона (0…1) страница считается тёмной.
  const DARK = 0.35;
  const wait = setTimeout;
  const quiet = (f) => { try { return f(); } catch {} };
  const style = (el) => getComputedStyle(el);
  const up = (el) => el.parentElement || (el.parentNode instanceof ShadowRoot ? el.parentNode.host : null);
  // Отказ уже действует или у страницы своя тёмная тема.
  const handled = (el) => /dark|only/.test(style(el).colorScheme);
  // Свойство style некоторые сайты у своих элементов подменяют (YouTube): берём настоящее.
  const native = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'style')?.get;
  const css = (el) => {
    const s = native && el instanceof HTMLElement ? Reflect.apply(native, el, []) : el.style;
    return s instanceof CSSStyleDeclaration ? s : null;
  };
  // Наш отказ в атрибуте style (браузер записывает его как «light only»).
  const ours = (el) => /^(only light|light only)$/.test(css(el)?.getPropertyValue('color-scheme'));

  // Яркость цвета от 0 до 1; null — прозрачный.
  let pen;
  const brightness = (color) => {
    let rgba;
    const m = /^rgba?\(([^)]*)\)$/.exec(color);
    if (m) {
      rgba = m[1].split(/[\s,/]+/).filter(Boolean).map(parseFloat);
    } else {
      // oklch(), color(srgb …) и прочие — через холст.
      pen ||= new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true });
      pen.clearRect(0, 0, 1, 1);
      pen.fillStyle = color;
      pen.fillRect(0, 0, 1, 1);
      const d = pen.getImageData(0, 0, 1, 1).data;
      rgba = [d[0], d[1], d[2], d[3] / 255];
    }
    const [r, g, b, a = 1] = rgba;
    if (!(a >= 0.5)) return null;
    return (0.299 * r + 0.587 * g + 0.114 * b) / 255;
  };
  const bg = (el) => (el ? brightness(style(el).backgroundColor) : null);

  // ---------- видеоплеер ----------
  // Плеер — предки видео размером с него (с поправкой на чёрные полосы); на каждого
  // ставим отказ: кнопки лежат поверх видео внутри такого блока, а при смене режима
  // сайт может переложить плеер в другое место страницы.
  const player = (video) => {
    if (video?.localName !== 'video' || handled(video)) return;
    const v = video.getBoundingClientRect();
    if (v.width < 120 || v.height < 70) return;
    const maxW = Math.max(v.width, (v.height * 16) / 9) * 1.1 + 4;
    const maxH = Math.max(v.height, (v.width * 9) / 16) * 1.1 + 4;
    for (let el = up(video); el && el !== D.body && el !== D.documentElement; el = up(el)) {
      const r = el.getBoundingClientRect();
      if (r.width > maxW || r.height > maxH) break;
      const covers = r.width >= v.width - 2 && r.height >= v.height - 2;
      const s = css(el);
      if (covers && s && !s.getPropertyValue('color-scheme')) {
        s.setProperty('color-scheme', OFF, 'important');
      }
    }
  };
  for (const type of ['loadedmetadata', 'play', 'playing']) {
    addEventListener(type, (e) => quiet(() => player(e.composedPath()[0])), true);
  }

  // ---------- страница с уже тёмным фоном ----------
  // Фон страницы — у <html>, а если он прозрачный, у <body> (так его рисует и браузер).
  // Нет и там — у обёртки на всю страницу: вверх от точки внизу посередине.
  const pageBrightness = () => {
    const direct = bg(D.documentElement) ?? bg(D.body);
    if (direct !== null) return direct;
    for (let el = D.elementFromPoint(innerWidth / 2, innerHeight - 4); el; el = up(el)) {
      const b = bg(el);
      if (b !== null) return b;
    }
    return null;
  };
  const dark = () => {
    const b = pageBrightness();
    return b !== null && b < DARK;
  };
  let root = false;
  const decide = () => {
    const html = D.documentElement;
    const s = html && css(html);
    if (!s) return;
    // Страница переписала атрибут style и стёрла наш отказ.
    if (root && !ours(html)) root = false;
    if (root) {
      if (!dark()) {
        s.removeProperty('color-scheme');
        root = false;
        // Страница стала светлой: её плееры теперь затемнялись бы.
        for (const video of D.querySelectorAll('video')) player(video);
      }
    } else if (!s.getPropertyValue('color-scheme') && !handled(html) && dark()) {
      s.setProperty('color-scheme', OFF, 'important');
      root = true;
      // Тёмным фон бывает только из-за самого затемнения (системные цвета): тогда вернуть.
      if (!dark()) {
        s.removeProperty('color-scheme');
        root = false;
      }
    }
    watcher.takeRecords();
  };
  let timer = 0;
  const later = () => {
    if (!timer) timer = wait(() => { timer = 0; quiet(decide); }, 250);
  };
  // Тему сайты меняют атрибутами <html> и <body> (класс, dark, data-theme…).
  const watcher = new MutationObserver(later);
  const start = () => {
    quiet(() => {
      watcher.observe(D.documentElement, { attributes: true });
      if (D.body) watcher.observe(D.body, { attributes: true });
    });
    quiet(decide);
  };
  if (D.readyState === 'loading') D.addEventListener('DOMContentLoaded', start, { once: true });
  else start();
  addEventListener('load', () => { later(); wait(later, 2000); }, { once: true });
  quiet(() => matchMedia('(prefers-color-scheme: dark)').addEventListener('change', later));
})();"#;
