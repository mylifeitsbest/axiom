'use strict';
// Прокси одной кнопкой: бесплатный WARP от Cloudflare, который Axiom ставит и держит
// сам (src/net). Щит на панели: нажал — включил, нажал — выключил. Щит выключенного
// WARP виден, только если WARP выключили им самим (или в его окошке), а не галочкой в
// «Настройки → WARP и прокси» — тогда им же WARP и включают снова. В первый раз —
// окошко с условиями Cloudflare и «Включить»: Axiom скачает usque, зарегистрирует
// WARP и один раз перезапустится. Правый клик — то же окошко: что сейчас с прокси.
// Состояние приходит из Rust (proxy), обратно — команды proxy и proxy_setup.
// «Скопировать журнал WARP» — команда warp_log, текст приходит в ответ (warp_log).

function createWarp(ax) {
  const $ = (s, r = document) => r.querySelector(s);
  const btn = $('#netBtn');
  const card = $('#netc');
  const TERMS = 'https://www.cloudflare.com/application/terms/';
  const PRIVACY = 'https://www.cloudflare.com/application/privacypolicy/';

  let V = { ready: false, on: false, state: 'absent', step: null, error: null, kind: 'warp', addr: '', env: false, supported: true };

  const custom = () => V.kind === 'custom';
  const via = () => (custom() ? V.addr.replace(/^[a-z0-9]+:\/\//i, '') : 'Cloudflare WARP');

  // ---------- кнопка ----------
  function renderBtn() {
    track();
    const s = V.state;
    const on = V.ready && V.on && s !== 'restart';
    btn.hidden = !custom() && !V.on && !ax.btnKept();
    if (btn.hidden && cardOpen()) close();
    btn.classList.toggle('on', on);
    btn.classList.toggle('down', on && s === 'down');
    btn.classList.toggle('wait', s === 'installing' || s === 'restarting' || s === 'restart' || (on && s === 'connecting'));
    btn.setAttribute('aria-pressed', String(on));
    btn.title = ({
      absent: 'Прокси WARP: сайты увидят адрес Cloudflare, а не ваш. Нажмите, чтобы включить',
      unset: 'Свой прокси не задан — нажмите, чтобы открыть настройки',
      failed: 'WARP не поставился — нажмите, чтобы попробовать ещё раз',
      installing: 'Готовлю WARP…',
      restarting: 'Перезапускаю Axiom…',
      restart: 'Прокси заработает после перезапуска Axiom',
      system: 'Вкладки используют настройки Windows. Нажмите, чтобы включить прокси Axiom',
      system_pending: 'Системный прокси заработает после перезапуска Axiom',
      off: 'Прокси выключен: вкладки идут напрямую. Нажмите, чтобы включить',
      connecting: `Прокси включается: ${via()}`,
      up: `Прокси включён: вкладки идут через ${via()}. Нажмите, чтобы выключить`,
      down: `Прокси не подключается — страницы не откроются. Нажмите, чтобы выключить`,
    }[s] || 'Прокси') + '\nПравый клик — подробнее';
    // Панель ИИ ходит так же, как вкладки.
    const dot = $('#pdot');
    dot.classList.toggle('on', on && s !== 'down');
    dot.classList.toggle('down', on && s === 'down');
    dot.title = s === 'system' ? 'Сетевые настройки Windows' : !on ? 'Прокси Axiom выключен' : s === 'down' ? 'Прокси не подключается' : `Через ${via()}`;
  }

  function flip() {
    btn.classList.remove('flip');
    void btn.offsetWidth;
    btn.classList.add('flip');
  }

  btn.addEventListener('click', () => {
    if (V.state === 'restarting') return;
    if (V.ready && V.state !== 'restart') {
      // Выключают щитом — щит остаётся, чтобы им же включить WARP снова.
      if (V.on && !custom()) ax.keepBtn(true);
      // Сразу видно нажатие; настоящее состояние Rust пришлёт следом.
      V = { ...V, on: !V.on, state: V.on ? 'off' : 'connecting' };
      renderBtn();
      if (cardOpen()) refresh();
      flip();
      ax.send({ cmd: 'proxy', on: V.on });
      return;
    }
    toggleCard();
  });
  btn.addEventListener('contextmenu', (e) => { e.preventDefault(); toggleCard(); });

  // ---------- окошко ----------
  // Как у окошка блокировки рекламы: страница — нативный webview, и Rust прорезает
  // в ней дыру ровно по окошку (zoom_bubble), страница остаётся видна вокруг.
  const cardOpen = () => card.classList.contains('on');
  const UNCOVER = 60;
  let hideTimer;
  let lastHole = '';
  let openedAt = 0;

  function sendHole(rect) {
    const radius = rect ? parseFloat(getComputedStyle(card).borderTopLeftRadius) || 0 : 0;
    const msg = { cmd: 'zoom_bubble', rect, radius: Math.min(64, Math.max(0, radius)) };
    const key = JSON.stringify(msg);
    if (key !== lastHole) { lastHole = key; ax.send(msg); }
  }
  const holeRect = () => {
    const r = card.getBoundingClientRect();
    return { x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height) };
  };

  const HEAD = {
    absent: ['WARP от Cloudflare', 'Бесплатный прокси одной кнопкой'],
    unset: ['Свой прокси не задан', 'Впишите его адрес в настройках — или выберите там WARP'],
    failed: ['WARP не поставился', 'Ничего не сломалось — можно попробовать ещё раз'],
    installing: ['Готовлю WARP', ''],
    restarting: ['Меняю настройки сети', ''],
    restart: ['Нужен перезапуск', 'Прокси заработает, когда Axiom запустится снова'],
    system: ['Прокси Axiom выключен', 'Вкладки используют настройки Windows. Включение потребует перезапуска.'],
    system_pending: ['В Windows появился прокси', 'Пока вкладки идут напрямую. Перезапустите Axiom, чтобы использовать системный прокси.'],
    off: ['Прокси выключен', 'Вкладки идут напрямую'],
    connecting: ['Прокси включается…', 'Соединяюсь и проверяю, что данные идут'],
    up: ['Прокси включён', ''],
    down: ['Прокси не подключается', 'Страницы не откроются, пока он не подключится — или выключите его'],
    // У WARP: Cloudflare молчит. Чаще всего его режет провайдер или другая VPN-программа.
    downWarp: ['WARP не подключается', 'Cloudflare не отвечает: WARP может блокировать провайдер или другая VPN-программа (Clash и т. п.). Пока он не подключится, страницы не откроются — или выключите его'],
    // Первая попытка не вышла: Axiom сам перебирает имена и обходы DPI, на это уходит
    // до минуты-двух. По отчётам тестеров WARP выключали через несколько секунд, не дождавшись.
    searchWarp: ['Ищу путь к WARP', 'Прямой путь к Cloudflare не сработал — пробую другие имена и обходы блокировки по очереди, обычно хватает минуты-двух. Пока ищу, страницы не откроются'],
  };
  // Столько ищет путь — пора сказать, что делать.
  const STUCK = 150000;
  const stuckWarp = (min) => ['WARP не подключается', `Пробую уже ${min} мин. Нажмите «Сообщить о проблеме» — журнал WARP приложится к сообщению сам. Мешать может и другая VPN-программа (Clash и т. п.). Чтобы страницы открывались, выключите WARP`];
  // С какого момента включённый WARP не подключается и была ли уже неудача.
  let tryingSince = 0;
  let failedOnce = false;
  function track() {
    const trying = V.ready && V.on && !custom() && (V.state === 'connecting' || V.state === 'down');
    if (!trying) { tryingSince = 0; failedOnce = false; return; }
    if (!tryingSince) tryingSince = performance.now();
    if (V.state === 'down') failedOnce = true;
  }
  function warpHead(s) {
    if (custom()) return null;
    const trying = tryingSince && (s === 'connecting' || s === 'down');
    const ms = performance.now() - tryingSince;
    if (trying && ms >= STUCK) return stuckWarp(Math.floor(ms / 60000));
    if (trying && failedOnce) return HEAD.searchWarp;
    return s === 'down' ? HEAD.downWarp : null;
  }
  // Шаги установки: что видно в списке и что сейчас происходит (подзаголовок).
  const STEPS = [
    ['download', 'Скачать клиент WARP', 'Скачиваю клиент WARP с GitHub — 5 МБ'],
    ['search', 'Найти путь к Cloudflare', 'Многие провайдеры блокируют Cloudflare — пробую разом прямой путь и обходы блокировки'],
    ['register', 'Зарегистрировать бесплатный аккаунт', 'Регистрирую бесплатный аккаунт WARP'],
    ['restart', 'Перезапустить Axiom', 'Перезапускаю Axiom — вкладки останутся'],
  ];
  // Когда начался текущий шаг: по таймеру у шага видно, что работа идёт, а не зависла.
  let stepKey = '';
  let stepAt = 0;
  let ticker = 0;
  const curStep = () => (V.state === 'restarting' ? 'restart' : V.state === 'installing' ? (V.step || 'download') : '');
  const clock = (ms) => {
    const sec = Math.max(0, Math.floor(ms / 1000));
    return sec < 60 ? `${sec} с` : `${Math.floor(sec / 60)}:${String(sec % 60).padStart(2, '0')}`;
  };

  function stepsHtml(now) {
    // Отменяют — шаг тот же, что был: список замирает, пока поток установки уходит.
    const active = now === 'cancel' ? stepKey : now;
    const at = STEPS.findIndex(([k]) => k === active);
    return `<ol class="netc-steps${now === 'cancel' ? ' stop' : ''}">${STEPS.map(([k, label], i) => {
      const cls = i < at ? 'done' : i === at ? 'now' : '';
      const mark = i < at ? icon('check') : '';
      const extra = i === at && now !== 'cancel' ? `<em data-t>${clock(performance.now() - stepAt)}</em>`
        : k === 'download' && i > at ? '<em>5 МБ</em>' : '';
      return `<li class="${cls}"><i>${mark}</i><span>${ax.esc(label)}</span>${extra}</li>`;
    }).join('')}</ol>`;
  }

  // Раз в секунду — только цифры таймера: перерисовка окошка заново запускала бы анимации.
  function tick() {
    clearInterval(ticker);
    ticker = 0;
    if (!curStep() || V.step === 'cancel') return;
    ticker = setInterval(() => {
      const t = card.querySelector('[data-t]');
      if (!cardOpen() || !t) { clearInterval(ticker); ticker = 0; return; }
      t.textContent = clock(performance.now() - stepAt);
    }, 1000);
  }

  function fillCard() {
    const s = V.state;
    const now = curStep();
    if (now && now !== 'cancel' && now !== stepKey) { stepKey = now; stepAt = performance.now(); }
    if (!now) stepKey = '';
    const [title, sub] = warpHead(s) || HEAD[s] || HEAD.off;
    const busy = s === 'installing' || s === 'restarting';
    const subText = now === 'cancel' ? 'Останавливаю установку…'
      : busy ? (STEPS.find(([k]) => k === now) || STEPS[0])[2]
      : s === 'up' ? `Вкладки и панель ИИ идут через ${via()}`
      : s === 'connecting' && custom() ? `Через ${via()}`
      : sub;
    const setup = !V.ready && (s === 'absent' || s === 'failed');
    card.classList.toggle('bad', s === 'failed' || (V.on && s === 'down'));
    card.classList.toggle('busy', busy);
    card.innerHTML = `<div class="trp-head"><span class="trp-ic">${icon('net')}</span>
        <span class="trp-t"><b>${ax.esc(title)}</b><small>${ax.esc(subText)}</small></span></div>
      ${busy ? stepsHtml(now) : ''}
      ${s === 'failed' && V.error ? `<p class="netc-err">${ax.esc(V.error)}</p>` : ''}
      ${setup ? (V.supported ? `
        ${s === 'absent' ? `<div class="netc-list">
          <span>${icon('globe')}Сайты видят адрес Cloudflare, а не ваш</span>
          <span>${icon('download')}Один раз скачается клиент WARP — 5 МБ</span>
          <span>${icon('reload')}Axiom перезапустится, вкладки останутся</span>
        </div>` : ''}
        <button class="btn primary netc-go" data-net="setup">${s === 'failed' ? 'Попробовать ещё раз' : 'Включить WARP'}</button>
        <p class="netc-fine">Нажимая, вы принимаете <button class="netc-a" data-url="${TERMS}">условия</button> и <button class="netc-a" data-url="${PRIVACY}">политику конфиденциальности</button> Cloudflare</p>`
        : '<p class="netc-text">WARP пока есть только для Windows и Linux на x64 и ARM64.</p>') : ''}
      ${s === 'unset' ? '<button class="btn primary netc-go" data-net="settings">Открыть настройки прокси</button>' : ''}
      ${busy ? `
        <div class="pm-foot">${s === 'installing' ? `<button class="lnk" data-net="cancel" ${now === 'cancel' ? 'disabled' : ''}>${icon('x')}Отменить</button>` : '<span></span>'}<button class="lnk" data-net="log">${icon('copy')}Скопировать журнал</button></div>` : ''}
      ${s === 'system_pending' ? '<button class="btn primary netc-go" data-net="windows">Применить и перезапустить</button>' : ''}
      ${V.ready ? `
        <label class="trp-row netc-row"><span class="pm-name">Прокси для всех вкладок</span><input type="checkbox" class="tg" data-net="toggle" ${V.on ? 'checked' : ''} ${s === 'restart' || busy ? 'disabled' : ''}></label>
        <div class="pm-foot"><span class="netc-note">Локальная сеть — напрямую</span><button class="lnk" data-net="settings">Настройки прокси</button></div>` : ''}
      ${!busy && !custom() && s !== 'absent' && s !== 'unset' ? `
        <div class="netc-logs${V.ready ? '' : ' pm-foot'}"><button class="lnk" data-net="log">${icon('copy')}Скопировать журнал</button><button class="lnk" data-net="report">${icon('chat')}Сообщить о проблеме</button></div>` : ''}`;
  }

  // Содержимое поменялось — окошко другой высоты: место и дыра в странице — заново.
  function refresh() {
    fillCard();
    tick();
    if (!cardOpen() || card.dataset.closing) return;
    place();
    sendHole(holeRect());
  }

  function place() {
    const r = btn.getBoundingClientRect();
    const w = Math.min(340, innerWidth - 16);
    card.style.width = w + 'px';
    const left = Math.round(Math.min(Math.max(8, r.right - w), innerWidth - 8 - w));
    const up = r.top > innerHeight / 2;
    card.classList.toggle('up', up);
    const top = up ? r.top - 8 - card.offsetHeight : r.bottom + 8;
    Object.assign(card.style, { left: left + 'px', top: Math.max(8, Math.round(top)) + 'px' });
  }

  function openCard() {
    if (cardOpen()) return;
    // Дыра в странице одна: окошки масштаба и блокировки уступают место.
    ax.closeOthers();
    clearTimeout(hideTimer);
    openedAt = performance.now();
    fillCard();
    tick();
    card.classList.add('on');
    place();
    requestAnimationFrame(() => requestAnimationFrame(() => { if (cardOpen()) sendHole(holeRect()); }));
  }

  function close() {
    if (!cardOpen() || card.dataset.closing) return;
    card.dataset.closing = '1';
    sendHole(null);
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => { card.classList.remove('on'); delete card.dataset.closing; }, UNCOVER);
  }

  function toggleCard() { if (cardOpen() && !card.dataset.closing) close(); else openCard(); }

  card.addEventListener('click', (e) => {
    const link = e.target.closest('[data-url]');
    if (link) { close(); ax.send({ cmd: 'new_tab', input: link.dataset.url }); return; }
    if (e.target.closest('[data-net=windows]')) { ax.send({ cmd: 'proxy', on: false }); return; }
    if (e.target.closest('[data-net=settings]')) { close(); ax.openSettings('proxy'); return; }
    // Журнал собирает Rust (строки WARP и DPI-релея, без личного) — придёт warp_log.
    if (e.target.closest('[data-net=log]')) { ax.send({ cmd: 'warp_log' }); return; }
    if (e.target.closest('[data-net=report]')) { close(); ax.report(); return; }
    if (e.target.closest('[data-net=cancel]')) {
      V = { ...V, step: 'cancel' };
      refresh();
      ax.send({ cmd: 'proxy_setup_cancel' });
      return;
    }
    const go = e.target.closest('[data-net=setup]');
    if (go) {
      V = { ...V, state: 'installing', step: 'download', error: null };
      renderBtn();
      refresh();
      ax.send({ cmd: 'proxy_setup' });
    }
  });
  card.addEventListener('change', (e) => {
    if (e.target.dataset.net !== 'toggle') return;
    const on = !!e.target.checked;
    if (!on && !custom()) ax.keepBtn(true);
    V = { ...V, on, state: on ? 'connecting' : 'off' };
    renderBtn();
    flip();
    ax.send({ cmd: 'proxy', on });
    refresh();
  });
  document.addEventListener('mousedown', (e) => {
    if (cardOpen() && !e.target.closest('#netc') && !e.target.closest('#netBtn')) close();
  }, true);
  addEventListener('blur', () => { if (performance.now() - openedAt > 400) close(); });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape' && cardOpen()) { e.preventDefault(); e.stopImmediatePropagation(); close(); }
  }, true);
  addEventListener('resize', () => {
    if (cardOpen()) requestAnimationFrame(() => { place(); sendHole(holeRect()); });
  });

  function onState(m) {
    const was = V.state;
    V = {
      ready: !!m.ready, on: !!m.on, state: String(m.state || 'absent'), step: m.step || null,
      error: m.error || null, kind: m.kind === 'custom' ? 'custom' : 'warp', addr: String(m.addr || ''), env: !!m.env,
      supported: m.supported !== false,
    };
    renderBtn();
    if (cardOpen() && !card.dataset.closing) refresh();
    // Поставили WARP, пока окошко было закрыто, — показать, что идёт перезапуск.
    if (!btn.hidden && V.state === 'restarting' && was !== 'restarting') openCard();
  }

  function onLog(m) {
    ax.copyText(String(m.text || ''));
    ax.toast('Журнал WARP скопирован — вставьте его в сообщение разработчику');
  }

  renderBtn();
  return { onState, onLog, close, isOpen: cardOpen, sync: renderBtn };
}
