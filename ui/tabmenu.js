'use strict';
// Меню вкладки по правому клику: перезагрузить, дублировать, закрепить, добавить в группу,
// открыть рядом (разделённый вид), перенести в новое окно, звук и громкость, «не усыплять»
// (вкладку или весь её сайт), закрыть эту, другие или те, что справа, и вернуть закрытую.
// Правый клик по пустому месту панели — меню самой панели: перенести её к другому
// краю окна, открыть раскладку, вернуть закрытую вкладку.
// Правый клик по метке группы — меню группы: название, цвет, свернуть, новая вкладка
// в группе, разгруппировать, закрыть группу.
// Правый клик по рабочему пространству в переключателе — меню пространства: название,
// значок, цвет, удалить (вкладки переходят в соседнее).
// Отсюда уходят только команда и номер вкладки или группы (и громкость, название, цвет):
// что можно сделать, решает Rust.

// Значок громкости: 0 % — без волн, ниже 100 % — одна волна.
const volIcon = (v) => (v <= 0 ? 'vol0' : v < 100 ? 'vol1' : 'vol');
// Шаг колеса и стрелок — 5 %, с привязкой к кратным 5: 37 → 40 или 35.
const volStep = (v, up) => (up ? Math.min(100, Math.floor(v / 5) * 5 + 5) : Math.max(0, Math.ceil(v / 5) * 5 - 5));
// Служебная вкладка (axiom://newtab, axiom://settings): громкость ей Rust не меняет.
const isInternal = (t) => String(t.url).startsWith('axiom://');
// Значки пространств на выбор (в Rust — любой короткий, см. tabs::space_icon).
const SPACE_ICONS = ['🏠', '💼', '📚', '🎓', '🎮', '🎵', '🎬', '🛒', '✈️', '💡', '🧪', '🎨', '📰', '💬', '❤️', '⭐', '🔥', '🌙', '☕', '🐱', '🌿', '⚽', '💻', '📷'];
// Цвета групп — те же, что в Rust (tabs::GROUP_COLORS); как они выглядят, задаёт styles.css.
const GROUP_COLORS = [
  ['grey', 'Серый'], ['blue', 'Синий'], ['red', 'Красный'], ['yellow', 'Жёлтый'], ['green', 'Зелёный'],
  ['pink', 'Розовый'], ['purple', 'Фиолетовый'], ['cyan', 'Бирюзовый'], ['orange', 'Оранжевый'],
];

