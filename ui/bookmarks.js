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
  function child(node, name) {
    let f = node.map.get(name);
    if (!f) {
      f = { folder: true, name, kids: [], map: new Map() };
      node.map.set(name, f);
      node.kids.push(f);
    }
    return f;
  }
  function build(raw) {
    const root = { kids: [], map: new Map() };
    const other = { folder: true, name: 'Другие закладки', kids: [], map: new Map() };
    for (const b of raw) {
      if (!b || typeof b.url !== 'string' || !/^https?:\/\//i.test(b.url)) continue;
      let parts = String(b.folder || '').split(' / ').map((p) => p.trim()).filter(Boolean);
      let node = root;
      if (parts[0] === BAR) parts = parts.slice(1);
      else if (parts.length) node = other;
      for (const p of parts) node = child(node, p);
      node.kids.push({ url: b.url, title: String(b.title || '') });
    }
    // Один корень вне панели («Другие закладки» из Chrome) — он сам и есть папка в конце.
    const tail = other.kids.length === 1 && other.kids[0].folder ? other.kids[0] : other;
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
        return `<button class="tm-i${n.folder ? ' dir' : ''}" data-i="${i}" role="menuitem"${tip}><span class="tm-ic">${ic}</span><span class="tm-t bm-t">${ax.esc(label(n))}</span>${tail}</button>`;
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
      openFolder({ folder: true, name: 'Ещё', kids: tree.kids.slice(fit) }, b);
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
    if (!isOpen() || !anchor) return;
    const b = e.target.closest('.bm.dir, .bm-more:not(.off)');
    if (!b || b === anchor) return;
    if (b === more) openFolder({ folder: true, name: 'Ещё', kids: tree.kids.slice(fit) }, b);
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

  document.addEventListener('mousedown', (e) => {
    if (!isOpen() || e.target.closest('#bmm')) return;
    // Клик по кнопке панели решает её обработчик (открыть другую папку или закрыть эту).
    if (e.button === 0 && e.target.closest('#bmbar .bm, #bmMore')) return;
    if (e.button === 2 && (settling() || e.target.closest('#bmbar'))) return;
    close();
  }, true);
  addEventListener('resize', () => { if (!settling()) close(); measure(); });
  addEventListener('blur', () => { if (!settling()) close(); });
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
      items = Array.isArray(m.items) ? m.items : [];
      tree = build(items);
      close();
      render();
    },
    // Настройка «Панель закладок» (Ctrl+Shift+B).
    configure(on) {
      if (want === !!on) { measure(); return; }
      want = !!on;
      render();
    },
    count: () => items.length,
    isOpen,
    close,
  };
}
