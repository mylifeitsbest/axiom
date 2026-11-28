'use strict';
// Прокси одной кнопкой: бесплатный WARP от Cloudflare, который Axiom ставит и держит
// сам (src/net). Щит на панели: нажал — включил, нажал — выключил. В первый раз —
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
    const s = V.state;
    const on = V.ready && V.on && s !== 'restart';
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
      off: 'Прокси выключен: вкладки идут напрямую. Нажмите, чтобы включить',
      connecting: `Прокси включается: ${via()}`,
      up: `Прокси включён: вкладки идут через ${via()}. Нажмите, чтобы выключить`,
      down: `Прокси не подключается — страницы не откроются. Нажмите, чтобы выключить`,
    }[s] || 'Прокси') + '\nПравый клик — подробнее';
    // Панель ИИ ходит так же, как вкладки.
    const dot = $('#pdot');
    dot.classList.toggle('on', on && s !== 'down');
    dot.classList.toggle('down', on && s === 'down');
    dot.title = !on ? 'Без прокси' : s === 'down' ? 'Прокси не подключается' : `Через ${via()}`;
  }

  function flip() {
    btn.classList.remove('flip');
    void btn.offsetWidth;
    btn.classList.add('flip');
  }

  btn.addEventListener('click', () => {
    if (V.ready && V.state !== 'restart') {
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
    failed: ['WARP не поставился', ''],
    installing: ['Готовлю WARP…', ''],
    restarting: ['Подключаю прокси', 'Перезапускаю Axiom — вкладки останутся'],
    restart: ['Нужен перезапуск', 'Прокси заработает, когда Axiom запустится снова'],
    off: ['Прокси выключен', 'Вкладки идут напрямую'],
    connecting: ['Прокси включается…', 'Секунду — соединяюсь'],
    up: ['Прокси включён', ''],
    down: ['Прокси не подключается', 'Страницы не откроются, пока он не подключится — или выключите его'],
    // У WARP: Cloudflare молчит. Чаще всего его режет провайдер или другая VPN-программа.
    downWarp: ['WARP не подключается', 'Cloudflare не отвечает: WARP может блокировать провайдер или другая VPN-программа (Clash и т. п.). Пока он не подключится, страницы не откроются — или выключите его'],
  };
  const STEP = { download: 'Скачиваю usque — клиент WARP (5 МБ)', register: 'Регистрирую бесплатный аккаунт WARP' };

  function fillCard() {
    const s = V.state;
    const [title, sub] = (s === 'down' && !custom() ? HEAD.downWarp : HEAD[s]) || HEAD.off;
    const subText = s === 'installing' ? (STEP[V.step] || STEP.download)
      : s === 'failed' ? (V.error || 'что-то пошло не так')
      : s === 'up' ? `Вкладки и панель ИИ идут через ${via()}`
      : s === 'connecting' && custom() ? `Через ${via()}`
      : sub;
    const setup = !V.ready && (s === 'absent' || s === 'failed');
    const busy = s === 'installing' || s === 'restarting';
    card.classList.toggle('bad', s === 'failed' || (V.on && s === 'down'));
    card.innerHTML = `<div class="trp-head"><span class="trp-ic">${icon('net')}</span>
        <span class="trp-t"><b>${ax.esc(title)}</b><small>${ax.esc(subText)}</small></span></div>
      ${busy ? '<i class="netc-bar"></i>' : ''}
      ${setup ? (V.supported ? `
        <div class="netc-list">
          <span>${icon('globe')}Сайты видят адрес Cloudflare, а не ваш</span>
          <span>${icon('download')}Один раз скачается клиент WARP — 5 МБ</span>
          <span>${icon('reload')}Axiom перезапустится, вкладки останутся</span>
        </div>
        <button class="btn primary netc-go" data-net="setup">${s === 'failed' ? 'Попробовать ещё раз' : 'Включить WARP'}</button>
        <p class="netc-fine">Нажимая, вы принимаете <button class="netc-a" data-url="${TERMS}">условия</button> и <button class="netc-a" data-url="${PRIVACY}">политику конфиденциальности</button> Cloudflare</p>`
        : '<p class="netc-text">WARP пока есть только для Windows и Linux на x64 и ARM64.</p>') : ''}
      ${s === 'unset' ? '<button class="btn primary netc-go" data-net="settings">Открыть настройки прокси</button>' : ''}
      ${!custom() && s !== 'absent' && s !== 'unset' ? `
        <div class="netc-logs"><button class="lnk" data-net="log">Скопировать журнал WARP</button><button class="lnk" data-net="report">Сообщить о проблеме</button></div>` : ''}
      ${V.ready ? `
        <label class="trp-row netc-row"><span class="pm-name">Прокси для всех вкладок</span><input type="checkbox" class="tg" data-net="toggle" ${V.on ? 'checked' : ''} ${s === 'restart' ? 'disabled' : ''}></label>
        <div class="pm-foot"><span class="netc-note">Локальная сеть — напрямую</span><button class="lnk" data-net="settings">Настройки прокси</button></div>` : ''}`;
  }

  // Содержимое поменялось — окошко другой высоты: место и дыра в странице — заново.
  function refresh() {
    fillCard();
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
    if (e.target.closest('[data-net=settings]')) { close(); ax.openSettings('proxy'); return; }
    // Журнал собирает Rust (строки WARP и DPI-релея, без личного) — придёт warp_log.
    if (e.target.closest('[data-net=log]')) { ax.send({ cmd: 'warp_log' }); return; }
    if (e.target.closest('[data-net=report]')) { close(); ax.report(); return; }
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
    if (V.state === 'restarting' && was !== 'restarting') openCard();
  }

  function onLog(m) {
    ax.copyText(String(m.text || ''));
    ax.toast('Журнал WARP скопирован — вставьте его в сообщение разработчику');
  }

  renderBtn();
  return { onState, onLog, close, isOpen: cardOpen };
}
