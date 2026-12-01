'use strict';
// Бета стала закрытой. Кто был в открытой бете, получает приглашение: окошко
// под кнопкой «Бета-тест» на панели просит ник в Telegram — добавить человека
// в группу бета-тестеров. Ник проверяет и отправляет Rust (src/update/beta.rs).
// Ник отправлен — бета-сборка остаётся, пока заявку не рассмотрят. «Не надо»
// (или отказ) — бета-сборка возвращается на обычную версию: Windows — сама,
// на Arch окошко показывает команду (её же — кнопка на панели, пока она нужна).
function createBetaInvite(ax) {
  const $ = (s, r = document) => r.querySelector(s);
  const btn = $('#bivBtn');
  const panel = $('#bivp');
  const NICK = /^@?[A-Za-z][A-Za-z0-9_]{4,31}$/;

  let u = null;
  // Окошко открывается само один раз за запуск — дальше по кнопке.
  let autoOpened = false;
  let sent = false;

  const isOpen = () => panel.classList.contains('on');
  const invite = () => !!u?.beta_invite;
  // Откат на Arch — командой: окошко с ней нужно, пока Axiom не переставили.
  const command = () => (u?.rollback && u.how !== 'in_place' && u.command ? u.command : '');
  const wanted = () => invite() || !!command();

  function renderBtn() {
    const show = wanted() || isOpen();
    const appear = show && btn.hidden;
    setShown(btn, show);
    btn.querySelector('.upd-t').textContent = invite() ? 'Бета-тест' : 'Обычная версия';
    btn.title = invite() ? 'Бета-тест стал закрытым: приглашение в группу бета-тестеров' : 'Как вернуться на обычную версию Axiom';
    if (appear && ax.speed()) {
      btn.classList.remove('in');
      void btn.offsetWidth;
      btn.classList.add('in');
      setTimeout(() => btn.classList.remove('in'), ax.ms(2200) + 50);
    }
  }

  function body() {
    const head = `<div class="upp-head"><span class="upp-logo">${logoSvg(36, 'biv')}</span>
      <span class="upp-t"><b>Бета-тест стал закрытым</b><small>${invite() ? 'Приглашение для бета-тестеров' : 'Возврат на обычную версию'}</small></span></div>`;
    if (invite()) {
      return `${head}
        <p class="upp-msg">Спасибо, что тестировали Axiom! Бета-версии теперь — для группы бета-тестеров в Telegram.
          Оставьте свой ник, и мы добавим вас в группу, а до тех пор останется эта версия. «Не надо» — Axiom вернётся на обычную.</p>
        <div class="biv-field"><input type="text" id="bivNick" maxlength="64" spellcheck="false" autocomplete="off" placeholder="@ваш_ник в Telegram" aria-label="Ник в Telegram"></div>
        <small class="biv-err" id="bivErr" hidden>Не похоже на ник: 5–32 латинские буквы, цифры или _</small>
        <div class="upp-acts"><button class="btn ghost" data-a="no">Не надо</button><button class="btn primary" data-a="send"${sent ? ' disabled' : ''}>${sent ? 'Отправляю…' : 'Отправить'}</button></div>`;
    }
    return `${head}
      <p class="upp-msg">Чтобы вернуться на обычную версию, выполните в терминале:</p>
      <pre class="biv-cmd">${ax.esc(command())}</pre>
      <div class="upp-acts"><button class="btn ghost" data-a="ok">Позже</button><button class="btn primary" data-a="copy">${icon('copy')}Скопировать</button></div>`;
  }

  function position() {
    const anchor = btn.hidden ? $('#setBtn') : btn;
    const r = anchor.getBoundingClientRect();
    const w = Math.min(400, innerWidth - 16);
    panel.style.width = w + 'px';
    const h = panel.offsetHeight;
    const left = Math.min(Math.max(8, r.right - w), innerWidth - 8 - w);
    const up = r.bottom + 6 + h > innerHeight - 8 && r.top - 6 - h >= 8;
    panel.classList.toggle('up', up);
    Object.assign(panel.style, { left: Math.round(left) + 'px', top: Math.round(up ? r.top - 6 - h : r.bottom + 6) + 'px' });
  }

  function paint() {
    const typed = $('#bivNick')?.value ?? '';
    panel.innerHTML = body();
    const nick = $('#bivNick');
    if (nick) nick.value = typed;
  }

  function open() {
    if (isOpen() || !wanted()) return;
    paint();
    panel.classList.add('on');
    btn.classList.add('on');
    renderBtn();
    position();
    ax.setOverlay('biv', true);
    requestAnimationFrame(() => $('#bivNick')?.focus());
  }
  function close() {
    if (!isOpen()) return;
    panel.classList.remove('on');
    btn.classList.remove('on');
    ax.setOverlay('biv', false);
    renderBtn();
  }

  function send() {
    const nick = $('#bivNick');
    const v = nick.value.trim().replace(/^https?:\/\/(t|telegram)\.me\//i, '').replace(/\/$/, '');
    const ok = NICK.test(v);
    $('#bivErr').hidden = ok;
    nick.classList.toggle('bad', !ok);
    if (!ok) { nick.focus(); return; }
    sent = true;
    paint();
    ax.send({ cmd: 'beta_invite', telegram: v });
  }

  btn.addEventListener('click', () => (isOpen() ? close() : open()));
  document.addEventListener('mousedown', (e) => {
    if (isOpen() && !e.target.closest('#bivp,#bivBtn')) close();
  }, true);
  addEventListener('resize', () => { if (isOpen()) position(); });
  panel.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && e.target.id === 'bivNick') { e.preventDefault(); send(); }
    if (e.key === 'Escape') { e.preventDefault(); close(); }
  });
  panel.addEventListener('click', (e) => {
    switch (e.target.closest('[data-a]')?.dataset.a) {
      case 'send': send(); break;
      case 'no': ax.send({ cmd: 'beta_invite', telegram: null }); close(); break;
      case 'copy': ax.copyText(command()); ax.toast('Команда скопирована'); close(); break;
      case 'ok': close(); break;
      default: break;
    }
  });

  // Состояние обновлений из Rust: приглашение ещё ждёт ответа, идёт откат.
  function onState(m) {
    u = m;
    // Rust ответил (ник принят — приглашения больше нет, или не принят) — снова можно жать.
    sent = false;
    if (isOpen()) {
      if (!wanted()) close();
      else { paint(); position(); }
    }
    renderBtn();
    if (wanted() && !autoOpened && !ax.blocked()) {
      autoOpened = true;
      // Сначала пусть окно дорисуется: окошко появляется под своей кнопкой.
      setTimeout(open, ax.ms(600) + 200);
    }
  }

  return { onState, close, isOpen, reposition: () => { if (isOpen()) requestAnimationFrame(position); } };
}