function createTabMenu(ax) {
  const menu = document.createElement('div');
  menu.className = 'dlp tabm';
  menu.id = 'tabm';
  menu.setAttribute('role', 'menu');
  menu.setAttribute('aria-label', 'Вкладка');
  document.getElementById('app').append(menu);

  const COMMANDS = {
    reload: 'reload_tab', duplicate: 'duplicate_tab', window: 'tab_to_window', mute: 'toggle_mute', nosleep: 'toggle_no_sleep', sitesleep: 'toggle_site_no_sleep',
    close: 'close_tab', others: 'close_other_tabs', right: 'close_tabs_right', 'g-new': 'group_tab', 'g-out': 'ungroup_tab',
    split: 'split_tab', 'split-new': 'split_new', unsplit: 'unsplit', swap: 'split_swap',
  };
  const GROUP_COMMANDS = { 'gm-newtab': 'group_new_tab', 'gm-ungroup': 'ungroup', 'gm-close': 'close_group' };
  // Чьё меню: 'tab' — вкладки tabId, 'bar' — панели, 'group' — группы groupId,
  // 'space' — пространства spaceId.
  let mode = 'tab';
  let tabId = null;
  let groupId = null;
  let spaceId = null;
  // Страница меню вкладки: '' — основная, 'groups' — «Добавить в группу», 'spaces' —
  // «Переместить в пространство».
  let page = '';
  let at = { x: 0, y: 0 };
  let sel = -1;
  let shown = '';

  const isOpen = () => menu.classList.contains('on');
  const tab = () => ax.tabs().find((t) => t.id === tabId);
  const group = () => (ax.groups?.() || []).find((g) => g.id === groupId);
  const spaces = () => ax.spaces?.() || null;
  const space = () => (spaces() || []).find((x) => x.id === spaceId);

  function barItems() {
    const down = ax.barDown();
    return [
      { a: 'bar-move', ic: down ? 'up' : 'down', t: down ? 'Перенести панель наверх' : 'Перенести панель вниз' },
      { a: 'bar-layout', ic: 'layout', t: 'Раскладка…' },
      { a: 'bar-tasks', ic: 'cpu', t: 'Диспетчер задач', k: 'Shift+Esc' },
      ...(spaces() ? [{ a: 'bar-space', ic: 'layers', t: 'Новое пространство' }] : []),
      { a: 'newwin', ic: 'popout', t: 'Новое окно', k: 'Ctrl+N' },
      { a: 'newincog', ic: 'incognito', t: 'Новое окно инкогнито', k: 'Ctrl+Shift+N' },
      null,
      { a: 'restore', ic: 'undo', t: 'Открыть закрытую вкладку', k: 'Ctrl+Shift+T', off: !ax.canRestore() },
    ];
  }

  // «Добавить в группу»: новая группа или одна из групп этого окна (кроме своей).
  function groupPage(t) {
    const others = (ax.groups?.() || []).filter((g) => g.id !== t.group);
    return [
      { a: 'g-back', ic: 'back', t: 'Добавить в группу' },
      null,
      { a: 'g-new', ic: 'plus', t: 'Новая группа' },
      ...others.map((g) => ({ a: 'g-to', g: g.id, dot: g.color, t: g.name, anon: !g.name })),
    ];
  }

  // «Переместить в пространство»: новое или одно из пространств окна (кроме своего).
  function spacePage(t) {
    const others = (spaces() || []).filter((x) => x.id !== t.space);
    return [
      { a: 's-back', ic: 'back', t: 'Переместить в пространство' },
      null,
      { a: 's-new', ic: 'plus', t: 'Новое пространство' },
      ...others.map((x) => ({ a: 's-to', s: x.id, emo: x.icon, dot: x.icon ? null : x.color, t: x.name, anon: !x.name })),
    ];
  }

  function items(t) {
    if (mode === 'bar') return barItems();
    if (page === 'groups') return groupPage(t);
    if (page === 'spaces') return spacePage(t);
    const all = ax.tabs();
    // «Закрыть другие» и «справа» — только среди вкладок её пространства: других не видно.
    const sp = spaces();
    const tabs = sp ? all.filter((x) => x.space === t.space) : all;
    const i = tabs.findIndex((x) => x.id === t.id);
    const pageOn = t.url !== ax.NEWTAB;
    // Сайт вкладки в списке «не усыплять»: она не засыпает и без своего флажка,
    // а флажок не переключить, пока сайт в списке.
    const site = !!t.site_no_sleep;
    // Закреплённые «Закрыть другие» и «справа» не закрывают — как в Chrome и Firefox.
    const others = tabs.some((x) => x.id !== t.id && !x.pinned);
    const right = i >= 0 && tabs.slice(i + 1).some((x) => !x.pinned);
    // Других групп в окне нет — сразу «в новую группу», есть — выбор на своей странице.
    const groups = (ax.groups?.() || []).some((g) => g.id !== t.group);
    // Разделённый вид: рядом можно поставить страницу или новую вкладку (не две новые),
    // не закреплённую. В паре — поменять половины местами или разъединить.
    const act = tabs.find((x) => x.id === ax.active?.());
    const splittable = (x) => !!x && !x.pinned && (x.url === ax.NEWTAB || !isInternal(x));
    const split = t.split != null ? [
      { a: 'swap', ic: 'swap', t: 'Поменять местами' },
      { a: 'unsplit', ic: 'unsplit', t: 'Разъединить вкладки' },
    ] : [
      ...(act && act.id !== t.id ? [{ a: 'split', ic: 'split', t: 'Открыть рядом с текущей вкладкой', off: !splittable(t) || !splittable(act) || (t.url === ax.NEWTAB && act.url === ax.NEWTAB) }] : []),
      { a: 'split-new', ic: 'splitNew', t: 'Новая вкладка рядом', off: !splittable(t) || t.url === ax.NEWTAB },
    ];
    // Пространства: других нет — «в новое», есть — выбор на своей странице.
    const elsewhere = sp ? (sp.some((x) => x.id !== t.space)
      ? [{ a: 's-pick', ic: 'layers', t: 'Переместить в пространство', sub: true }]
      : [{ a: 's-new', ic: 'layers', t: 'Переместить в новое пространство' }]) : [];
    return [
      { a: 'reload', ic: 'reload', t: 'Перезагрузить', k: 'Ctrl+R', off: !pageOn },
      { a: 'duplicate', ic: 'copy', t: 'Дублировать' },
      t.pinned ? { a: 'unpin', ic: 'untack', t: 'Открепить вкладку' } : { a: 'pin', ic: 'tack', t: 'Закрепить вкладку' },
      groups ? { a: 'g-pick', ic: 'grp', t: 'Добавить в группу', sub: true } : { a: 'g-new', ic: 'grp', t: 'Добавить в новую группу' },
      ...(t.group != null ? [{ a: 'g-out', ic: 'ungrp', t: 'Убрать из группы' }] : []),
      ...split,
      // Единственная вкладка и так одна в своём окне.
      { a: 'window', ic: 'popout', t: 'Переместить в новое окно', off: all.length < 2 },
      ...elsewhere,
      { a: 'mute', ic: t.muted ? 'vol' : 'mute', t: t.muted ? 'Включить звук' : 'Выключить звук', k: 'Ctrl+M', off: !pageOn },
      // Значение ползунка в ключ не входит: меню не перестраивается, пока его тянут.
      // У служебных вкладок (новая, настройки) страницы нет — и громкости тоже.
      ...(ax.volume?.() === false ? [] : [{ vol: true, off: isInternal(t) }]),
      { a: 'nosleep', ic: 'cup', t: 'Не усыплять', check: !!t.no_sleep || site, off: !pageOn || site },
      { a: 'sitesleep', ic: 'globe', t: site ? 'Снова усыплять на этом сайте' : 'Не усыплять на этом сайте', off: !/^https?:/i.test(t.url) },
      null,
      { a: 'close', ic: 'x', t: 'Закрыть', k: 'Ctrl+W' },
      { a: 'others', t: 'Закрыть другие вкладки', off: !others },
      { a: 'right', t: 'Закрыть вкладки справа', off: !right },
      null,
      { a: 'restore', ic: 'undo', t: 'Открыть закрытую вкладку', k: 'Ctrl+Shift+T', off: !ax.canRestore() },
    ];
  }

  function groupItems(g) {
    return [
      { a: 'gm-fold', ic: g.collapsed ? 'unfold' : 'fold', t: g.collapsed ? 'Развернуть группу' : 'Свернуть группу' },
      { a: 'gm-newtab', ic: 'plus', t: 'Новая вкладка в группе' },
      null,
      { a: 'gm-ungroup', ic: 'ungrp', t: 'Разгруппировать' },
      { a: 'gm-close', ic: 'x', t: 'Закрыть группу' },
    ];
  }

  // Меню пространства: удалить (вкладки уйдут в соседнее; последнее не удалить).
  function spaceItems(x) {
    const list = spaces() || [];
    const at = list.findIndex((y) => y.id === x.id);
    const to = list[at > 0 ? at - 1 : 1];
    const where = to ? `Вкладки перейдут в «${to.name || 'Без названия'}»` : 'Единственное пространство окна не удалить';
    return [{ a: 'sm-delete', ic: 'trash', t: 'Удалить пространство', off: !to, tip: where }];
  }

  function itemsHtml(list) {
    return list.map((it) => {
      if (!it) return '<i class="tm-sep" role="separator"></i>';
      if (it.vol) {
        return `<div class="tm-vol${it.off ? ' off' : ''}" role="group" aria-label="Громкость">`
          + '<span class="tm-ic"></span><span class="tm-t">Громкость</span><span class="tm-k tm-pct"></span>'
          + `<span class="rng tm-rng"><input type="range" min="0" max="100" step="1" aria-label="Громкость вкладки"${it.off ? ' disabled' : ''}>`
          + '<output class="bub" aria-hidden="true"></output></span></div>';
      }
      const checkable = it.check !== undefined;
      const tail = checkable ? `<span class="tm-ok"${it.check ? '' : ' hidden'}>${icon('check')}</span>`
        : it.sub ? `<span class="tm-sub">${icon('fwd')}</span>` : it.k ? `<span class="tm-k">${it.k}</span>` : '';
      // Название группы пишет человек — только как текст.
      const text = it.anon ? '<span class="tm-anon">Без названия</span>' : ax.esc(it.t);
      const ic = it.emo ? `<span class="tm-emo">${ax.esc(it.emo)}</span>` : it.dot ? `<i class="tm-dot" data-gc="${it.dot}"></i>` : it.ic ? icon(it.ic) : '';
      const data = `${it.g != null ? ` data-g="${it.g}"` : ''}${it.s != null ? ` data-s="${it.s}"` : ''}${it.tip ? ` title="${ax.esc(it.tip)}"` : ''}`;
      return `<button class="tm-i" data-a="${it.a}"${data} role="${checkable ? 'menuitemcheckbox' : 'menuitem'}"`
        + `${checkable ? ` aria-checked="${it.check}"` : ''}${it.sub ? ' aria-haspopup="menu"' : ''}${it.off ? ' disabled' : ''}>`
        + `<span class="tm-ic">${ic}</span><span class="tm-t">${text}</span>${tail}</button>`;
    }).join('');
  }

  function render(t) {
    if (mode === 'group') { renderGroup(); return; }
    if (mode === 'space') { renderSpace(); return; }
    const list = items(t);
    const key = page + JSON.stringify(list);
    if (key === shown) { syncVolume(t, false); return; }
    shown = key;
    menu.innerHTML = itemsHtml(list);
    highlight();
    syncVolume(t, true);
  }

  // ---------- меню группы ----------
  // Поле названия и цвета — наверху; поле не перестраивается, пока в нём печатают.
  const nameField = () => menu.querySelector('.tm-gn');
  let nameTimer = 0;
  let nameSent = null;
  function sendName() {
    clearTimeout(nameTimer);
    const f = nameField();
    if (!f || f.value === nameSent) return;
    if (mode === 'group' && groupId != null) {
      nameSent = f.value;
      ax.send({ cmd: 'edit_group', id: groupId, name: f.value });
    } else if (mode === 'space' && spaceId != null) {
      nameSent = f.value;
      ax.send({ cmd: 'edit_space', id: spaceId, name: f.value });
    }
  }

  function renderGroup() {
    const g = group();
    if (!g) return;
    const list = groupItems(g);
    const key = 'group' + g.id + JSON.stringify(list);
    if (key !== shown) {
      const had = nameField();
      const value = had ? had.value : g.name;
      const focused = had && document.activeElement === had;
      const caret = focused ? [had.selectionStart, had.selectionEnd] : null;
      shown = key;
      menu.innerHTML = '<div class="tm-gh"><input class="tm-gn" type="text" maxlength="64" spellcheck="false" autocomplete="off" placeholder="Название группы" aria-label="Название группы"></div>'
        + `<div class="tm-gcs" role="radiogroup" aria-label="Цвет группы">${GROUP_COLORS.map(([c, n]) => `<button class="tm-gc" data-c="${c}" data-gc="${c}" role="radio" title="${n}" aria-label="${n}"></button>`).join('')}</div>`
        + '<i class="tm-sep" role="separator"></i>'
        + itemsHtml(list);
      const f = nameField();
      f.value = value;
      if (focused) { f.focus({ preventScroll: true }); f.setSelectionRange(...caret); }
      highlight();
    }
    // Название поменяли не здесь (другое окно не может, но мало ли) — пока не печатают.
    const f = nameField();
    if (document.activeElement !== f && f.value !== g.name && nameSent === null) f.value = g.name;
    menu.querySelectorAll('.tm-gc').forEach((b) => {
      const on = b.dataset.c === g.color;
      b.setAttribute('aria-checked', String(on));
      b.classList.toggle('on', on);
    });
  }

  // ---------- меню пространства ----------
  // Название — наверху, под ним значки (первый — «без значка»: буква названия) и цвета.
  function renderSpace() {
    const x = space();
    if (!x) return;
    const list = spaceItems(x);
    const key = 'space' + x.id + JSON.stringify(list);
    if (key !== shown) {
      const had = nameField();
      const value = had ? had.value : x.name;
      const focused = had && document.activeElement === had;
      const caret = focused ? [had.selectionStart, had.selectionEnd] : null;
      shown = key;
      menu.innerHTML = '<div class="tm-gh"><input class="tm-gn" type="text" maxlength="64" spellcheck="false" autocomplete="off" placeholder="Название пространства" aria-label="Название пространства"></div>'
        + `<div class="tm-sis" role="radiogroup" aria-label="Значок пространства"><button class="tm-si none" data-icon="" role="radio" title="Без значка — первая буква названия" aria-label="Без значка"></button>${SPACE_ICONS.map((e) => `<button class="tm-si" data-icon="${e}" role="radio" aria-label="${e}">${e}</button>`).join('')}</div>`
        + `<div class="tm-gcs" role="radiogroup" aria-label="Цвет пространства">${GROUP_COLORS.map(([c, n]) => `<button class="tm-gc" data-c="${c}" data-gc="${c}" role="radio" title="${n}" aria-label="${n}"></button>`).join('')}</div>`
        + '<i class="tm-sep" role="separator"></i>'
        + itemsHtml(list);
      const f = nameField();
      f.value = value;
      if (focused) { f.focus({ preventScroll: true }); f.setSelectionRange(...caret); }
      highlight();
    }
    const f = nameField();
    if (document.activeElement !== f && f.value !== x.name && nameSent === null) f.value = x.name;
    const none = menu.querySelector('.tm-si.none');
    none.textContent = ((f.value || x.name).trim()[0] || '?').toUpperCase();
    none.dataset.gc = x.color;
    menu.querySelectorAll('.tm-si').forEach((b) => {
      const on = b.dataset.icon === (x.icon || '');
      b.setAttribute('aria-checked', String(on));
      b.classList.toggle('on', on);
    });
    menu.querySelectorAll('.tm-gc').forEach((b) => {
      const on = b.dataset.c === x.color;
      b.setAttribute('aria-checked', String(on));
      b.classList.toggle('on', on);
    });
  }

  // ---------- громкость ----------
  const slider = () => menu.querySelector('.tm-rng input');
  // Своё изменение только что ушло в Rust: его ответ со старым значением бегунок не дёргает.
  let touched = 0;

  // Ползунок, проценты, значок и пузырёк над бегунком — по громкости `v`.
  function showVolume(v) {
    const r = slider();
    if (!r) return;
    if (+r.value !== v) r.value = v;
    r.style.setProperty('--fill', `${v}%`);
    const wrap = r.parentElement;
    wrap.style.setProperty('--p', v / 100);
    wrap.querySelector('.bub').textContent = `${v}%`;
    const row = wrap.parentElement;
    row.querySelector('.tm-pct').textContent = `${v}%`;
    const ic = row.querySelector('.tm-ic');
    if (ic.dataset.i !== volIcon(v)) { ic.dataset.i = volIcon(v); ic.innerHTML = icon(volIcon(v)); }
  }

  // `fresh` — меню только что перестроено, ползунок новый.
  function syncVolume(t, fresh) {
    const r = slider();
    if (!r) return;
    const busy = r.parentElement.classList.contains('drag') || performance.now() - touched < 500;
    if (fresh || !busy) showVolume(t.volume ?? 100);
  }

  function setVolume(v) {
    const t = tab();
    if (!t || isInternal(t) || v === (t.volume ?? 100)) { showVolume(v); return; }
    touched = performance.now();
    t.volume = v;
    showVolume(v);
    ax.send({ cmd: 'set_volume', id: t.id, volume: v });
  }

  // Меню целиком в окне: у правого края сдвигается влево, у нижнего — открывается вверх.
  function place() {
    const w = menu.offsetWidth;
    const h = menu.offsetHeight;
    const left = Math.max(8, Math.min(at.x, innerWidth - 8 - w));
    const down = at.y + 2 + h <= innerHeight - 8;
    menu.classList.toggle('up', !down);
    Object.assign(menu.style, { left: left + 'px', top: (down ? at.y + 2 : Math.max(8, at.y - 2 - h)) + 'px' });
  }

  // Вкладка (или метка группы), чьё меню открыто, подсвечена, как под курсором.
  function mark() {
    const tid = mode === 'tab' && isOpen() ? tabId : null;
    const gid = mode === 'group' && isOpen() ? groupId : null;
    const sid = mode === 'space' && isOpen() ? spaceId : null;
    document.querySelectorAll('.tab.ctx').forEach((el) => { if (+el.dataset.id !== tid) el.classList.remove('ctx'); });
    document.querySelectorAll('.tgrp.ctx').forEach((el) => { if (+el.dataset.g !== gid) el.classList.remove('ctx'); });
    document.querySelectorAll('.sp.ctx').forEach((el) => { if (+el.dataset.s !== sid) el.classList.remove('ctx'); });
    if (tid != null) document.querySelector(`.tab[data-id="${tid}"]`)?.classList.add('ctx');
    if (gid != null) document.querySelector(`.tgrp[data-g="${gid}"]`)?.classList.add('ctx');
    if (sid != null) document.querySelector(`#spList .sp[data-s="${sid}"]`)?.classList.add('ctx');
  }

  // Когда меню только открылось, в странице под ним прорезается вырез. На Linux от
  // этого интерфейс может на миг потерять фокус или получить пересчёт размера — меню
  // закрывалось бы сразу же и только мигало. Первые доли секунды такие события не в счёт.
  let openedAt = 0;
  const settling = () => performance.now() - openedAt < 400;

  function show(x, y) {
    at = { x, y };
    sel = -1;
    shown = '';
    render(mode === 'tab' ? tab() : {});
    const was = isOpen();
    menu.classList.add('on');
    if (!was) {
      menu.classList.add('anim');
      setTimeout(() => menu.classList.remove('anim'), ax.ms(400) + 50);
    }
    place();
    mark();
    if (!was) ax.setOverlay('tabm', true);
  }

  function open(id, x, y) {
    if (isOpen()) sendName();
    openedAt = performance.now();
    mode = id == null ? 'bar' : 'tab';
    tabId = id ?? null;
    groupId = null;
    spaceId = null;
    page = '';
    menu.setAttribute('aria-label', mode === 'bar' ? 'Панель' : 'Вкладка');
    if (mode === 'tab' && !tab()) { close(); return; }
    show(x, y);
  }

  // Меню группы `id`; `naming` — группа только что создана: сразу в поле названия.
  function openGroup(id, x, y, naming = false) {
    if (isOpen()) sendName();
    openedAt = performance.now();
    mode = 'group';
    groupId = id;
    tabId = null;
    spaceId = null;
    page = '';
    nameSent = null;
    menu.setAttribute('aria-label', 'Группа вкладок');
    if (!group()) { close(); return; }
    show(x, y);
    const f = nameField();
    if (naming && f) { f.focus({ preventScroll: true }); f.select(); }
  }

  // Меню пространства `id`; `naming` — пространство только что создано: сразу в поле названия.
  function openSpace(id, x, y, naming = false) {
    if (isOpen()) sendName();
    openedAt = performance.now();
    mode = 'space';
    spaceId = id;
    tabId = null;
    groupId = null;
    page = '';
    nameSent = null;
    menu.setAttribute('aria-label', 'Рабочее пространство');
    if (!space()) { close(); return; }
    show(x, y);
    const f = nameField();
    if (naming && f) { f.focus({ preventScroll: true }); f.select(); }
  }

  function close() {
    if (!isOpen()) return;
    sendName();
    if (menu.contains(document.activeElement)) document.activeElement.blur();
    menu.classList.remove('on');
    tabId = null;
    groupId = null;
    spaceId = null;
    nameSent = null;
    mode = 'tab';
    page = '';
    mark();
    ax.setOverlay('tabm', false);
  }

  // Другая страница того же меню (вкладка та же): пункты меняются, меню остаётся.
  function turn(to) {
    page = to;
    sel = -1;
    const t = tab();
    if (!t) { close(); return; }
    render(t);
    place();
  }

  function run(a, b) {
    if (a === 'g-pick') { turn('groups'); return; }
    if (a === 's-pick') { turn('spaces'); return; }
    if (a === 'g-back' || a === 's-back') { turn(''); return; }
    if (a === 'gm-fold') {
      const g = group();
      if (g) ax.send({ cmd: 'collapse_group', id: g.id, collapsed: !g.collapsed });
      close();
      return;
    }
    const id = tabId;
    const gid = groupId;
    const sid = spaceId;
    close();
    if (sid != null && a === 'sm-delete') { ax.send({ cmd: 'delete_space', id: sid }); return; }
    if (id != null && a === 's-new') { ax.send({ cmd: 'space_tab', id }); return; }
    if (id != null && a === 's-to') { ax.send({ cmd: 'space_tab', id, space: +b.dataset.s }); return; }
    if (a === 'restore') { ax.send({ cmd: 'restore_tab' }); return; }
    if (a === 'newwin') { ax.send({ cmd: 'hotkey', action: 'new_window' }); return; }
    if (a === 'newincog') { ax.send({ cmd: 'hotkey', action: 'new_incognito_window' }); return; }
    if (a.startsWith('bar-')) { ax.bar(a.slice(4)); return; }
    if (gid != null && GROUP_COMMANDS[a]) { ax.send({ cmd: GROUP_COMMANDS[a], id: gid }); return; }
    if (id != null && (a === 'pin' || a === 'unpin')) { ax.send({ cmd: 'pin_tab', id, pinned: a === 'pin' }); return; }
    if (id != null && a === 'g-to') { ax.send({ cmd: 'group_tab', id, group: +b.dataset.g }); return; }
    if (id != null && COMMANDS[a]) ax.send({ cmd: COMMANDS[a], id });
  }

  const enabled = () => Array.from(menu.querySelectorAll('.tm-i:not([disabled])'));
  function highlight() {
    enabled().forEach((b, i) => b.classList.toggle('on', i === sel));
  }

  // Вкладку закрыли или она поменялась (звук, «не усыплять», группа) — меню вслед за ней.
  function sync() {
    if (!isOpen()) return;
    if (mode === 'bar') { render({}); place(); return; }
    if (mode === 'group') {
      if (!group()) { close(); return; }
      renderGroup();
      place();
      mark();
      return;
    }
    if (mode === 'space') {
      if (!space()) { close(); return; }
      renderSpace();
      place();
      mark();
      return;
    }
    const t = tab();
    if (!t) { close(); return; }
    render(t);
    place();
    mark();
  }

  // Фокус остаётся, где был; ползунок громкости тянется как обычно, в поле названия группы
  // можно щёлкнуть.
  menu.addEventListener('mousedown', (e) => { if (!e.target.closest('.tm-rng, .tm-gn')) e.preventDefault(); });
  // Громкость применяется сразу, меню не закрывается; название группы — пока печатают.
  menu.addEventListener('input', (e) => {
    if (e.target.matches('.tm-rng input')) setVolume(+e.target.value);
    if (e.target.matches('.tm-gn')) { clearTimeout(nameTimer); nameTimer = setTimeout(sendName, 250); }
  });
  // Пузырёк над бегунком держится, пока его тянут, даже если мышь ушла с ползунка.
  menu.addEventListener('pointerdown', (e) => {
    const wrap = e.target.closest('.tm-rng');
    if (!wrap) return;
    wrap.classList.add('drag');
    const up = () => {
      wrap.classList.remove('drag');
      removeEventListener('pointerup', up, true);
      removeEventListener('pointercancel', up, true);
    };
    addEventListener('pointerup', up, true);
    addEventListener('pointercancel', up, true);
  });
  menu.addEventListener('click', (e) => {
    const c = e.target.closest('.tm-gc');
    if (c && mode === 'group' && groupId != null) {
      ax.send({ cmd: 'edit_group', id: groupId, color: c.dataset.c });
      return;
    }
    if (c && mode === 'space' && spaceId != null) {
      ax.send({ cmd: 'edit_space', id: spaceId, color: c.dataset.c });
      return;
    }
    const si = e.target.closest('.tm-si');
    if (si && spaceId != null) {
      ax.send({ cmd: 'edit_space', id: spaceId, icon: si.dataset.icon });
      return;
    }
    const b = e.target.closest('.tm-i');
    if (b && !b.disabled) run(b.dataset.a, b);
  });
  menu.addEventListener('mousemove', (e) => {
    const b = e.target.closest('.tm-i');
    const i = b ? enabled().indexOf(b) : -1;
    if (i !== sel) { sel = i; highlight(); }
  });
  menu.addEventListener('mouseleave', () => { sel = -1; highlight(); });
  // Клик мимо закрывает меню. Правый клик по другой вкладке или метке сразу откроет её меню.
  document.addEventListener('mousedown', (e) => {
    if (!isOpen() || e.target.closest('#tabm')) return;
    if (e.button === 2 && e.target.closest('.tab, .tgrp, #spList .sp, .sp-head')) return;
    // Тот же правый клик, что открыл меню (на Linux contextmenu приходит раньше mouseup).
    if (e.button === 2 && settling()) return;
    close();
  }, true);
  addEventListener('resize', () => { if (!settling()) close(); });
  addEventListener('blur', () => { if (!settling()) close(); });
  // Клавиатура: стрелки вверх-вниз и Enter — по пунктам, влево-вправо — громкость (или
  // страница «Добавить в группу»), Esc закрывает, остальные клавиши (в том числе
  // сочетания) закрывают меню и делают своё дело. В поле названия группы печатают:
  // Enter и Esc закрывают меню (название остаётся), стрелка вниз — к пунктам.
  document.addEventListener('keydown', (e) => {
    if (!isOpen()) return;
    const stop = () => { e.preventDefault(); e.stopImmediatePropagation(); };
    const list = enabled();
    if (e.target === nameField()) {
      if (e.key === 'Enter' || e.key === 'Escape') { stop(); close(); }
      else if (e.key === 'ArrowDown' && list.length) { stop(); e.target.blur(); sel = 0; highlight(); }
      else if (e.key === 'Tab') stop();
      return;
    }
    if (e.key === 'Escape') { stop(); if (page) turn(''); else close(); }
    else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      stop();
      if (!list.length) return;
      const n = list.length;
      sel = e.key === 'ArrowDown' ? (sel + 1) % n : sel < 0 ? n - 1 : (sel - 1 + n) % n;
      highlight();
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      stop();
      const r = slider();
      if (page && e.key === 'ArrowLeft') turn('');
      else if (list[sel]?.dataset.a === 'g-pick' && e.key === 'ArrowRight') turn('groups');
      else if (list[sel]?.dataset.a === 's-pick' && e.key === 'ArrowRight') turn('spaces');
      else if (r && !r.disabled) setVolume(volStep(+r.value, e.key === 'ArrowRight'));
    } else if ((e.key === 'Enter' || e.key === ' ') && list[sel]) { stop(); run(list[sel].dataset.a, list[sel]); }
    else if (e.key === 'Tab') stop();
    else if (!['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) close();
  }, true);

  return { open, openGroup, openSpace, close, isOpen, sync };
}
