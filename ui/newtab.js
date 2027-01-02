'use strict';
// Новая вкладка: часы, поиск, плитки сайтов, а в пустом профиле — перенос
// закладок и пара сочетаний клавиш. Живёт в webview интерфейса, IPC здесь есть.
// Подсказки поиска общие с адресной строкой (app.js): тот же список и те же клавиши.
//
// Плитки собирает Rust (storage/pinned.rs): сначала закреплённые, на своих местах,
// потом самые посещаемые сайты из истории, если их не выключили («Настройки → Главная»
// или меню плитки). Пока закреплены не все, последнее место — плитка «+» («Добавить сайт»).
// Правый щелчок по плитке — её меню: закрепить, открепить, изменить, убрать.
function createNewtab(ax) {
  const $ = (s) => document.querySelector(s);
  const field = $('#ntSearch');
  const input = $('#ntInput');
  const tilesEl = $('#tiles');
  const emptyEl = $('#ntEmpty');
  const undoEl = $('#ntUndo');
  const weatherEl = $('#ntWeather');
  const calendarEl = $('#ntCalendar');
  let blank = false;
  const MAX_TILES = 8;
  let shown = false;
  // Плитки, как их прислал Rust: url, title, pinned.
  let sites = [];
  const widgetKey = 'axiom.newtab.widgets';
  let widgets = { weather: true, calendar: true, city: '', weatherSource: 'open-meteo', calendarSize: 'normal', urls: [] };
  try { widgets = { ...widgets, ...JSON.parse(localStorage.getItem(widgetKey) || '{}') }; } catch { /* defaults */ }
  const saveWidgets = () => { try { localStorage.setItem(widgetKey, JSON.stringify(widgets)); } catch { /* без памяти тоже работает */ } };
  function renderCalendar() {
    const now = new Date(), y = now.getFullYear(), m = now.getMonth();
    const offset = (new Date(y, m, 1).getDay() + 6) % 7, days = new Date(y, m + 1, 0).getDate();
    const thursday = new Date(Date.UTC(y, m, now.getDate()));
    thursday.setUTCDate(thursday.getUTCDate() + 4 - (thursday.getUTCDay() || 7));
    const week = Math.ceil((((thursday - new Date(Date.UTC(thursday.getUTCFullYear(), 0, 1))) / 86400000) + 1) / 7);
    let dots = '<span class="nt-date-dots" aria-label="Дни текущего месяца">';
    for (const day of ['Пн','Вт','Ср','Чт','Пт','Сб','Вс']) dots += '<span>' + day + '</span>';
    for (let i = 0; i < offset; i++) dots += '<i class="blank"></i>';
    for (let d = 1; d <= days; d++) dots += '<i class="' + (d === now.getDate() ? 'today' : '') + '">' + d + '</i>';
    calendarEl.querySelector('[data-calendar-body]').innerHTML = '<div class="nt-date-copy"><span>' + now.toLocaleDateString('ru-RU', { weekday: 'long' }).toUpperCase() + '</span><strong>' + now.toLocaleDateString('ru-RU', { day: 'numeric', month: 'long', year: 'numeric' }) + '</strong><small>Неделя ' + week + '</small><time>' + now.toLocaleTimeString('ru-RU', {hour:'2-digit',minute:'2-digit'}) + '</time></div>' + dots + '</span>';
    calendarEl.dataset.size = widgets.calendarSize;
  }
  let forecast = [], forecastZone, forecastMode = 'today';
  const weatherIcon = (code = '') => /thunder/.test(code) ? '⛈' : /snow|sleet/.test(code) ? '❄' : /rain/.test(code) ? '☂' : /fog/.test(code) ? '≋' : /clearsky/.test(code) ? '☀' : /fair|partlycloudy/.test(code) ? '⛅' : '☁';
  const fmt = (n, digits = 0) => Number.isFinite(n) ? n.toFixed(digits) : '—';
  const tabs = document.createElement('div'); tabs.className = 'nt-forecast-tabs';
  tabs.innerHTML = '<button data-mode="today" class="selected">Сегодня</button><button data-mode="week">Неделя</button>';
  const list = document.createElement('div'); list.className = 'nt-forecast-list';
  const details = document.createElement('div'); details.className = 'nt-weather-details';
  weatherEl.querySelector('.nt-weather-body').append(details);
  weatherEl.append(tabs, list);
  tabs.addEventListener('click', e => { if (!e.target.dataset.mode) return; forecastMode = e.target.dataset.mode; renderForecast(); });
  function renderForecast() {
    tabs.querySelectorAll('button').forEach(b => b.classList.toggle('selected', b.dataset.mode === forecastMode));
    const day = date => date.toLocaleDateString('en-CA', {timeZone:forecastZone});
    const today = day(new Date());
    const rows = forecastMode === 'today' ? forecast.filter(s => day(new Date(s.time)) === today) : forecast.filter((s, i, all) => i === 0 || day(new Date(s.time)) !== day(new Date(all[i - 1].time))).slice(0, 7);
    list.innerHTML = rows.map(s => {
      const d = s.data.instant.details, next = s.data.next_1_hours || s.data.next_6_hours || s.data.next_12_hours;
      const label = new Date(s.time).toLocaleString('ru-RU', forecastMode === 'today' ? {timeZone:forecastZone,hour:'2-digit',minute:'2-digit'} : {timeZone:forecastZone,weekday:'short',day:'numeric'});
      return '<div class="nt-forecast-row"><time>' + label + '</time><span class="nt-weather-symbol">' + weatherIcon(next?.summary?.symbol_code) + '</span><span>' + fmt(d.air_temperature) + '°</span><span title="Осадки за ' + (s.data.next_1_hours ? '1 час' : s.data.next_6_hours ? '6 часов' : '12 часов') + '">' + fmt(next?.details?.precipitation_amount, 1) + ' мм</span><span>' + fmt(d.wind_speed, 1) + ' м/с</span><span style="display:inline-block;transform:rotate(' + ((d.wind_from_direction || 0) + 180) + 'deg)">↑</span></div>';
    }).join('') || '<p>Нет прогноза на оставшуюся часть дня</p>';
  }
  let weatherBusy = false, weatherNext = 0, weatherKey = '';
  async function jsonWeather(url) {
    const response = await fetch(url, { credentials: 'omit', signal: AbortSignal.timeout(15000) });
    if (!response.ok) throw new Error('HTTP ' + response.status);
    return response.json();
  }
  async function loadWeather() {
    const place = weatherEl.querySelector('[data-weather-place]'), temp = weatherEl.querySelector('[data-weather-temp]'), note = weatherEl.querySelector('[data-weather-note]');
    if (!widgets.city || !widgets.weather || document.documentElement.hasAttribute('data-incognito')) return;
    if (weatherBusy || (weatherKey === widgets.city && Date.now() < weatherNext)) return;
    weatherBusy = true;
    const city = widgets.city;
    weatherKey = city;
    weatherNext = Date.now() + 60000;
    place.textContent = city; note.textContent = 'Загрузка MET Norway…';
    try {
      const geo = await jsonWeather('https://geocoding-api.open-meteo.com/v1/search?name=' + encodeURIComponent(city) + '&count=1&language=ru&format=json');
      const hit = geo.results?.[0]; if (!hit) throw new Error('Город не найден');
      const data = await jsonWeather('https://api.met.no/weatherapi/locationforecast/2.0/compact?lat=' + hit.latitude.toFixed(4) + '&lon=' + hit.longitude.toFixed(4));
      const degrees = data.properties?.timeseries?.[0]?.data?.instant?.details?.air_temperature;
      if (!Number.isFinite(degrees)) throw new Error('Нет температуры в ответе');
      if (city !== widgets.city || !widgets.weather) return;
      forecastZone = hit.timezone || undefined;
      forecast = data.properties.timeseries.filter(s => Date.parse(s.time) >= Date.now() - 3600000);
      const current = forecast[0]?.data || data.properties.timeseries[0].data;
      const values = current.instant.details;
      const next = current.next_1_hours || current.next_6_hours;
      const t = values.air_temperature, v = values.wind_speed;
      const apparent = t <= 10 && v > 1.34 ? 13.12 + 0.6215*t - 11.37*Math.pow(v*3.6,0.16) + 0.3965*t*Math.pow(v*3.6,0.16) : t;
      details.innerHTML = '<div title="Расчётное охлаждение ветром">Ощущается ≈ <b>' + fmt(apparent) + '°C</b></div><div>Осадки <b>' + fmt(next?.details?.precipitation_amount,1) + ' мм</b></div><div>Ветер <b>' + fmt(v,1) + ' м/с</b></div>';
      renderForecast();
      temp.textContent = weatherIcon(next?.summary?.symbol_code) + ' ' + fmt(t) + '°C'; place.textContent = hit.name;
      note.textContent = 'MET Norway · ' + new Date().toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit' });
      weatherNext = Date.now() + 3600000;
    } catch (error) { note.textContent = 'Погода: ' + error.message; }
    finally { weatherBusy = false; }
  }
  const grid = $('#ntWidgets');
  const compact = $('[data-widget-compact]'), reset = $('[data-widget-reset]');
  const defaultOrder = () => ['weather', 'calendar', ...widgets.urls.map((_, i) => String(i))];
  function widgetOrder() {
    const ids = defaultOrder();
    const saved = Array.isArray(widgets.order) ? widgets.order : [];
    return [...new Set([...saved.filter(id => ids.includes(id)), ...ids])];
  }
  function arrange() {
    const order = widgetOrder();
    // Меняем только порядок отображения, чтобы не перезагружать iframe.
    for (const card of grid.children) card.style.order = order.indexOf(card.dataset.widget);
    grid.style.setProperty('--cards', grid.querySelectorAll('.nt-widget:not([hidden])').length);
    grid.classList.toggle('nt-compact', !!widgets.compact);
    compact.setAttribute('aria-pressed', String(!!widgets.compact));
    reset.hidden = order.join() === defaultOrder().join();
  }
  reset.onclick = () => { delete widgets.order; saveWidgets(); arrange(); };
  compact.onclick = () => { widgets.compact = !widgets.compact; saveWidgets(); arrange(); };
  function swapCards(a, b) {
    const order = widgetOrder();
    const i = order.indexOf(a.dataset.widget), j = order.indexOf(b.dataset.widget);
    [order[i], order[j]] = [order[j], order[i]];
    widgets.order = order;
    saveWidgets();
    arrange();
  }
  function movable(card, id) {
    card.dataset.widget = id;
    const head = card.querySelector('.nt-widget-head');
    const grip = document.createElement('button');
    grip.type = 'button';
    grip.className = 'nt-grip';
    grip.textContent = '⠿';
    grip.title = 'Перетащите на другую карточку или используйте стрелки';
    grip.setAttribute('aria-label', 'Переместить виджет ' + head.firstElementChild.textContent);
    head.prepend(grip);
    grip.onkeydown = e => {
      const step = { ArrowLeft:-1, ArrowUp:-1, ArrowRight:1, ArrowDown:1 }[e.key];
      if (!step) return;
      e.preventDefault();
      e.stopPropagation();
      const cards = [...grid.children].filter(c => !c.hidden).sort((a,b) => a.style.order - b.style.order);
      const other = cards[cards.indexOf(card) + step];
      if (other) { swapCards(card, other); grip.scrollIntoView({block:'nearest'}); }
    };
  }
  movable(weatherEl, 'weather');
  movable(calendarEl, 'calendar');
  const scroller = $('#newtab');
  let drag;
  function targetAt(x, y) {
    return [...grid.children].find(c => {
      const r = c.getBoundingClientRect();
      return c !== drag.card && !c.hidden && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
    });
  }
  function trackDrag() {
    const {x,y} = drag;
    const bounds = scroller.getBoundingClientRect();
    if (y < bounds.top + 44) scroller.scrollTop -= 12;
    else if (y > bounds.bottom - 44) scroller.scrollTop += 12;
    const target = targetAt(x, y);
    if (target !== drag.target) {
      drag.target?.classList.remove('nt-drop');
      target?.classList.add('nt-drop');
      drag.target = target;
    }
    drag.frame = requestAnimationFrame(trackDrag);
  }
  function stopDrag() {
    if (!drag) return;
    cancelAnimationFrame(drag.frame);
    drag.card.classList.remove('nt-picked');
    drag.target?.classList.remove('nt-drop');
    grid.classList.remove('nt-moving');
    if (grid.hasPointerCapture(drag.id)) grid.releasePointerCapture(drag.id);
    drag = null;
  }
  grid.onpointerdown = e => {
    const head = e.target.closest('.nt-widget-head');
    if (!head || drag || e.button !== 0 || e.target.closest('button:not(.nt-grip)')) return;
    grid.setPointerCapture(e.pointerId);
    drag = {card:head.parentElement, id:e.pointerId, x:e.clientX, y:e.clientY};
  };
  grid.onpointermove = e => {
    if (!drag || drag.id !== e.pointerId) return;
    if (!drag.frame && Math.hypot(e.clientX-drag.x, e.clientY-drag.y) < 5) return;
    drag.x = e.clientX;
    drag.y = e.clientY;
    if (!drag.frame) {
      grid.classList.add('nt-moving');
      drag.card.classList.add('nt-picked');
      trackDrag();
    }
  };
  grid.onpointerup = e => {
    if (!drag || drag.id !== e.pointerId) return;
    const target = drag.frame && targetAt(e.clientX, e.clientY);
    if (target) swapCards(drag.card, target);
    stopDrag();
  };
  grid.onlostpointercapture = grid.onpointercancel = stopDrag;
  window.addEventListener('blur', stopDrag);
  window.addEventListener('keydown', e => { if (e.key === 'Escape') stopDrag(); });
  let urlsKey = '';
  function renderUrlWidgets() {
    const urls = shown && !blank && !document.documentElement.hasAttribute('data-incognito') ? widgets.urls : [];
    const key = JSON.stringify(urls);
    if (key === urlsKey) return arrange();
    stopDrag();
    urlsKey = key;
    document.querySelectorAll('.nt-url-widget').forEach(e => e.remove());
    urls.forEach((url, i) => {
      const el = document.createElement('section');
      el.className = 'nt-widget nt-url-widget';
      const head = document.createElement('div'); head.className = 'nt-widget-head';
      const open = document.createElement('button'); open.textContent = new URL(url).hostname + ' ↗';
      open.onclick = () => ax.send({ cmd: 'new_tab', input: url });
      const remove = document.createElement('button'); remove.textContent = '×'; remove.title = 'Удалить виджет';
      remove.onclick = () => {
        widgets.order = widgetOrder().filter(id => id !== String(i)).map(id => Number(id) > i ? String(Number(id)-1) : id);
        widgets.urls.splice(i, 1);
        saveWidgets();
        renderUrlWidgets();
      };
      head.append(open, remove);
      const frame = document.createElement('iframe');
      frame.title = 'Интернет-виджет'; frame.referrerPolicy = 'no-referrer';
      frame.setAttribute('sandbox', 'allow-scripts allow-same-origin allow-forms');
      const hint = document.createElement('small');
      hint.textContent = 'Если сайт запрещает встраивание, откройте его кнопкой ↗.';
      frame.src = url;
      el.append(head, frame, hint);
      movable(el, String(i));
      grid.append(el);
    });
    arrange();
  }
  function renderWidgets() {
    if (blank) { renderUrlWidgets(); return; }
    weatherEl.hidden = document.documentElement.hasAttribute('data-incognito');
    calendarEl.hidden = !widgets.calendar;
    if (widgets.calendar) renderCalendar();
    renderUrlWidgets();
    if (shown) loadWeather();
  }
  weatherEl.querySelector('[data-weather-settings]').addEventListener('click', () => {
    const city = prompt('Город для MET Norway. Оставьте пустым, чтобы выключить погоду:', widgets.city || '');
    if (city === null) return;
    widgets.city = city.trim().slice(0, 100); widgets.weather = !!widgets.city;
    weatherNext = 0; saveWidgets();
    if (!widgets.weather) {
      weatherEl.querySelector('[data-weather-temp]').textContent = '—';
      weatherEl.querySelector('[data-weather-place]').textContent = 'Погода выключена';
      weatherEl.querySelector('[data-weather-note]').textContent = 'Настройте город через ⚙';
    }
    renderWidgets();
  });
  calendarEl.querySelector('[data-calendar-settings]').addEventListener('click', () => {
    const size = prompt('Размер календаря: 1 — компактный, 2 — обычный, 3 — крупный', ({small:'1',normal:'2',large:'3'})[widgets.calendarSize] || '2');
    if (size === null) return;
    widgets.calendarSize = ({'1':'small','2':'normal','3':'large'})[size.trim()] || 'normal';
    saveWidgets(); renderCalendar();
  });
  function validWidgetUrl(value) {
    try { const url = new URL(value); return url.protocol === 'https:' && !url.username && !url.password ? url.href : null; } catch { return null; }
  }
  widgets.urls = Array.isArray(widgets.urls) ? widgets.urls.map(validWidgetUrl).filter(Boolean).slice(0, 8) : [];
  $('[data-widget-add]').addEventListener('click', () => {
    const value = prompt('HTTPS-адрес страницы или embed-виджета (до 8):', 'https://');
    if (value === null) return;
    const url = validWidgetUrl(value);
    if (!url || widgets.urls.length >= 8) return;
    widgets.urls.push(url); saveWidgets(); renderWidgets();
  });

  // ---------- часы ----------
  const clock = $('#clock');
  const date = $('#date');
  let minute;
  function tick() {
    clearTimeout(minute);
    if (!shown) return;
    if (widgets.calendar) renderCalendar();
    const now = new Date();
    if (!clock.hidden) clock.textContent = now.toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit' });
    if (!date.hidden) date.textContent = now.toLocaleDateString('ru-RU', { weekday: 'long', day: 'numeric', month: 'long' });
    minute = setTimeout(tick, 60050 - (Date.now() % 60000));
  }

  // ---------- поиск ----------
  input.addEventListener('input', () => ax.sug.input(input));
  input.addEventListener('keydown', (e) => ax.sug.key(e));
  input.addEventListener('blur', () => ax.sug.hide());
  field.addEventListener('mousedown', (e) => { if (e.target !== input) { e.preventDefault(); input.focus(); } });

  // Начали печатать, а фокус не в поле (кликнули мимо, ушли Tab) — буквы идут в поиск.
  document.addEventListener('keydown', (e) => {
    if (!shown || e.defaultPrevented || e.isComposing || ax.blocked()) return;
    if (e.key.length !== 1 || e.ctrlKey || e.metaKey || e.altKey) return;
    const t = e.target;
    if (t.closest?.('input,textarea,select,[contenteditable]')) return;
    if (e.key === ' ' && t.closest?.('button')) return;
    focusSearch();
  });
  function focusSearch() {
    if (!shown) return;
    if (blank || field.hidden) ax.focusAddress();
    else input.focus({ preventScroll: true });
  }

  // ---------- плитки ----------
  // Есть ли у сайта значок: запоминаем, чтобы при следующем открытии
  // не мелькала буква, пока значок грузится из кэша.
  const ICONS_KEY = 'axiom.newtab.icons';
  let known = {};
  try { known = JSON.parse(localStorage.getItem(ICONS_KEY) || '{}') || {}; } catch { known = {}; }
  function remember(origin, ok) {
    if (known[origin] === ok) return;
    delete known[origin];
    known[origin] = ok;
    const keys = Object.keys(known);
    if (keys.length > 64) delete known[keys[0]];
    try { localStorage.setItem(ICONS_KEY, JSON.stringify(known)); } catch { /* без памяти тоже работает */ }
  }

  function color(host) {
    let h = 0;
    for (const ch of host) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
    return ax.colors[h % ax.colors.length];
  }

  function makeTile(site) {
    const u = new URL(site.url);
    const host = u.hostname.replace(/^www\./, '');
    const el = document.createElement('div');
    el.className = 'tile';
    el.dataset.url = site.url;
    el.innerHTML = `<button class="tile-go"><span class="plate" style="--f:${color(host)}"><b>${ax.esc((host[0] || '?').toUpperCase())}</b><i class="tile-pin">${icon('tack')}</i></span><span class="tl"></span></button>`
      + `<button class="tile-x">${icon('x')}</button>`;
    const plate = el.querySelector('.plate');
    if (/^https?:$/.test(u.protocol)) {
      const img = new Image();
      img.alt = '';
      img.draggable = false;
      img.decoding = 'async';
      const ok = () => {
        plate.classList.toggle('lo', img.naturalWidth > 0 && img.naturalWidth <= 16);
        plate.classList.add('ok');
        remember(u.origin, 1);
      };
      img.onload = ok;
      img.onerror = () => { img.remove(); plate.classList.remove('ok', 'now'); remember(u.origin, 0); };
      img.src = ax.iconSrc(u);
      // Значок уже в кэше или был в прошлый раз — сразу без буквы и без проявления.
      if (img.complete && img.naturalWidth) { plate.classList.add('now'); ok(); }
      else if (known[u.origin] === 1) plate.classList.add('ok', 'now');
      plate.append(img);
    }
    return el;
  }

  function setTitle(el, site) {
    const host = site.title || site.url;
    el.classList.toggle('pinned', !!site.pinned);
    el.querySelector('.tl').textContent = host;
    el.querySelector('.tile-go').title = site.pinned ? `${site.url}\nЗакреплён` : site.url;
    const x = el.querySelector('.tile-x');
    // У закреплённой плитки крестик только открепляет: частый сайт останется среди частых.
    x.title = site.pinned ? 'Открепить' : 'Убрать с новой вкладки';
    x.setAttribute('aria-label', site.pinned ? `Открепить ${host}` : `Убрать ${host} с новой вкладки`);
  }

  // Плитка «+»: добавить свой сайт по адресу. Стоит последней, пока закреплены не все.
  const addEl = document.createElement('div');
  addEl.className = 'tile tile-add';
  addEl.innerHTML = `<button class="tile-go" title="Добавить сайт на новую вкладку"><span class="plate">${icon('plus')}</span><span class="tl">Добавить</span></button>`;
  const pinnedCount = () => sites.filter((s) => s.pinned).length;
  const siteOf = (tile) => sites.find((s) => s.url === tile?.dataset.url);
  const hostOf = (url) => { try { return new URL(url).hostname.replace(/^www\./, ''); } catch { return url; } };
  // Своё название закреплённого сайта; пустое — под плиткой имя сайта, его и прислал Rust.
  const customTitle = (s) => (s.title === hostOf(s.url) ? '' : s.title);

  const tileEls = new Map();
  let tilesKey = null;
  // Плитки обновляются на каждое сообщение о вкладках: пересобираем их, только
  // когда поменялся сам список, и переиспользуем прежние элементы — иначе значки
  // загружались бы заново и на миг становились бледными.
  function renderTiles(all, animate) {
    const list = all.filter((s) => s && /^https?:\/\//.test(s.url)).slice(0, MAX_TILES);
    sites = list;
    const canAdd = pinnedCount() < MAX_TILES;
    const key = list.map((s) => `${s.url} ${s.title} ${s.pinned ? 1 : 0}`).join('\n') + (canAdd ? '\n+' : '');
    if (key === tilesKey) return;
    const live = animate && tilesKey !== null && ax.speed() > 0;
    tilesKey = key;
    const els = addEl.isConnected ? [...tileEls.values(), addEl] : [...tileEls.values()];
    const before = live ? new Map(els.map((el) => [el, el.getBoundingClientRect()])) : null;
    const keep = new Set(list.map((s) => s.url));
    for (const [url, el] of tileEls) if (!keep.has(url)) { tileEls.delete(url); el.remove(); }
    let prev = null;
    for (const s of list) {
      let el = tileEls.get(s.url);
      if (!el) {
        el = makeTile(s);
        tileEls.set(s.url, el);
        if (live) {
          el.classList.add('in');
          el.addEventListener('animationend', () => el.classList.remove('in'), { once: true });
        }
      }
      el.classList.remove('out');
      setTitle(el, s);
      const want = prev ? prev.nextElementSibling : tilesEl.firstElementChild;
      if (el !== want) tilesEl.insertBefore(el, want);
      prev = el;
    }
    if (canAdd) {
      const want = prev ? prev.nextElementSibling : tilesEl.firstElementChild;
      if (addEl !== want) tilesEl.insertBefore(addEl, want);
    } else {
      addEl.remove();
      if (edOpen() && !editing) closeEditor();
    }
    // Плитку, чьё меню открыто, убрали.
    if (menuOpen() && !menuTile?.isConnected) closeMenu();
    // Соседи убранной плитки плавно занимают её место.
    if (before) {
      for (const [el, a] of before) {
        if (!el.isConnected) continue;
        const b = el.getBoundingClientRect();
        const dx = a.left - b.left;
        const dy = a.top - b.top;
        if (dx || dy) el.animate([{ transform: `translate(${dx}px,${dy}px)` }, { transform: 'none' }], { duration: ax.ms(320), easing: 'cubic-bezier(.22,1,.36,1)' });
      }
    }
  }

  tilesEl.addEventListener('click', (e) => {
    const tile = e.target.closest('.tile');
    if (!tile || tile.classList.contains('out')) return;
    if (tile === addEl) { if (edOpen() && !editing) closeEditor(); else openEditor(null); return; }
    if (e.target.closest('.tile-x')) removeTile(tile);
    else if (e.target.closest('.tile-go')) ax.send({ cmd: 'navigate', input: tile.dataset.url });
  });
  // Средняя кнопка — в новой вкладке, как у ссылок.
  tilesEl.addEventListener('mousedown', (e) => { if (e.button === 1) e.preventDefault(); });
  tilesEl.addEventListener('auxclick', (e) => {
    const tile = e.target.closest('.tile');
    if (e.button !== 1 || !tile || tile === addEl || e.target.closest('.tile-x')) return;
    e.preventDefault();
    ax.send({ cmd: 'new_tab', input: tile.dataset.url });
  });
  tilesEl.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const tile = e.target.closest('.tile');
    if (!tile || tile === addEl || tile.classList.contains('out')) return;
    openMenu(tile, e.clientX, e.clientY);
  });

  // ---------- убрать или открепить плитку и «Вернуть» ----------
  let undoTimer;
  // Что сделать по «Вернуть».
  let undoFn = null;
  function removeTile(tile) {
    const url = tile.dataset.url;
    const name = tile.querySelector('.tl').textContent;
    const s = siteOf(tile);
    const pinned = !!s?.pinned;
    tile.classList.add('out');
    // Плитка тает, потом Rust присылает новый список: на её место встаёт следующий сайт.
    // Открепленный частый сайт вернётся на своё место среди частых.
    setTimeout(() => ax.send(pinned ? { cmd: 'unpin_site', url } : { cmd: 'hide_site', url, hidden: true }), ax.ms(180));
    // Если ответ не пришёл (сайт уже был убран), плитка не должна остаться невидимой.
    setTimeout(() => { if (tile.isConnected) tile.classList.remove('out'); }, ax.ms(180) + 1500);
    // «Вернуть» ставит закреплённый сайт на прежнее место с прежним названием.
    const undoCmd = pinned
      ? { cmd: 'pin_site', url, title: customTitle(s), at: sites.filter((x) => x.pinned).indexOf(s) }
      : { cmd: 'hide_site', url, hidden: false };
    showUndo(`${ax.esc(name)} ${pinned ? 'откреплён' : 'убран с новой вкладки'}`, () => ax.send(undoCmd));
  }
  // «Не показывать частые сайты»: все плитки из истории тают разом, остаются закреплённые и «+».
  // Включить их снова — «Вернуть» или «Настройки → Главная → Часто посещаемые сайты».
  function hideFrequent() {
    const gone = [...tileEls.values()].filter((el) => !siteOf(el)?.pinned);
    gone.forEach((el) => el.classList.add('out'));
    setTimeout(() => ax.setFrequent(false), ax.ms(180));
    setTimeout(() => gone.forEach((el) => { if (el.isConnected) el.classList.remove('out'); }), ax.ms(180) + 1500);
    showUndo('Частые сайты скрыты', () => ax.setFrequent(true));
  }
  function showUndo(html, fn) {
    undoFn = fn;
    undoEl.innerHTML = `<span>${html}</span><button data-undo>Вернуть</button>`;
    undoEl.classList.add('on');
    undoLater(9000);
  }
  function undoLater(after) {
    clearTimeout(undoTimer);
    undoTimer = setTimeout(hideUndo, after);
  }
  function hideUndo() {
    clearTimeout(undoTimer);
    undoEl.classList.remove('on');
    undoFn = null;
  }
  // Пока мышь на плашке, она не исчезает.
  undoEl.addEventListener('mouseenter', () => clearTimeout(undoTimer));
  undoEl.addEventListener('mouseleave', () => { if (undoFn) undoLater(3000); });
  undoEl.addEventListener('click', (e) => {
    if (!e.target.closest('[data-undo]') || !undoFn) return;
    const fn = undoFn;
    hideUndo();
    fn();
  });

  // ---------- меню плитки (правый щелчок) ----------
  // В стиле меню вкладки (ui/tabmenu.js): те же пункты, клавиши и подсветка.
  const menu = document.createElement('div');
  menu.className = 'dlp tabm ntm';
  menu.id = 'ntm';
  menu.setAttribute('role', 'menu');
  menu.setAttribute('aria-label', 'Плитка');
  document.getElementById('app').append(menu);
  let menuTile = null;
  let menuSel = -1;
  let menuAt = 0;
  const menuOpen = () => menu.classList.contains('on');
  // На Linux contextmenu приходит раньше mouseup, а прятанье страниц под меню
  // может дать blur и resize: первые доли секунды такое меню не закрывает.
  const menuSettling = () => performance.now() - menuAt < 400;

  function menuItems(s) {
    const head = { a: 'tab', ic: 'popout', t: 'Открыть в новой вкладке', k: 'Средняя кнопка' };
    if (s.pinned) {
      return [head, null, { a: 'edit', ic: 'pen', t: 'Изменить…' }, { a: 'unpin', ic: 'untack', t: 'Открепить' }];
    }
    return [
      head,
      null,
      { a: 'pin', ic: 'tack', t: 'Закрепить', off: pinnedCount() >= MAX_TILES },
      { a: 'hide', ic: 'x', t: 'Убрать с новой вкладки' },
      null,
      { a: 'nofreq', ic: 'clock', t: 'Не показывать частые сайты' },
    ];
  }

  function openMenu(tile, x, y) {
    const s = siteOf(tile);
    if (!s) return;
    closeEditor();
    menuAt = performance.now();
    menuTile?.classList.remove('ctx');
    menuTile = tile;
    tile.classList.add('ctx');
    menuSel = -1;
    menu.innerHTML = menuItems(s).map((it) => (!it
      ? '<i class="tm-sep" role="separator"></i>'
      : `<button class="tm-i" data-a="${it.a}" role="menuitem"${it.off ? ' disabled' : ''}><span class="tm-ic">${icon(it.ic)}</span><span class="tm-t">${it.t}</span>${it.k ? `<span class="tm-k">${it.k}</span>` : ''}</button>`)).join('');
    const was = menuOpen();
    menu.classList.add('on');
    if (!was) {
      menu.classList.add('anim');
      setTimeout(() => menu.classList.remove('anim'), ax.ms(400) + 50);
      ax.setOverlay('ntm', true);
    }
    // Целиком в окне: у правого края — левее, у нижнего — вверх.
    const w = menu.offsetWidth;
    const h = menu.offsetHeight;
    const down = y + 2 + h <= innerHeight - 8;
    menu.classList.toggle('up', !down);
    Object.assign(menu.style, {
      left: Math.max(8, Math.min(x, innerWidth - 8 - w)) + 'px',
      top: (down ? y + 2 : Math.max(8, y - 2 - h)) + 'px',
    });
  }

  function closeMenu() {
    if (!menuOpen()) return;
    if (menu.contains(document.activeElement)) document.activeElement.blur();
    menu.classList.remove('on');
    menuTile?.classList.remove('ctx');
    menuTile = null;
    ax.setOverlay('ntm', false);
  }

  function runMenu(a) {
    const tile = menuTile;
    const s = siteOf(tile);
    closeMenu();
    if (!s) return;
    if (a === 'tab') ax.send({ cmd: 'new_tab', input: s.url });
    else if (a === 'pin') ax.send({ cmd: 'pin_site', url: s.url });
    else if (a === 'edit') openEditor(tile);
    else if (a === 'unpin' || a === 'hide') removeTile(tile);
    else if (a === 'nofreq') hideFrequent();
  }

  const menuButtons = () => Array.from(menu.querySelectorAll('.tm-i:not([disabled])'));
  function menuHighlight() {
    menuButtons().forEach((b, i) => b.classList.toggle('on', i === menuSel));
  }
  menu.addEventListener('mousedown', (e) => e.preventDefault());
  menu.addEventListener('contextmenu', (e) => e.preventDefault());
  menu.addEventListener('click', (e) => {
    const b = e.target.closest('.tm-i');
    if (b && !b.disabled) runMenu(b.dataset.a);
  });
  menu.addEventListener('mousemove', (e) => {
    const b = e.target.closest('.tm-i');
    const i = b ? menuButtons().indexOf(b) : -1;
    if (i !== menuSel) { menuSel = i; menuHighlight(); }
  });
  menu.addEventListener('mouseleave', () => { menuSel = -1; menuHighlight(); });
  // Клик мимо закрывает меню; правый щелчок по другой плитке откроет её меню.
  document.addEventListener('mousedown', (e) => {
    if (!menuOpen() || e.target.closest('#ntm')) return;
    if (e.button === 2 && (menuSettling() || e.target.closest('#tiles .tile'))) return;
    closeMenu();
  }, true);
  addEventListener('resize', () => { if (!menuSettling()) closeMenu(); });
  addEventListener('blur', () => { if (!menuSettling()) closeMenu(); });
  document.addEventListener('keydown', (e) => {
    if (!menuOpen()) return;
    const stop = () => { e.preventDefault(); e.stopImmediatePropagation(); };
    const list = menuButtons();
    if (e.key === 'Escape') { stop(); closeMenu(); }
    else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      stop();
      if (!list.length) return;
      const n = list.length;
      menuSel = e.key === 'ArrowDown' ? (menuSel + 1) % n : menuSel < 0 ? n - 1 : (menuSel - 1 + n) % n;
      menuHighlight();
    } else if ((e.key === 'Enter' || e.key === ' ') && list[menuSel]) { stop(); runMenu(list[menuSel].dataset.a); }
    else if (e.key === 'Tab') stop();
    else if (!['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) closeMenu();
  }, true);

  // ---------- «Добавить сайт» и «Изменить…» ----------
  // Окошко у плитки: адрес и необязательное название. Адрес проверяем здесь так же,
  // как адресная строка (omnibox.rs), чтобы ошибка была видна сразу; Rust проверяет ещё раз.
  const ed = document.createElement('div');
  ed.className = 'dlp trp ntp';
  ed.id = 'ntp';
  ed.setAttribute('role', 'dialog');
  document.getElementById('app').append(ed);
  // Какую закреплённую плитку правят; null — добавляют новый сайт.
  let editing = null;
  let edAnchor = null;
  const edOpen = () => ed.classList.contains('on');

  function looksLikeSite(v) {
    const s = v.trim();
    if (!s || /\s/.test(s) || s.length > 2048) return false;
    const m = /^([a-z][a-z0-9+.-]*):\/\//i.exec(s);
    if (m) {
      if (!/^https?$/i.test(m[1])) return false;
      try {
        const u = new URL(s);
        return !!u.hostname && !u.username && !u.password;
      } catch { return false; }
    }
    const hostPort = s.split(/[/?#]/)[0];
    if (hostPort.includes('@')) return false;
    if (hostPort.startsWith('[')) return hostPort.includes(']');
    const host = hostPort.replace(/:\d*$/, '');
    if (/^localhost$/i.test(host) || /^\d{1,3}(\.\d{1,3}){3}$/.test(host)) return true;
    const labels = host.split('.');
    const tld = labels[labels.length - 1];
    return labels.length >= 2 && labels.every((l) => /^[\p{L}\p{N}-]+$/u.test(l)) && /^\p{L}{2,}$/u.test(tld);
  }

  function openEditor(tile) {
    closeMenu();
    const s = tile ? siteOf(tile) : null;
    if (tile && !s?.pinned) return;
    editing = s;
    edAnchor = tile || addEl;
    ed.setAttribute('aria-label', s ? 'Изменить сайт' : 'Добавить сайт');
    ed.innerHTML = `<div class="trp-head"><span class="trp-ic">${icon(s ? 'pen' : 'tack')}</span>`
      + `<span class="trp-t"><b>${s ? 'Изменить сайт' : 'Добавить сайт'}</b><small>Закреплённые сайты стоят первыми, что бы ни было в истории</small></span></div>`
      + '<label class="ntp-f"><span>Адрес</span><input type="text" data-f="url" placeholder="example.com" spellcheck="false" autocomplete="off"></label>'
      + '<label class="ntp-f"><span>Название</span><input type="text" data-f="title" placeholder="Необязательно" maxlength="80" spellcheck="false" autocomplete="off"></label>'
      + '<div class="ntp-err" role="alert" hidden></div>'
      + `<div class="xap-acts"><button class="btn ghost" data-x="cancel">Отмена</button><button class="btn primary" data-x="ok">${s ? 'Сохранить' : 'Добавить'}</button></div>`;
    const url = ed.querySelector('[data-f=url]');
    url.value = s ? s.url : '';
    ed.querySelector('[data-f=title]').value = s ? customTitle(s) : '';
    if (!edOpen()) {
      ed.classList.add('on');
      ax.setOverlay('ntp', true);
    }
    placeEditor();
    url.focus({ preventScroll: true });
    url.select();
  }

  // Под плиткой, если влезает, иначе над ней; по ширине — в окне.
  function placeEditor() {
    if (!edOpen() || !edAnchor?.isConnected) return;
    const r = edAnchor.getBoundingClientRect();
    const w = Math.min(340, innerWidth - 16);
    ed.style.width = w + 'px';
    const h = ed.offsetHeight;
    const up = r.bottom + 6 + h > innerHeight - 8 && r.top - 6 - h >= 8;
    ed.classList.toggle('up', up);
    const left = Math.max(8, Math.min(r.left + r.width / 2 - w / 2, innerWidth - 8 - w));
    const top = up ? r.top - 6 - h : Math.min(r.bottom + 6, innerHeight - 8 - h);
    Object.assign(ed.style, { left: Math.round(left) + 'px', top: Math.round(Math.max(8, top)) + 'px' });
  }

  function closeEditor() {
    if (!edOpen()) return;
    if (ed.contains(document.activeElement)) document.activeElement.blur();
    ed.classList.remove('on');
    editing = null;
    edAnchor = null;
    ax.setOverlay('ntp', false);
  }

  function submitEditor() {
    const urlIn = ed.querySelector('[data-f=url]');
    const err = ed.querySelector('.ntp-err');
    const url = urlIn.value.trim();
    if (!looksLikeSite(url)) {
      urlIn.classList.add('bad');
      err.textContent = url ? 'Это не похоже на адрес сайта — например, example.com' : 'Впишите адрес сайта';
      err.hidden = false;
      placeEditor();
      urlIn.focus();
      return;
    }
    const cmd = { cmd: 'pin_site', url, title: ed.querySelector('[data-f=title]').value.trim() };
    if (editing) cmd.replace = editing.url;
    ax.send(cmd);
    closeEditor();
  }

  ed.addEventListener('click', (e) => {
    const b = e.target.closest('button[data-x]');
    if (!b) return;
    if (b.dataset.x === 'ok') submitEditor(); else closeEditor();
  });
  ed.addEventListener('input', (e) => {
    if (!e.target.matches('[data-f=url]') || !e.target.classList.contains('bad')) return;
    e.target.classList.remove('bad');
    ed.querySelector('.ntp-err').hidden = true;
    placeEditor();
  });
  ed.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && e.target.matches('input')) { e.preventDefault(); submitEditor(); }
  });
  // Клик мимо закрывает окошко; по самой «+» — её обработчик (закрыть или открыть).
  document.addEventListener('mousedown', (e) => {
    if (!edOpen() || e.target.closest('#ntp') || (!editing && addEl.contains(e.target))) return;
    closeEditor();
  }, true);
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && edOpen()) { e.preventDefault(); e.stopImmediatePropagation(); closeEditor(); }
  }, true);
  addEventListener('resize', () => requestAnimationFrame(placeEditor));

  // ---------- история ----------
  // Ссылка в углу: тихая, пока на неё не навели, как подписи под плитками.
  const histBtn = document.createElement('button');
  histBtn.className = 'nt-hist';
  histBtn.title = 'История (Ctrl+H)';
  histBtn.innerHTML = `${icon('clock')}<span>История</span>`;
  histBtn.addEventListener('click', () => ax.openHistory());
  $('#newtab').append(histBtn);

  // ---------- помощник по настройкам ----------
  // В левом углу, напротив «Истории». Открывает панель ИИ со строкой помощника (её же
  // открывают ✨ и Ctrl+K — уже вместе с Google AI Mode).
  const helpBtn = document.createElement('button');
  helpBtn.className = 'nt-help';
  helpBtn.id = 'ntHelp';
  helpBtn.title = 'Помощник: скажите своими словами, что сделать';
  helpBtn.innerHTML = `${icon('chat')}<span>Помощник</span>`;
  helpBtn.addEventListener('click', () => ax.toggleHelper());
  $('#newtab').append(helpBtn);

  // ---------- инкогнито ----------
  // Плиток в окне инкогнито нет (Rust их не присылает): вместо них — что здесь
  // не сохраняется, а перенос закладок и подсказки пустого профиля не нужны.
  const incognito = document.documentElement.hasAttribute('data-incognito');
  if (!incognito) {
    const edit = document.createElement('button');
    edit.className = 'nt-customize';
    edit.title = 'Настроить главную страницу';
    edit.setAttribute('aria-label', edit.title);
    edit.innerHTML = icon('pen');
    edit.addEventListener('click', () => ax.openSettings('home'));
    $('#newtab').append(edit);
  }
  if (incognito) {
    const note = document.createElement('div');
    note.className = 'nt-incog';
    note.innerHTML = `<span class="nt-incog-h">${icon('incognito')}<b>Инкогнито</b></span>`
      + '<p>Axiom не запомнит сайты из этого окна: их не будет в истории и подсказках, а вкладки не вернутся после перезапуска. Cookies и данные сайтов пропадут, когда закроется последнее окно инкогнито.</p>'
      + '<p>Скачанные файлы и закладки останутся. Сайты, провайдер и администратор сети по-прежнему видят, куда вы заходите.</p>';
    tilesEl.after(note);
  }

  // ---------- пустой профиль ----------
  // Плиток нет, потому что пуста история. Если частые сайты выключили сами, профиль
  // не новый: перенос закладок и подсказки клавиш не предлагаем.
  const looksEmpty = () => !tilesEl.hidden && tileEls.size === 0 && ax.frequent();
  let importing = '';
  let importNote = '';
  let importedOk = false;
  let emptyKey = '';
  function renderEmpty(on) {
    emptyEl.hidden = !on;
    if (!on) return;
    const sys = ax.system();
    const browsers = Array.isArray(sys.browsers) ? sys.browsers : [];
    const b = importedOk ? null : browsers[0];
    const mod = sys.platform === 'macos' ? '⌘' : 'Ctrl';
    const key = JSON.stringify([b?.id, browsers.length, importing, importNote, mod]);
    if (key === emptyKey) return;
    emptyKey = key;
    const imp = b
      ? `<button class="nt-imp${importing ? ' busy' : ''}" data-browser="${ax.esc(b.id)}">${icon('download')}<span>${importing ? 'Переносим…' : `Перенести закладки из ${ax.esc(b.from || b.name)}`}</span></button>`
        + (browsers.length > 1 && !importing ? '<button class="nt-alt" data-more>Из другого браузера</button>' : '')
      : '';
    emptyEl.innerHTML = `${imp}${importNote ? `<div class="nt-note">${ax.esc(importNote)}</div>` : ''}`
      + `<div class="nt-keys"><span><kbd>${mod}</kbd><kbd>K</kbd>спросить ИИ</span><span><kbd>${mod}</kbd><kbd>L</kbd>адресная строка</span></div>`;
  }
  emptyEl.addEventListener('click', (e) => {
    const imp = e.target.closest('.nt-imp');
    if (imp && !importing) {
      importing = imp.dataset.browser;
      importNote = '';
      ax.send({ cmd: 'import', browser: importing });
      renderEmpty(true);
    } else if (e.target.closest('[data-more]')) {
      ax.openSettings('data');
    }
  });

  // ---------- снаружи ----------
  function configure(a, list) {
    blank = !incognito && a.tabStart === 'blank';
    $('#newtab').classList.toggle('tab-blank', blank);
    if (shown) renderWidgets();
    if (clock.hidden !== (a.homeClock === false) || date.hidden !== (a.homeDate === false)) {
      clock.hidden = a.homeClock === false;
      date.hidden = a.homeDate === false;
      tick();
    }
    if (a.homeSearch === false && document.activeElement === input) input.blur();
    field.hidden = a.homeSearch === false;
    const hideTiles = a.homeTiles === false || incognito || blank;
    if (tilesEl.hidden !== hideTiles) {
      tilesEl.hidden = hideTiles;
      if (hideTiles) { emptyEl.hidden = true; hideUndo(); closeMenu(); closeEditor(); }
      // В другом окне сообщение со списком может прийти раньше настроек.
      else if (shown) render(true, list);
    }
    tilesEl.dataset.size = a.homeSize;
    histBtn.hidden = helpBtn.hidden = a.homeLinks === false;
  }

  // `on` — активна новая вкладка; `list` — плитки от Rust.
  function render(on, list) {
    if (!on) {
      if (shown) { clearTimeout(minute); hideUndo(); closeMenu(); closeEditor(); }
      shown = false;
      renderUrlWidgets();
      return;
    }
    const was = shown;
    shown = true;
    renderWidgets();
    if (!was) {
      // Каждая новая вкладка начинается с чистого поля.
      input.value = '';
      tick();
    }
    // Плиток от Rust ещё не было (только запустились): не показываем и «пустой профиль».
    if (tilesEl.hidden || !Array.isArray(list)) return;
    // Только что открытая вкладка проявляется целиком, плитки при этом не двигаются.
    renderTiles(list, was);
    renderEmpty(!incognito && looksEmpty());
  }

  // Перенос мог начаться и здесь, и в настройках. Удачный убирает кнопку,
  // а итог пишем, только если начинали отсюда.
  function onImported(m) {
    if (m.ok) importedOk = true;
    // Rust переносит по одному браузеру: любой ответ значит, что можно снова нажимать.
    const mine = importing === m.browser;
    importing = '';
    if (mine) {
      // Если в истории что-то было, вместо этого блока появятся плитки.
      if (!m.ok) importNote = `Не получилось: ${String(m.error || 'неизвестная ошибка').slice(0, 140)}`;
      else if (m.bookmarks) importNote = `Перенесено закладок: ${m.bookmarks}. Они в подсказках адресной строки`;
      else importNote = m.history ? '' : 'Переносить нечего: в браузере нет закладок и истории';
    }
    emptyKey = '';
    if (shown) renderEmpty(!incognito && looksEmpty());
  }

  function onSystem() {
    if (shown) renderUrlWidgets();
    if (shown) renderEmpty(!incognito && looksEmpty());
  }

  return {
    configure,
    render,
    onImported,
    onSystem,
    input,
    anchor: () => field,
    focus: focusSearch,
  };
}
