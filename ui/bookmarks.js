'use strict';
// Панель закладок под адресной строкой (над ней, если панель внизу окна; над страницей,
// если вкладки сбоку). Закладки и их папки приходят из Rust одним списком (`bookmarks`),
// дерево папок строится здесь. «Панель закладок» из перенесённых браузеров — сама панель,
// остальные корни («Другие закладки», «Меню закладок»…) — одна папка в конце, как в Chrome.
// Что не влезло по ширине — в кнопке «»» справа.
//
// Клик — открыть в этой вкладке, средняя кнопка и Ctrl+клик — в новой фоновой,
// Shift+клик — в новой. Правый клик — меню закладки. Rust открывает только адрес,
// который есть в закладках.
//
// Закладки и папки перетаскиваются, как в Chrome (см. «перетаскивание» ниже). Порядок —
// порядок списка из Rust: папка стоит там, где её первая закладка.

function createBookmarks(ax) {
  const $ = (s, r = document) => r.querySelector(s);
  const bar = $('#bmbar');
  const list = $('#bmList');
  const more = $('#bmMore');
  const menu = document.createElement('div');
  menu.className = 'dlp tabm bmm';
  menu.id = 'bmm';
  menu.setAttribute('role', 'menu');
  menu.setAttribute('aria-label', 'Закладки');
  document.getElementById('app').append(menu);

  const BAR = 'Панель закладок';
  let items = [];
  let tree = { kids: [] };
  let shown = false;
  let want = true;
  // Сколько первых элементов панели влезло; остальные — в «»».
  let fit = 0;

  // ---------- дерево ----------
  // У папки path — путь от корня, как его понимает Rust (bookmark_move): папки панели
  // начинаются с «Панель закладок», у остальных корней — их имя; up — папка выше.
  // У закладки i — её место в списке из Rust.
  function child(node, name) {
    let f = node.map.get(name);
    if (!f) {
      f = { folder: true, name, kids: [], map: new Map(), path: [...node.path, name], up: node };
      node.map.set(name, f);
      node.kids.push(f);
    }
    return f;
  }
  function build(raw) {
    const root = { folder: true, name: BAR, kids: [], map: new Map(), path: [BAR] };
    const other = { folder: true, name: 'Другие закладки', kids: [], map: new Map(), path: [] };
    raw.forEach((b, i) => {
      if (!b || typeof b.url !== 'string' || !/^https?:\/\//i.test(b.url)) return;
      let parts = String(b.folder || '').split(' / ').map((p) => p.trim()).filter(Boolean);
      let node = root;
      if (parts[0] === BAR) parts = parts.slice(1);
      else if (parts.length) node = other;
      for (const p of parts) node = child(node, p);
      node.kids.push({ url: b.url, title: String(b.title || ''), i, up: node });
    });
    // Один корень вне панели («Другие закладки» из Chrome) — он сам и есть папка в конце.
    const tail = other.kids.length === 1 && other.kids[0].folder ? other.kids[0] : other;
    // Папка в конце панели стоит там всегда: её саму не перетаскивают.
    tail.tail = true;
    if (tail.kids.length) root.kids.push(tail);
    return root;
  }
  const host = (url) => { try { return new URL(url).hostname.replace(/^www\./, ''); } catch { return url; } };
  const label = (n) => (n.folder ? n.name : n.title.trim() || host(n.url));
  const count = (n) => (n.folder ? n.kids.reduce((s, k) => s + count(k), 0) : 1);

  // ---------- панель ----------
  function render() {
    const on = want && tree.kids.length > 0;
    if (on !== shown) {
      shown = on;
      bar.hidden = !on;
      document.getElementById('app').classList.toggle('bm-on', on);
      ax.onToggle();
    }
    if (!on) { close(); list.innerHTML = ''; return; }
    list.innerHTML = tree.kids.map((n, i) => {
      const ic = n.folder ? `<span class="bm-ic">${icon('folder')}</span>` : ax.favHtml(n.url);
      const tip = n.folder ? `${n.name} — ${count(n)}` : `${label(n)}\n${n.url}`;
      return `<button class="bm${n.folder ? ' dir' : ''}" data-i="${i}" title="${ax.esc(tip)}">${ic}<span class="bm-t">${ax.esc(label(n))}</span></button>`;
    }).join('');
    measure();
  }

  // Что влезло: кнопки правее края списка прячутся и уходят в «»».
  let measureQueued = false;
  function measure() {
    if (measureQueued) return;
    measureQueued = true;
    requestAnimationFrame(() => {
      measureQueued = false;
      if (!shown) return;
      const els = Array.from(list.children);
      const edge = list.clientWidth;
      fit = els.length;
      els.forEach((el, i) => {
        const cut = el.offsetLeft + el.offsetWidth > edge + 0.5;
        if (cut && fit === els.length) fit = i;
        el.classList.toggle('cut', i >= fit);
      });
      more.classList.toggle('off', fit >= els.length);
      more.title = fit < els.length ? `Ещё ${els.length - fit}` : '';
    });
  }
  new ResizeObserver(measure).observe(list);

  // ---------- выпадающее меню: папка, «»» или меню закладки ----------
  // stack — путь по папкам (назад — первой строкой), rows — что сейчас в меню.
  let stack = [];
  let rows = [];
  let anchor = null;
  let at = null;
  let sel = -1;
  let openedAt = 0;
  const settling = () => performance.now() - openedAt < 400;
  const isOpen = () => menu.classList.contains('on');

  function folderRows(f) {
    const out = [];
    if (stack.length > 1) out.push({ back: true, t: stack[stack.length - 2].name || 'Назад' });
    for (const n of f.kids) out.push({ node: n });
    if (!f.kids.length) out.push({ empty: true });
    return out;
  }
  function itemRows(n) {
    return [
      { a: 'here', ic: 'arrowR', t: 'Открыть' },
      { a: 'tab', ic: 'plus', t: 'Открыть в новой вкладке', k: 'Shift+клик' },
      { a: 'background', ic: 'popout', t: 'Открыть в фоновой вкладке', k: 'Ctrl+клик' },
      null,
      { a: 'copy', ic: 'copy', t: 'Копировать адрес' },
      { a: 'remove', ic: 'trash', t: 'Удалить закладку', url: n.url },
    ];
  }
  function barRows() {
    return [{ a: 'hide', ic: 'x', t: 'Скрыть панель закладок', k: 'Ctrl+Shift+B' }];
  }

  // Меню закладки: над чем открыто.
  let ctxNode = null;
  function paint() {
    menu.innerHTML = rows.map((r, i) => {
      if (!r) return '<i class="tm-sep" role="separator"></i>';
      if (r.empty) return '<div class="bm-empty">Пусто</div>';
      if (r.back) return `<button class="tm-i bm-back" data-i="${i}" role="menuitem"><span class="tm-ic">${icon('back')}</span><span class="tm-t">${ax.esc(r.t)}</span></button>`;
      if (r.node) {
        const n = r.node;
        const ic = n.folder ? icon('folder') : ax.favHtml(n.url);
        const tail = n.folder ? `<span class="tm-k">${count(n)}</span><span class="bm-go">${icon('fwd')}</span>` : '';
        const tip = n.folder ? '' : ` title="${ax.esc(n.url)}"`;
        return `<button class="tm-i${n.folder ? ' dir' : ''}${drag?.node === n ? ' drag-src' : ''}" data-i="${i}" role="menuitem"${tip}><span class="tm-ic">${ic}</span><span class="tm-t bm-t">${ax.esc(label(n))}</span>${tail}</button>`;
      }
      return `<button class="tm-i" data-i="${i}" role="menuitem"><span class="tm-ic">${r.ic ? icon(r.ic) : ''}</span><span class="tm-t">${r.t}</span>${r.k ? `<span class="tm-k">${r.k}</span>` : ''}</button>`;
    }).join('');
    sel = -1;
    highlight();
  }

  function show(newRows, where) {
    openedAt = performance.now();
    rows = newRows;
    paint();
    const was = isOpen();
    menu.classList.add('on');
    if (!was) {
      menu.classList.add('anim');
      setTimeout(() => menu.classList.remove('anim'), ax.ms(400) + 50);
      ax.setOverlay('bmm', true);
    }
    at = where;
    place();
  }

  // Под кнопкой (над ней, если панель внизу окна) или у курсора — для правого клика.
  function place() {
    if (!at) return;
    const w = menu.offsetWidth;
    const h = menu.offsetHeight;
    let x;
    let y;
    let up;
    if (at.el) {
      const r = at.el.getBoundingClientRect();
      x = r.left;
      up = ax.barDown() || r.bottom + 4 + h > innerHeight - 8;
      y = up ? r.top - 4 - h : r.bottom + 4;
    } else {
      x = at.x;
      up = at.y + 2 + h > innerHeight - 8;
      y = up ? at.y - 2 - h : at.y + 2;
    }
    menu.classList.toggle('up', up);
    const left = Math.max(8, Math.min(x, innerWidth - 8 - w));
    Object.assign(menu.style, { left: Math.round(left) + 'px', top: Math.round(Math.max(8, y)) + 'px' });
  }

  function openFolder(f, el) {
    stack = [f];
    ctxNode = null;
    mark(el);
    show(folderRows(f), { el });
  }
  function enter(f) {
    stack.push(f);
    rows = folderRows(f);
    paint();
    place();
  }
  function leave() {
    if (stack.length < 2) return;
    stack.pop();
    rows = folderRows(stack[stack.length - 1]);
    paint();
    place();
  }
  function openContext(n, x, y) {
    stack = [];
    ctxNode = n;
    mark(null);
    show(n ? itemRows(n) : barRows(), { x, y });
  }

  function close() {
    if (!isOpen()) return;
    if (menu.contains(document.activeElement)) document.activeElement.blur();
    menu.classList.remove('on');
    stack = [];
    rows = [];
    ctxNode = null;
    at = null;
    mark(null);
    ax.setOverlay('bmm', false);
  }

  // Кнопка, чья папка открыта, подсвечена.
  function mark(el) {
    anchor = el;
    for (const b of bar.querySelectorAll('.bm.ctx, .bm-more.ctx')) if (b !== el) b.classList.remove('ctx');
    el?.classList.add('ctx');
  }

  function how(e) {
    if (e.button === 1 || e.ctrlKey || e.metaKey) return 'background';
    if (e.shiftKey) return 'tab';
    return 'here';
  }
  function openLink(n, mode) {
    ax.send({ cmd: 'bookmark_open', url: n.url, how: mode });
  }

  function runRow(r, e) {
    if (!r) return;
    if (r.back) { leave(); return; }
    if (r.node) {
      if (r.node.folder) { enter(r.node); return; }
      const mode = how(e);
      openLink(r.node, mode);
      // Ctrl+клик открывает в фоне и оставляет меню: можно открыть ещё.
      if (mode !== 'background') close();
      return;
    }
    const n = ctxNode;
    close();
    if (r.a === 'hide') { ax.setShown(false); return; }
    if (!n) return;
    if (r.a === 'copy') { ax.copyText(n.url); ax.toast('Адрес скопирован'); }
    else if (r.a === 'remove') ax.send({ cmd: 'bookmark_remove', url: n.url });
    else ax.send({ cmd: 'bookmark_open', url: n.url, how: r.a });
  }

  const enabled = () => Array.from(menu.querySelectorAll('.tm-i:not([disabled])'));
  function highlight() {
    enabled().forEach((b, i) => b.classList.toggle('on', i === sel));
  }

  // ---------- события панели ----------
  const nodeOf = (el) => tree.kids[+el.dataset.i];
  // «»» — то, что не влезло: те же места на панели, что и у видимых.
  const moreFolder = () => ({ folder: true, name: 'Ещё', kids: tree.kids.slice(fit), path: tree.path });
  // Фокус остаётся, где был (адресная строка не теряет набранное).
  bar.addEventListener('mousedown', (e) => { if (e.target.closest('button')) e.preventDefault(); });
  bar.addEventListener('auxclick', (e) => {
    if (e.button !== 1) return;
    const b = e.target.closest('.bm');
    const n = b && nodeOf(b);
    if (n && !n.folder) { e.preventDefault(); openLink(n, 'background'); }
  });
  bar.addEventListener('click', (e) => {
    const b = e.target.closest('.bm, .bm-more');
    if (!b) return;
    // Повторный клик по открытой папке закрывает её.
    if (isOpen() && anchor === b) { close(); return; }
    if (b === more) {
      openFolder(moreFolder(), b);
      return;
    }
    const n = nodeOf(b);
    if (!n) return;
    if (n.folder) { openFolder(n, b); return; }
    close();
    openLink(n, how(e));
  });
  // Навели на другую папку, пока открыта папка, — открывается она, как в меню Chrome.
  bar.addEventListener('mouseover', (e) => {
    if (!isOpen() || !anchor || drag) return;
    const b = e.target.closest('.bm.dir, .bm-more:not(.off)');
    if (!b || b === anchor) return;
    if (b === more) openFolder(moreFolder(), b);
    else openFolder(nodeOf(b), b);
  });
  bar.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const b = e.target.closest('.bm');
    const n = b && nodeOf(b);
    if (n?.folder) { openFolder(n, b); return; }
    openContext(n || null, e.clientX, e.clientY);
  });

  // ---------- события меню ----------
  menu.addEventListener('mousedown', (e) => e.preventDefault());
  menu.addEventListener('click', (e) => {
    const b = e.target.closest('.tm-i');
    if (b) runRow(rows[+b.dataset.i], e);
  });
  menu.addEventListener('auxclick', (e) => {
    if (e.button !== 1) return;
    const b = e.target.closest('.tm-i');
    const r = b && rows[+b.dataset.i];
    if (r?.node && !r.node.folder) { e.preventDefault(); openLink(r.node, 'background'); }
  });
  menu.addEventListener('contextmenu', (e) => {
    e.preventDefault();
    const b = e.target.closest('.tm-i');
    const r = b && rows[+b.dataset.i];
    if (r?.node && !r.node.folder) openContext(r.node, e.clientX, e.clientY);
  });
  menu.addEventListener('mousemove', (e) => {
    const b = e.target.closest('.tm-i');
    const i = b ? enabled().indexOf(b) : -1;
    if (i !== sel) { sel = i; highlight(); }
  });
  menu.addEventListener('mouseleave', () => { sel = -1; highlight(); });

  // ---------- перетаскивание ----------
  // Как в Chrome: нажали на закладку или папку (на панели или в её меню) и повели
  // дальше 5 px — тащим, меньше — это щелчок. Черта показывает, куда встанет,
  // подсвеченная папка — что ляжет в неё. Задержались над папкой — она открывается
  // (в меню «Назад» — на уровень вверх), над «»» — открывается то, что не влезло.
  // Esc или отпустили мимо панели и меню — ничего не меняется. Rust (bookmark_move)
  // переставляет только то, что есть, и присылает список заново.
  const SLOP = 5;
  const HOVER_MS = 500;
  const marker = document.createElement('div');
  marker.className = 'bm-drop';
  document.getElementById('app').append(marker);
  // press — нажали и ещё не повели; drag — тащим.
  let press = null;
  let drag = null;
  // Щелчок, которым кончилось перетаскивание (или отменённое Esc), закладку не открывает.
  let swallow = false;
  const hover = { el: null, kind: null, timer: 0 };
  let scroller = 0;

  const startsWith = (path, top) => top.length <= path.length && top.every((p, i) => p === path[i]);
  const samePath = (a, b) => a.length === b.length && startsWith(a, b);
  const refOf = (n) => (n.folder ? { kind: 'folder', path: n.path } : { kind: 'bookmark', i: n.i, url: n.url });

  // Можно ли положить то, что тащим, в папку f: папку — не в неё саму, закладку — не в корень
  // (корень — это «Другие закладки» из нескольких корней, в нём только папки).
  function fits(f) {
    const n = drag.node;
    if (!f?.path) return false;
    if (n.folder) return !startsWith(f.path, n.path) && !(f.path.length === 0 && n.name === BAR);
    return f.path.length > 0;
  }
  // Встанет туда же, где стоит, — переносить нечего.
  function noop(t, n) {
    if (!samePath(t.to.path, n.up.path)) return false;
    const next = n.up.kids[n.up.kids.indexOf(n) + 1];
    return t.before === n || t.before === (next && !next.tail ? next : null);
  }
  // Перед кнопкой (строкой), в неё (середина папки) или после.
  function zone(n, r, pos, horiz) {
    const t = horiz ? (pos - r.left) / r.width : (pos - r.top) / r.height;
    if (n.folder && n !== drag.node) return t < 0.25 ? 'before' : t > 0.75 ? 'after' : 'into';
    return t < 0.5 ? 'before' : 'after';
  }
  // Куда: папка to и перед чем (null — в конец). Папка в конце панели всегда последняя:
  // перед ней и после неё — это конец панели.
  function pick(to, kids, n, z, el) {
    if (z === 'into') return { to: n, before: null, into: el };
    const before = z === 'after' ? kids[kids.indexOf(n) + 1] || null : n;
    return { to, before: before?.tail ? null : before };
  }

  function barTarget(el, x) {
    let b = el.closest('.bm');
    // Между кнопками, по краям панели — ближайшая видимая кнопка правее.
    if (!b || b.classList.contains('cut')) b = Array.from(list.children).slice(0, fit).find((e) => x < e.getBoundingClientRect().right);
    if (!b) {
      const next = tree.kids[fit];
      return { to: tree, before: next && !next.tail ? next : null };
    }
    const n = nodeOf(b);
    const t = pick(tree, tree.kids, n, zone(n, b.getBoundingClientRect(), x, true), b);
    if (t.into && anchor !== b) t.hover = { el: b, kind: 'open', run: () => openFolder(n, b) };
    else if (!t.into && isOpen() && anchor !== b) t.hover = { el: b, kind: 'close', run: close };
    return t;
  }
  // На «»» — в конец панели; задержались — открывается то, что не влезло.
  function moreTarget() {
    if (more.classList.contains('off')) return null;
    const t = { to: tree, before: null, into: more };
    if (anchor !== more) t.hover = { el: more, kind: 'open', run: () => openFolder(moreFolder(), more) };
    return t;
  }
  function menuTarget(el, y) {
    const cur = stack[stack.length - 1];
    const kids = rows.filter((r) => r?.node).map((r) => r.node);
    const row = el.closest('.tm-i');
    const r = row && rows[+row.dataset.i];
    if (r?.back) return { hover: { el: row, kind: 'back', run: leave } };
    let t;
    if (r?.node) {
      t = pick(cur, kids, r.node, zone(r.node, row.getBoundingClientRect(), y, false), row);
      if (t.into) t.hover = { el: row, kind: 'enter', run: () => enter(r.node) };
    } else {
      // Поля меню: выше первой закладки — в начало папки, ниже — в конец.
      const first = Array.from(menu.querySelectorAll('.tm-i')).find((e) => rows[+e.dataset.i]?.node);
      t = { to: cur, before: first && y < first.getBoundingClientRect().top ? kids[0] : null };
    }
    t.menu = true;
    return t;
  }

  // Черта на панели: перед кнопкой, которая окажется следующей. Ляжет в то, что не влезло, —
  // подсвечена «»».
  function barLine(before) {
    const kids = tree.kids;
    const next = before || kids.find((n) => n.tail) || null;
    const k = next ? kids.indexOf(next) : kids.length;
    if (k > fit) return { el: more };
    const lr = list.getBoundingClientRect();
    const x = k < fit ? list.children[k].getBoundingClientRect().left - 2 : fit ? list.children[fit - 1].getBoundingClientRect().right : lr.left;
    return { x, y: lr.top + lr.height / 2 - 10, w: 2, h: 20 };
  }
  function menuLine(before) {
    const els = Array.from(menu.querySelectorAll('.tm-i')).filter((e) => rows[+e.dataset.i]?.node);
    const next = before || rows.find((r) => r?.node?.tail)?.node || null;
    const row = next && els.find((e) => rows[+e.dataset.i].node === next);
    const last = els[els.length - 1];
    const mr = menu.getBoundingClientRect();
    const y = row ? row.getBoundingClientRect().top - 1 : last ? last.getBoundingClientRect().bottom - 1 : mr.top + 4;
    return { x: mr.left + 8, y, w: mr.width - 16, h: 2 };
  }
  function paintDrop(t) {
    let line = null;
    let lit = t?.into || null;
    if (t && !lit) {
      line = t.menu ? menuLine(t.before) : barLine(t.before);
      if (line.el) { lit = line.el; line = null; }
    }
    for (const e of document.querySelectorAll('.bm-into')) if (e !== lit) e.classList.remove('bm-into');
    lit?.classList.add('bm-into');
    marker.classList.toggle('on', !!line);
    if (line) Object.assign(marker.style, { left: `${Math.round(line.x)}px`, top: `${Math.round(line.y)}px`, width: `${line.w}px`, height: `${line.h}px` });
  }

  // Задержка над папкой, «»», «Назад» или (при открытом меню) над другой кнопкой панели.
  function hoverOn(h) {
    if (hover.el === (h?.el || null) && hover.kind === (h?.kind || null)) return;
    clearTimeout(hover.timer);
    hover.el = h?.el || null;
    hover.kind = h?.kind || null;
    if (h) {
      hover.timer = setTimeout(() => {
        hover.el = hover.kind = null;
        h.run();
        if (drag) update();
      }, HOVER_MS);
    }
  }
  // У верхнего и нижнего края длинного меню оно само прокручивается.
  function autoscroll(el, y) {
    const r = menu.getBoundingClientRect();
    const can = el?.closest('#bmm') && menu.scrollHeight > menu.clientHeight;
    const dir = !can ? 0 : y < r.top + 28 ? -1 : y > r.bottom - 28 ? 1 : 0;
    if (dir === drag.scroll) return;
    drag.scroll = dir;
    clearInterval(scroller);
    if (dir) scroller = setInterval(() => { menu.scrollTop += dir * 8; if (drag) update(); }, 16);
  }

  function update() {
    const d = drag;
    d.ghost.style.transform = `translate(${Math.round(d.x - d.dx)}px, ${Math.round(d.y - d.dy)}px)`;
    const el = document.elementFromPoint(d.x, d.y);
    let t = null;
    if (el?.closest('#bmm')) t = isOpen() && stack.length ? menuTarget(el, d.y) : null;
    else if (el?.closest('#bmMore')) t = moreTarget();
    else if (el?.closest('#bmbar')) t = barTarget(el, d.x);
    d.target = t?.to && fits(t.to) && !noop(t, d.node) ? t : null;
    paintDrop(d.target);
    hoverOn(t?.hover || null);
    autoscroll(el, d.y);
  }

  function startDrag(e) {
    const p = press;
    // Картинка — правее и ниже курсора: то, на что наводят, остаётся видно.
    drag = { node: p.node, id: p.id, x: e.clientX, y: e.clientY, dx: -12, dy: -14, scroll: 0, target: null };
    if (p.from === 'bar') close();
    p.el.classList.add('drag-src');
    const g = document.createElement('div');
    g.className = 'bm bm-ghost';
    g.innerHTML = (p.node.folder ? `<span class="bm-ic">${icon('folder')}</span>` : ax.favHtml(p.node.url)) + `<span class="bm-t">${ax.esc(label(p.node))}</span>`;
    document.getElementById('app').append(g);
    drag.ghost = g;
    // Курсор над страницей (это другое окно) и за окном — события всё равно идут сюда.
    try { document.documentElement.setPointerCapture(p.id); } catch { /* кнопку уже отпустили */ }
    sel = -1;
    highlight();
  }
  function endDrag(drop) {
    const d = drag;
    if (!d) return;
    drag = null;
    press = null;
    swallow = true;
    hoverOn(null);
    clearInterval(scroller);
    d.ghost.remove();
    for (const e of document.querySelectorAll('.drag-src')) e.classList.remove('drag-src');
    paintDrop(null);
    try { document.documentElement.releasePointerCapture(d.id); } catch { /* уже отпущен */ }
    close();
    const t = drop && d.target;
    if (t) ax.send({ cmd: 'bookmark_move', what: refOf(d.node), to: t.to.path, before: t.before ? refOf(t.before) : null });
  }

  function onPress(e, el, node, from) {
    if (e.button !== 0 || !node || node.tail || drag) return;
    press = { id: e.pointerId, x: e.clientX, y: e.clientY, el, node, from };
  }
  bar.addEventListener('pointerdown', (e) => {
    const b = e.target.closest('.bm');
    if (b) onPress(e, b, nodeOf(b), 'bar');
  });
  menu.addEventListener('pointerdown', (e) => {
    const b = e.target.closest('.tm-i');
    const r = b && stack.length ? rows[+b.dataset.i] : null;
    if (r?.node) onPress(e, b, r.node, 'menu');
  });
  addEventListener('pointerdown', () => { swallow = false; }, true);
  addEventListener('pointermove', (e) => {
    if (!press || e.pointerId !== press.id) return;
    // Кнопку отпустили там, откуда события не дошли (за окном, Alt+Tab).
    if (!(e.buttons & 1)) { if (drag) endDrag(false); else press = null; return; }
    if (!drag) {
      if (Math.hypot(e.clientX - press.x, e.clientY - press.y) <= SLOP) return;
      startDrag(e);
    }
    drag.x = e.clientX;
    drag.y = e.clientY;
    update();
  });
  addEventListener('pointerup', (e) => {
    if (drag && e.pointerId === drag.id) endDrag(true);
    else if (press && e.pointerId === press.id) press = null;
    // click приходит сразу за pointerup, в том же событии.
    if (swallow) setTimeout(() => { swallow = false; }, 0);
  }, true);
  addEventListener('pointercancel', () => { if (drag) endDrag(false); press = null; });
  // Меню прокрутили колесом — черта переезжает вместе со строками.
  menu.addEventListener('scroll', () => { if (drag) update(); });
  addEventListener('click', (e) => {
    if (!swallow) return;
    swallow = false;
    e.preventDefault();
    e.stopImmediatePropagation();
  }, true);
  document.addEventListener('keydown', (e) => {
    if (!drag || e.key !== 'Escape') return;
    e.preventDefault();
    e.stopImmediatePropagation();
    endDrag(false);
  }, true);

  document.addEventListener('mousedown', (e) => {
    if (!isOpen() || e.target.closest('#bmm')) return;
    // Клик по кнопке панели решает её обработчик (открыть другую папку или закрыть эту).
    if (e.button === 0 && e.target.closest('#bmbar .bm, #bmMore')) return;
    if (e.button === 2 && (settling() || e.target.closest('#bmbar'))) return;
    close();
  }, true);
  addEventListener('resize', () => { if (!settling()) close(); measure(); });
  // Пока тащат, меню не закрывается: оно и есть то, куда кладут.
  addEventListener('blur', () => { if (!settling() && !drag) close(); });
  document.addEventListener('keydown', (e) => {
    if (!isOpen()) return;
    const stop = () => { e.preventDefault(); e.stopImmediatePropagation(); };
    const btns = enabled();
    const cur = btns[sel];
    if (e.key === 'Escape') { stop(); if (stack.length > 1) leave(); else close(); }
    else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      stop();
      if (!btns.length) return;
      const n = btns.length;
      sel = e.key === 'ArrowDown' ? (sel + 1) % n : sel < 0 ? n - 1 : (sel - 1 + n) % n;
      highlight();
      btns[sel].scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'ArrowRight') {
      stop();
      const r = cur && rows[+cur.dataset.i];
      if (r?.node?.folder) enter(r.node);
    } else if (e.key === 'ArrowLeft' || e.key === 'Backspace') { stop(); leave(); }
    else if ((e.key === 'Enter' || e.key === ' ') && cur) { stop(); runRow(rows[+cur.dataset.i], e); }
    else if (e.key === 'Tab') stop();
    else if (!['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) close();
  }, true);

  return {
    // Список закладок из Rust.
    onList(m) {
      endDrag(false);
      items = Array.isArray(m.items) ? m.items : [];
      tree = build(items);
      close();
      render();
    },
    // Настройка «Панель закладок» (Ctrl+Shift+B).
    configure(on) {
      if (want === !!on) { measure(); return; }
      endDrag(false);
      want = !!on;
      render();
    },
    count: () => items.length,
    isOpen,
    close,
  };
}
