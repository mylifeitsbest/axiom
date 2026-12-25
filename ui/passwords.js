'use strict';
// Локальный менеджер паролей: раздел настроек, предложения сохранения и
// панель автозаполнения. Список никогда не содержит сами пароли.

function createPasswords(ax) {
  const $ = (s, r = document) => r.querySelector(s);
  const { esc } = ax;
  const sheet = $('#sheet');
  const popup = $('#pwp');
  const button = $('#pwBtn');
  let enabled = true;
  let status = { configured: false, unlocked: false };
  let quickRequest = 0;
  let quickTimer = 0;
  let containers = [];
  let entries = [];
  let selected = '';
  let query = '';
  let editor = null;
  let editorVersion = 0;
  let shownEditorVersion = -1;
  let error = '';
  let awaiting = 0;
  let pendingAction = '';
  let serial = 1;
  let confirmAction = '';
  let confirmTimer = 0;
  let offer = null;
  let fill = null;
  // Итог последнего импорта или экспорта.
  let csvResult = '';
  // Откуда можно перенести пароли (браузеры и прежний Axiom) и чья подсказка открыта.
  let sources = null;
  let sourcesAsked = false;
  let howto = '';
  // «Оставить» у предложения убрать копии паролей из движка: до блокировки не показываем.
  let engineKept = false;
  // Показать в папке файл последнего экспорта.
  let exported = false;
  // Пароли только что перенесены из файла CSV: предложить удалить его.
  let importedFile = false;
  // Пароль, показанный в форме записи, живёт в ней недолго.
  const REVEAL_MS = 30 * 1000;
  let revealTimer = 0;

  const request = (cmd, params = {}, action = '') => {
    awaiting = serial++;
    pendingAction = action;
    error = '';
    ax.send({ cmd, request: awaiting, ...params });
    return awaiting;
  };
  function refresh() {
    if (!enabled || awaiting) return;
    if (!status.unlocked) request('password_list', { container: null, q: '' }, 'refresh');
    syncSheet();
  }
  function setEnabled(on) {
    if (enabled === on) return;
    enabled = on;
    if (!enabled) {
      close();
      awaiting = 0; pendingAction = ''; error = '';
      confirmAction = ''; clearTimeout(confirmTimer);
      onState({ request: 0, state: { status: { unlocked: false, configured: false } } });
    } else if (shown()) refresh();
    render(ax.activeTab());
    syncSheet();
  }
  const containerName = id => containers.find(c => c.id === id)?.name || 'Контейнер';
  const host = origin => { try { return new URL(origin).host; } catch { return origin; } };

  function sectionHtml() {
    return `
      <div class="card">
        <div class="srow" data-kw="отключить включить пароль менеджер паролей автозаполнение сохранение">
          <label class="sl" for="pwEnabled"><b>Менеджер паролей</b><small>Предлагать сохранять и подставлять логины на сайтах. Отключение сохранит записи и уберёт подсказки во всех окнах.</small></label>
          <span class="sc"><input id="pwEnabled" class="tg" type="checkbox" ${enabled ? 'checked' : ''}></span>
        </div>
        <div class="srow col" data-kw="генератор генерация случайный сложный пароль">
          <span class="sl"><b>Генератор паролей</b><small>Работает на устройстве даже при выключенном менеджере. Результат исчезнет через 30 секунд.</small></span>
          <div class="pw-generator">
            <label>Длина <input id="pwQuickLength" type="number" min="8" max="128" required value="20"></label>
            <label><input id="pwQuickUpper" type="checkbox" checked>A–Z</label>
            <label><input id="pwQuickNumbers" type="checkbox" checked>Цифры</label>
            <label><input id="pwQuickSymbols" type="checkbox" checked>Символы</label>
            <button class="btn" data-pw="quick">Сгенерировать</button>
          </div>
          <div class="pw-actions" id="pwQuickResult" hidden>
            <label class="pw-field"><input id="pwQuick" type="password" readonly autocomplete="off" aria-label="Сгенерированный пароль"></label>
            <button class="ib sm" data-pw="quick-show" title="Показать или скрыть пароль">${icon('eye')}</button>
            <button class="btn" data-pw="quick-copy">${icon('copy')}Копировать</button>
          </div>
        </div>
      </div>
      <div class="card pw-gate" id="pwGate"></div>
      <div id="pwManager" hidden>
        <div class="card pw-tools">
          <div class="srow" data-kw="сохранённые пароли"><span class="sl"><b>Сохранённые пароли</b><small>Ключ шифрования защищён вашей системой. Пароли доступны в этом сеансе компьютера.</small></span>
            <span class="sc"><button class="btn primary" data-pw="new">${icon('plus')}Добавить</button></span></div>
          <div class="srow col" data-kw="контейнеры изолированные личные работа группы"><label class="sl" for="pwContainer"><b>Изолированный контейнер</b><small>У каждого контейнера свой ключ. Это группы паролей, а не контейнеры вкладок Firefox.</small></label>
            <span class="inline"><select id="pwContainer"></select><input type="text" id="pwContainerName" maxlength="80" placeholder="Название нового контейнера"><button class="btn" data-pw="container-add">Создать</button></span>
            <span class="inline"><button class="btn" data-pw="container-rename">Переименовать</button><button class="btn ghost danger" data-pw="container-delete">Удалить контейнер</button></span>
            <small class="pw-confirm" id="pwContainerConfirm" hidden>Нажмите удаление ещё раз: записи этого контейнера будут удалены безвозвратно.</small></div>
          <div class="srow" data-kw="поиск паролей сайты логины"><label class="sfind pw-find">${icon('search')}<input id="pwSearch" type="text" placeholder="Сайт или логин" spellcheck="false"></label></div>
        </div>
        <div class="pw-error" id="pwError" role="alert" hidden></div>
        <div class="pw-damaged" id="pwDamaged" role="status" hidden></div>
        <div id="pwEditor"></div>
        <div class="card pw-list" id="pwList"></div>
        <div class="pw-engine" id="pwEngine" hidden></div>
        <div class="card" id="pwLegacy" hidden>
          <div class="srow col" data-kw="забыл сброс мастер пароль старые записи восстановить">
            <span class="sl"><b>Пароли из предыдущей версии Axiom</b><small>Новый менеджер уже работает. Если помните прежний мастер-пароль, введите его один раз для переноса. Забыли его? Оставьте поле пустым. Старые файлы останутся отдельно, их можно перенести позже.</small></span>
            <span class="inline"><input id="pwOld" type="password" maxlength="1024" autocomplete="off" aria-label="Прежний мастер-пароль" placeholder="Прежний мастер-пароль"><button class="btn" data-pw="legacy">Перенести</button></span>
          </div>
        </div>
        <div class="card pw-move" id="pwMove">
          <div class="srow col" data-kw="перенос перенести импорт из браузера csv google chrome edge яндекс opera brave vivaldi firefox bitwarden файл"><span class="sl"><b>Перенести пароли из другого браузера</b><small>В выбранный контейнер (если выбраны все — в первый). Уже сохранённые пароли не меняются.</small></span>
            <div class="pw-sources" id="pwSources"></div>
            <div class="pw-howto" id="pwHowto" hidden></div>
            <small class="pw-result" id="pwCsvResult" role="status" hidden></small></div>
          <div class="srow col" data-kw="экспорт выгрузить сохранить файл csv"><span class="sl"><b>Выгрузить пароли в файл</b><small>Выбранный контейнер или все — в CSV для другого менеджера.</small></span>
            <button class="btn" data-pw="export">Выгрузить</button>
            <small class="pw-warn">${icon('shield')}<span>В этом файле пароли не зашифрованы — удалите его после переноса. Не открывайте его в Excel и других таблицах: они могут выполнить формулы из полей.</span></small></div>
        </div>
        <div class="note">${icon('shield')}<span>Сайты, логины, пароли и заметки зашифрованы локально. При потере системного ключа восстановить их нельзя.</span></div>
      </div>`;
  }

  function renderGate() {
    const gate = $('#pwGate', sheet);
    if (!gate) return;
    $('#pwEnabled', sheet).checked = enabled;
    gate.hidden = !enabled || status.unlocked;
    $('#pwManager', sheet).hidden = !enabled || !status.unlocked;
    $('#pwLegacy', sheet).hidden = !status.legacy;
    const busy = pendingAction === 'refresh';
    gate.innerHTML = gate.hidden ? '' : `<div class="srow">
      <span class="sl"><b>${busy ? 'Открываем пароли…' : 'Локальное хранилище'}</b><small role="status">${esc(error || 'Шифрование с помощью системного ключа')}</small></span>
      ${busy ? '' : '<button class="btn" data-pw="retry">Открыть пароли</button>'}</div>`;
  }

  function renderContainers() {
    const pick = $('#pwContainer', sheet);
    if (!pick) return;
    if (selected && !containers.some(c => c.id === selected)) selected = '';
    if (!selected && containers.length) selected = containers[0].id;
    pick.innerHTML = `${containers.map(c => `<option value="${esc(c.id)}" ${c.id === selected ? 'selected' : ''}>${esc(c.name)} · ${c.entries}</option>`).join('')}<option value="" ${selected ? '' : 'selected'}>Все контейнеры</option>`;
    pick.disabled = !containers.length;
    $('#pwContainerConfirm', sheet).hidden = confirmAction !== 'container';
    const del = $('[data-pw="container-delete"]', sheet);
    if (del) del.textContent = confirmAction === 'container' ? 'Подтвердить удаление' : 'Удалить контейнер';
  }

  // Тысячи записей (после переноса из браузера) рисуются долго: сначала LIST_LIMIT
  // строк, остальные — поиском или кнопкой «Показать все».
  const LIST_LIMIT = 200;
  let listAll = false;
  function renderList() {
    const box = $('#pwList', sheet);
    if (!box) return;
    const q = query.trim().toLowerCase();
    const found = entries.filter(e => (!selected || e.container === selected) &&
      (!q || e.origin.toLowerCase().includes(q) || e.username.toLowerCase().includes(q)));
    const shown = listAll ? found : found.slice(0, LIST_LIMIT);
    const more = found.length - shown.length;
    box.innerHTML = !entries.length
      ? '<div class="srow pw-empty"><span class="sl"><b>Паролей пока нет</b><small>Добавьте запись здесь или войдите на сайт — Axiom предложит сохранить пароль.</small></span></div>'
      : !shown.length ? '<div class="srow pw-empty"><span class="sl"><small>В этом контейнере ничего не найдено.</small></span></div>'
      : shown.map(e => `<div class="srow pw-row">
          <span class="pw-site">${icon('key')}<span class="sl"><b>${esc(host(e.origin))}</b><small>${esc(e.username || 'Без логина')} · ${esc(containerName(e.container))}</small></span></span>
          <span class="sc"><button class="btn" data-pw-edit="${esc(e.id)}" data-container="${esc(e.container)}">Изменить</button>
          <button class="ib sm danger" data-pw-delete="${esc(e.id)}" data-container="${esc(e.container)}" title="${confirmAction === `entry:${e.id}` ? 'Нажмите ещё раз для удаления' : 'Удалить запись'}">${icon(confirmAction === `entry:${e.id}` ? 'check' : 'trash')}</button></span></div>`).join('') +
        (more > 0 ? `<div class="srow pw-more"><span class="sl"><small>Показаны первые ${shown.length} из ${found.length}. Нужную запись быстрее найти поиском.</small></span><span class="sc"><button class="btn" data-pw="list-all">Показать все</button></span></div>` : '');
  }

  // ---------- перенос из других браузеров ----------
  // Как выгрузить пароли файлом из каждого браузера: адрес страницы (если его можно
  // открыть прямо) и шаги. Chrome и Edge часть паролей шифруют ключом, который отдают
  // только себе, — такие переезжают только так. Firefox и Яндекс — всегда так.
  const HOWTO = {
    chrome: { addr: 'chrome://password-manager/settings', steps: ['Откройте этот адрес в Chrome', 'Нажмите «Экспортировать» у пункта «Экспорт паролей» и сохраните файл'] },
    chromium: { addr: 'chrome://password-manager/settings', steps: ['Откройте этот адрес в Chromium', 'Нажмите «Экспортировать» у пункта «Экспорт паролей» и сохраните файл'] },
    brave: { addr: 'brave://password-manager/settings', steps: ['Откройте этот адрес в Brave', 'Нажмите «Экспортировать» у пункта «Экспорт паролей» и сохраните файл'] },
    edge: { steps: ['В Edge нажмите Alt+F и выберите «Пароли»', 'Нажмите «⋯» справа вверху → «Экспорт паролей» → «Экспорт» и сохраните файл'] },
    opera: { addr: 'opera://settings/passwords', steps: ['Откройте этот адрес в Opera', 'Нажмите «⋮» напротив «Сохранённые пароли» → «Экспорт паролей» и сохраните файл'] },
    opera_gx: { addr: 'opera://settings/passwords', steps: ['Откройте этот адрес в Opera GX', 'Нажмите «⋮» напротив «Сохранённые пароли» → «Экспорт паролей» и сохраните файл'] },
    vivaldi: { addr: 'vivaldi://password-manager/settings', steps: ['Откройте этот адрес в Vivaldi', 'Нажмите «Экспортировать» у пункта «Экспорт паролей» и сохраните файл'] },
    yandex: { steps: ['В Яндекс Браузере нажмите ☰ → «Пароли и данные»', 'Нажмите «⋯» справа вверху → «Экспортировать пароли» → «В файл CSV» и сохраните файл'] },
    firefox: { addr: 'about:logins', steps: ['Откройте этот адрес в Firefox', 'Нажмите «⋯» справа вверху → «Экспорт паролей…» и сохраните файл'] },
    zen: { addr: 'about:logins', steps: ['Откройте этот адрес в Zen', 'Нажмите «⋯» справа вверху → «Экспорт паролей…» и сохраните файл'] },
  };
  const target = () => selected || containers[0]?.id || '';
  const count = (n, one, few, many) => {
    const m10 = n % 10, m100 = n % 100;
    return `${n} ${m10 === 1 && m100 !== 11 ? one : m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14) ? few : many}`;
  };
  const browserList = () => (sources || []).filter(src => src.id !== 'axiom');

  function renderSources() {
    const box = $('#pwSources', sheet);
    if (!box) return;
    const busy = pendingAction === 'import';
    const discover = sources === null ? `<button class="pick pw-src" data-pw="discover" ${sourcesAsked ? 'disabled' : ''}><span>${sourcesAsked ? 'Ищем…' : 'Найти браузеры'}</span><small>На этом компьютере</small></button>` : '';
    box.innerHTML = discover + browserList().map(src => {
      const sub = src.direct ? count(src.direct, 'пароль', 'пароля', 'паролей')
        : src.locked ? `${count(src.locked, 'пароль', 'пароля', 'паролей')} · файлом` : 'файлом';
      return `<button class="pick pw-src${howto === src.id ? ' on' : ''}" data-pw-src="${esc(src.id)}" ${busy ? 'disabled' : ''}><span>${esc(src.name)}</span><small>${esc(sub)}</small></button>`;
    }).join('') + `<button class="pick pw-src" data-pw="csv-pick" ${busy ? 'disabled' : ''}><span>${icon('download')}Файл CSV…</span><small>Bitwarden, Safari и другие</small></button>`;
    box.classList.toggle('busy', busy);

    const how = $('#pwHowto', sheet);
    const src = (sources || []).find(item => item.id === howto);
    const text = HOWTO[howto];
    how.hidden = !src || !text;
    if (!how.hidden) {
      const lead = src.direct && src.locked
        ? `Остальные ${count(src.locked, 'пароль', 'пароля', 'паролей')} ${esc(src.from)} зашифровал ключом, который отдаёт только сам себе. Их переносят файлом:`
        : `Пароли ${esc(src.from)} переносятся файлом:`;
      const steps = [...text.steps, 'Выберите сохранённый файл здесь — и удалите его после переноса: пароли в нём не зашифрованы'];
      how.innerHTML = `<b>${lead}</b>
        ${text.addr ? `<span class="pw-addr"><code>${esc(text.addr)}</code><button class="ib sm" data-pw="copy-addr" data-addr="${esc(text.addr)}" title="Копировать адрес">${icon('copy')}</button></span>` : ''}
        <ol>${steps.map(step => `<li>${esc(step)}</li>`).join('')}</ol>
        <span class="pw-actions"><button class="btn primary" data-pw="csv-pick" ${busy ? 'disabled' : ''}>Выбрать файл…</button><button class="btn ghost" data-pw="howto-close">Закрыть</button></span>`;
    }

    // Прежний Axiom сам запоминал пароли на сайтах: перенести их — одна кнопка, а
    // когда все они уже в хранилище — убрать их копии у движка.
    const engine = $('#pwEngine', sheet);
    const old = (sources || []).find(item => item.id === 'axiom');
    const copies = !!old?.direct && !old.fresh && !engineKept;
    engine.hidden = !old?.fresh && !copies;
    if (copies) {
      engine.innerHTML = `<span class="sl"><b>Пароли перенесены</b><small>Их копии остались и у самого движка. Хранилищу Axiom эти копии больше не нужны.</small></span>
        <span class="sc"><button class="btn" data-pw="engine-clear">Убрать копии из движка</button><button class="ib sm" data-pw="engine-keep" title="Оставить">${icon('x')}</button></span>`;
    } else if (old?.fresh) {
      engine.innerHTML = `<span class="sl"><b>Axiom раньше сам запоминал пароли: ${count(old.fresh, 'пароль', 'пароля', 'паролей')}</b><small>Их не было видно в настройках. Перенесите их в хранилище — здесь их можно смотреть и менять.</small></span>
        <span class="sc"><button class="btn primary" data-pw-src="axiom" ${busy ? 'disabled' : ''}>Перенести</button></span>`;
    }
  }

  function askSources() {
    if (!enabled || !shown() || sourcesAsked || !status.unlocked) return;
    sourcesAsked = true;
    ax.send({ cmd: 'password_sources', request: serial++ });
  }

  function onSources(m) {
    if (!enabled || !status.unlocked) return;
    sources = Array.isArray(m.sources) ? m.sources : [];
    renderSources();
  }

  function importFrom(id) {
    const src = (sources || []).find(item => item.id === id);
    if (!src || !target()) return;
    if (!src.direct) { howto = howto === id ? '' : id; renderSources(); return; }
    howto = '';
    csvResult = '';
    request('password_import', { container: target(), source: id }, 'import');
    syncSheet();
  }

  // Файл выбирается в системном окне: его читает Rust, и путь к файлу интерфейсу не нужен.
  function importFile() {
    if (!target() || pendingAction === 'import') return;
    howto = '';
    csvResult = '';
    request('password_import', { container: target(), source: 'csv' }, 'import');
    syncSheet();
  }

  function renderEditor(force = false) {
    const box = $('#pwEditor', sheet);
    if (!box) return;
    if (!editor) { box.innerHTML = ''; shownEditorVersion = -1; return; }
    if (!force && shownEditorVersion === editorVersion) return;
    shownEditorVersion = editorVersion;
    const isNew = !editor.id;
    box.innerHTML = `<div class="card pw-editor"><div class="srow col" data-kw="редактировать запись пароль генератор">
      <span class="sl"><b>${isNew ? 'Новая запись' : 'Изменить запись'}</b><small>Пароль запрошен только для этой записи и не появляется в общем списке.</small></span>
      <label class="pw-field">Сайт<input id="pwOrigin" type="text" maxlength="2048" value="${esc(editor.origin)}" placeholder="https://example.com" spellcheck="false"></label>
      <label class="pw-field">Логин<input id="pwUsername" type="text" maxlength="1024" value="${esc(editor.username)}" autocomplete="off"></label>
      <label class="pw-field">Пароль<span class="pw-secret"><input id="pwPassword" type="${editor.show ? 'text' : 'password'}" maxlength="4096" value="${esc(editor.password)}" autocomplete="off"${editor.hidden ? ' placeholder="Скрыт. Оставьте пустым — пароль не изменится"' : ''}><button class="ib sm" data-pw="show" title="${editor.hidden ? 'Показать сохранённый пароль' : 'Показать или скрыть'}">${icon(editor.show ? 'eyeOff' : 'eye')}</button></span></label>
      <label class="pw-field">Контейнер<select id="pwEditContainer" ${isNew ? '' : 'disabled'}>${containers.map(c => `<option value="${esc(c.id)}" ${c.id === editor.container ? 'selected' : ''}>${esc(c.name)}</option>`).join('')}</select></label>
      <label class="pw-field">Заметка<textarea id="pwNote" maxlength="8192">${esc(editor.note || '')}</textarea></label>
      <div class="pw-generator"><b>Генератор</b><label>Длина <input id="pwGenLength" required type="number" min="8" max="128" value="${editor.genLength || 20}"></label>
        <label><input id="pwGenUpper" type="checkbox" ${editor.genUpper === false ? '' : 'checked'}>A–Z</label><label><input id="pwGenNumbers" type="checkbox" ${editor.genNumbers === false ? '' : 'checked'}>Цифры</label><label><input id="pwGenSymbols" type="checkbox" ${editor.genSymbols === false ? '' : 'checked'}>Символы</label>
        <button class="btn" data-pw="generate">Сгенерировать</button></div>
      <div class="pw-actions"><button class="btn primary" data-pw="save">Сохранить</button>
        ${editor.password ? `<button class="btn" data-pw="copy">${icon('copy')}Копировать пароль</button>` : ''}<button class="btn ghost" data-pw="cancel">Отмена</button></div>
    </div></div>`;
  }

  function syncSheet() {
    if (!$('#pwGate', sheet)) return;
    watchSection();
    renderGate();
    $('[data-pw="export"]', sheet).textContent = confirmAction === 'export' ? 'Подтвердить выгрузку в открытый CSV' : 'Выгрузить';
    $('[data-pw="legacy"]', sheet).disabled = pendingAction === 'legacy';
    if (!status.unlocked) {
      renderEditor();
      $('#pwList', sheet).replaceChildren();
      $('#pwContainer', sheet).replaceChildren();
      $('#pwOld', sheet).value = '';
      $('#pwSearch', sheet).value = query = '';
      $('#pwContainerName', sheet).value = '';
      $('#pwSources', sheet).replaceChildren();
      $('#pwEngine', sheet).replaceChildren();
      $('#pwHowto', sheet).replaceChildren();
      $('#pwCsvResult', sheet).replaceChildren();
      selected = '';
      return;
    }
    renderContainers();
    renderList();
    renderEditor();
    const err = $('#pwError', sheet);
    if (err) { err.hidden = !error; err.textContent = error; }
    const result = $('#pwCsvResult', sheet);
    if (result) {
      result.hidden = !csvResult;
      result.textContent = csvResult;
      if (exported && csvResult) result.insertAdjacentHTML('beforeend', ` <button class="btn ghost sm" data-pw="export-show">Показать в папке</button>`);
      if (importedFile && csvResult) result.insertAdjacentHTML('beforeend', ` <button class="btn ghost sm danger" data-pw="import-delete">Удалить этот файл CSV</button>`);
    }
    renderSources();
    const damaged = $('#pwDamaged', sheet);
    if (damaged) {
      const lines = [];
      if (status.damaged) lines.push(`Отложено повреждённых записей и контейнеров: ${status.damaged}. Они не удалены — лежат в папке passwords-os профиля с расширением .bad, остальные пароли на месте.`);
      if (status.unreadable) lines.push(`Не удалось прочитать записей: ${status.unreadable} — файл занят другой программой или сохранён более новой версией Axiom. Они остались на месте и появятся, когда прочитаются.`);
      damaged.hidden = !lines.length;
      damaged.textContent = lines.join(' ');
    }
  }

  // ---------- показанный пароль не остаётся в форме ----------
  // Пароль, открытый кнопкой «Изменить», убирается из формы через 30 секунд
  // и сразу, как только настройки или этот раздел скрыты. Свой, набранный или
  // сгенерированный пароль не трогаем: это несохранённый ввод человека.
  function forgetRevealed() {
    clearTimeout(revealTimer);
    revealTimer = 0;
    if (!editor || !editor.revealed || !editor.password) return;
    editor.password = '';
    editor.revealed = false;
    editor.hidden = true;
    editor.show = false;
    // Правим поле на месте, без перерисовки формы: курсор в заметке или логине
    // остаётся там, где человек печатает.
    const input = $('#pwPassword', sheet);
    if (input) { input.value = ''; input.type = 'password'; input.placeholder = 'Скрыт. Оставьте пустым — пароль не изменится'; }
    const eye = $('[data-pw="show"]', sheet);
    if (eye) { eye.innerHTML = icon('eye'); eye.title = 'Показать сохранённый пароль'; }
    $('[data-pw="copy"]', sheet)?.remove();
  }
  function armReveal() {
    clearTimeout(revealTimer);
    revealTimer = setTimeout(forgetRevealed, REVEAL_MS);
  }
  function forgetQuick() {
    clearTimeout(quickTimer);
    quickRequest = 0;
    const input = $('#pwQuick', sheet);
    if (!input) return;
    input.value = '';
    input.type = 'password';
    $('#pwQuickResult', sheet).hidden = true;
  }
  const shown = () => {
    const section = $('#pwGate', sheet)?.closest('.ssec');
    return sheet.classList.contains('on') && !document.hidden && !!section && !section.hidden;
  };
  function onVisibility() {
    if (shown()) return;
    forgetRevealed();
    forgetQuick();
    const old = $('#pwOld', sheet);
    if (old) old.value = '';
    confirmAction = '';
  }
  let watched = null;
  function watchSection() {
    const section = $('#pwGate', sheet)?.closest('.ssec');
    if (!section || section === watched) return;
    watched = section;
    new MutationObserver(onVisibility).observe(section, { attributes: true, attributeFilter: ['hidden'] });
  }
  new MutationObserver(onVisibility).observe(sheet, { attributes: true, attributeFilter: ['class'] });
  document.addEventListener('visibilitychange', onVisibility);

  // Опасное действие — вторым нажатием за 5 секунд. (Имя не `arm`: так ниже зовётся
  // взвод кнопок окошка у адресной строки, и одно объявление перекрыло бы другое.)
  function confirmTwice(key) {
    clearTimeout(confirmTimer);
    if (confirmAction === key) { confirmAction = ''; return true; }
    confirmAction = key;
    confirmTimer = setTimeout(() => { confirmAction = ''; syncSheet(); }, 5000);
    syncSheet();
    return false;
  }

  function newEditor(password = '') {
    if (!containers.length) { error = 'Сначала создайте контейнер'; syncSheet(); return; }
    editor = { id: null, container: selected || containers[0].id, origin: '', username: '', password, note: '', show: !!password };
    editorVersion++;
    syncSheet();
    $('#pwOrigin', sheet)?.focus();
  }

  function onState(m) {
    if (!enabled && m.state?.status?.unlocked) return;
    if (m.error) {
      if (m.request !== awaiting) return;
      awaiting = 0;
      pendingAction = '';
      error = m.error;
      syncSheet();
      if (shown()) ax.toast(error);
      return;
    }
    if (!m.state) {
      // Окно выбора файла закрыли — ждать нечего.
      if (m.request && m.request === awaiting) { awaiting = 0; pendingAction = ''; syncSheet(); }
      return;
    }
    if (m.request !== 0 && m.request !== awaiting) return;
    status = m.state.status || status;
    containers = Array.isArray(m.state.containers) ? m.state.containers : [];
    entries = Array.isArray(m.state.entries) ? m.state.entries : [];
    if (m.request === awaiting) {
      awaiting = 0;
      if (pendingAction === 'legacy') {
        csvResult = m.state.notice || '';
        exported = importedFile = false;
        ax.toast(csvResult);
        selected = containers.find(c => c.entries)?.id || '';
      }
      if (pendingAction === 'save') { editor = null; editorVersion++; clearTimeout(revealTimer); }
      if (pendingAction === 'export') { ax.toast('Пароли выгружены в файл'); exported = true; importedFile = false; }
      if (pendingAction === 'import') {
        exported = false;
        const done = m.state.imported;
        ax.toast(done?.added ? `Перенесено: ${count(done.added, 'пароль', 'пароля', 'паролей')}` : 'Перенос паролей завершён');
        // Браузер оставил часть паролей себе — сразу показываем, как забрать их файлом.
        if (done && done.locked && HOWTO[done.source]) howto = done.source;
        importedFile = done?.source === 'csv';
        sourcesAsked = false;
      }
      if (['export', 'import'].includes(pendingAction)) csvResult = m.state.notice || '';
      pendingAction = '';
      error = '';
    }
    if (!status.unlocked) {
      editor = null; csvResult = ''; clearTimeout(revealTimer); locked();
      confirmAction = ''; clearTimeout(confirmTimer);
      sources = null; sourcesAsked = false; howto = ''; engineKept = false; exported = false; importedFile = false;
    }
    syncSheet();
    if (sources) askSources();
  }

  function onRecord(m) {
    if (m.request !== awaiting) return;
    awaiting = 0;
    const action = pendingAction;
    pendingAction = '';
    if (!enabled || !status.unlocked) return;
    if (m.error) { error = m.error; syncSheet(); return; }
    if (!m.entry) return;
    if (action === 'reveal-password' && editor && editor.id === m.entry.id) {
      // Скрытый пароль запрошен снова: остальные правки в форме остаются.
      editor.password = m.entry.password;
      editor.hidden = false;
      editor.show = true;
    } else {
      editor = { ...m.entry, show: false };
    }
    editor.revealed = true;
    editorVersion++;
    error = '';
    syncSheet();
    if (shown()) {
      armReveal();
      $('#pwEditor', sheet)?.scrollIntoView({ block: 'nearest' });
    } else forgetRevealed();
  }

  function onGenerated(m) {
    if (m.request === quickRequest) {
      forgetQuick();
      if (m.error) { ax.toast(m.error); return; }
      if (!m.password || !shown()) return;
      $('#pwQuick', sheet).value = m.password;
      $('#pwQuickResult', sheet).hidden = false;
      quickTimer = setTimeout(forgetQuick, REVEAL_MS);
      return;
    }
    if (m.request !== awaiting) return;
    awaiting = 0; pendingAction = '';
    if (m.error) { error = m.error; syncSheet(); return; }
    if (!m.password) return;
    if (!editor) newEditor(m.password);
    else {
      editor.password = m.password;
      editor.show = true;
      editor.revealed = false;
      editor.hidden = false;
      editorVersion++;
      syncSheet();
    }
  }

  function updateEditorField(target) {
    if (!editor) return;
    const map = { pwOrigin: 'origin', pwUsername: 'username', pwPassword: 'password', pwNote: 'note', pwGenLength: 'genLength' };
    const key = map[target.id];
    if (key) editor[key] = target.type === 'number' ? +target.value : target.value;
    // Пароль поменяли руками — это уже ввод человека, а не показанный сохранённый.
    if (target.id === 'pwPassword') { editor.revealed = false; editor.hidden = false; }
    if (target.id === 'pwEditContainer') editor.container = target.value;
    if (target.id === 'pwGenUpper') editor.genUpper = target.checked;
    if (target.id === 'pwGenNumbers') editor.genNumbers = target.checked;
    if (target.id === 'pwGenSymbols') editor.genSymbols = target.checked;
  }

  sheet.addEventListener('input', e => {
    if (e.target.id === 'pwSearch') { query = e.target.value; listAll = false; renderList(); }
    updateEditorField(e.target);
  });
  sheet.addEventListener('change', e => {
    if (e.target.id === 'pwEnabled') {
      ax.send({ cmd: 'password_enabled', enabled: e.target.checked });
      return;
    }
    if (e.target.id === 'pwContainer') { selected = e.target.value; confirmAction = ''; syncSheet(); }
    updateEditorField(e.target);
  });
  sheet.addEventListener('click', e => {
    const b = e.target.closest('button');
    if (!b) return;
    if (b.dataset.pwEdit) {
      request('password_reveal', { container: b.dataset.container, id: b.dataset.pwEdit }, 'reveal');
      return;
    }
    if (b.dataset.pwSrc) { importFrom(b.dataset.pwSrc); return; }
    if (b.dataset.pwDelete) {
      if (!confirmTwice(`entry:${b.dataset.pwDelete}`)) return;
      request('password_delete', { container: b.dataset.container, id: b.dataset.pwDelete }, 'delete');
      return;
    }
    switch (b.dataset.pw) {
      case 'quick': {
        const length = $('#pwQuickLength', sheet);
        if (!length.reportValidity()) break;
        forgetQuick();
        quickRequest = serial++;
        ax.send({ cmd: 'password_generate', request: quickRequest, length: +length.value,
          uppercase: $('#pwQuickUpper', sheet).checked, numbers: $('#pwQuickNumbers', sheet).checked,
          symbols: $('#pwQuickSymbols', sheet).checked });
        break;
      }
      case 'quick-show': {
        const input = $('#pwQuick', sheet);
        input.type = input.type === 'text' ? 'password' : 'text';
        break;
      }
      case 'quick-copy': {
        const text = $('#pwQuick', sheet).value;
        if (text) ax.send({ cmd: 'password_copy', text });
        break;
      }
      case 'legacy': {
        const input = $('#pwOld', sheet);
        if (!input.value) { input.focus(); break; }
        if (new TextEncoder().encode(input.value).length > 1024) { ax.toast('Слишком длинный пароль'); break; }
        request('password_legacy', { master: input.value }, 'legacy');
        input.value = '';
        syncSheet();
        break;
      }
      case 'retry': refresh(); break;
      case 'export': {
        if (!confirmTwice('export')) break;
        csvResult = '';
        exported = importedFile = false;
        request('password_export', { container: selected || null, confirmed: true }, 'export');
        syncSheet();
        break;
      }
      case 'export-show': ax.send({ cmd: 'password_export_show' }); break;
      case 'import-delete': importedFile = false; ax.send({ cmd: 'password_import_delete' }); syncSheet(); break;
      case 'list-all': listAll = true; renderList(); break;
      case 'discover': askSources(); renderSources(); break;
      case 'csv-pick': importFile(); break;
      case 'copy-addr': ax.copyText(b.dataset.addr || ''); ax.toast('Адрес скопирован'); break;
      case 'howto-close': howto = ''; renderSources(); break;
      case 'engine-clear':
        ax.send({ cmd: 'password_engine_clear' });
        // Движок стирает не сразу: список источников спросим чуть позже.
        engineKept = true;
        syncSheet();
        setTimeout(() => { engineKept = false; sourcesAsked = false; askSources(); }, 2500);
        break;
      case 'engine-keep': engineKept = true; syncSheet(); break;
      case 'new': newEditor(); break;
      case 'show':
        if (editor?.hidden && editor.id) { request('password_reveal', { container: editor.container, id: editor.id }, 'reveal-password'); break; }
        if (editor) { editor.show = !editor.show; editorVersion++; renderEditor(true); }
        break;
      case 'cancel': editor = null; editorVersion++; clearTimeout(revealTimer); syncSheet(); break;
      case 'copy': if (editor?.password) ax.send({ cmd: 'password_copy', text: editor.password }); break;
      case 'generate': {
        if (!editor || !$('#pwGenLength', sheet)?.reportValidity()) break;
        request('password_generate', { length: editor?.genLength || 20, uppercase: editor?.genUpper !== false, numbers: editor?.genNumbers !== false, symbols: editor?.genSymbols !== false }, 'generate');
        break;
      }
      case 'save': {
        if (!editor) break;
        request('password_save', { draft: { id: editor.id, container: editor.container, origin: editor.origin, username: editor.username, password: editor.password, note: editor.note || '' } }, 'save');
        break;
      }
      case 'container-add': {
        const name = $('#pwContainerName', sheet)?.value || '';
        request('password_container_create', { name }, 'container');
        break;
      }
      case 'container-rename': {
        if (!selected) { error = 'Выберите контейнер'; syncSheet(); break; }
        const name = $('#pwContainerName', sheet)?.value || '';
        request('password_container_rename', { id: selected, name }, 'container');
        break;
      }
      case 'container-delete': {
        if (!selected) break;
        if (!confirmTwice('container')) break;
        request('password_container_delete', { id: selected }, 'container');
        break;
      }
    }
  });

  // ---------- окошко у адресной строки и у поля входа ----------
  // Его может вызвать и сама страница: на Windows «щелчок по полю» и «отправленная
  // форма» приходят из её мира, и сайт способен прислать их без человека — в любую
  // минуту и с любыми координатами. Поэтому кнопки окошка, вызванного страницей,
  // оживают только через ARM_MS после того, как оно стало видно (пока под ним снимается
  // страница, оно ею закрыто), и снова — если оно сдвинулось: щелчок, начатый ради
  // страницы, не попадёт в запись или «Сохранить». Действие со списком требует явного выбора.
  const ARM_MS = 500;
  let armedAt = 0;
  let armTimer = 0;
  // Где окошко сейчас (left,top): сдвинулось — кнопки снова ждут.
  let spot = '';
  const isOpen = () => popup.classList.contains('on');
  const armed = () => performance.now() >= armedAt;
  // Окошко вызвала страница, а не кнопка на панели.
  const fromPage = () => !!offer || !!fill?.anchor;

  function arm() {
    armedAt = Infinity;
    clearTimeout(armTimer);
    popup.classList.add('arm');
    ax.whenVisible(() => {
      armedAt = performance.now() + ARM_MS;
      clearTimeout(armTimer);
      armTimer = setTimeout(() => popup.classList.remove('arm'), ARM_MS);
    });
  }
  function disarm() {
    armedAt = 0;
    clearTimeout(armTimer);
    popup.classList.remove('arm');
  }

  function place() {
    const r = $('#omni').getBoundingClientRect();
    const w = Math.min(390, innerWidth - 16);
    popup.style.width = `${w}px`;
    let left, top;
    if (fill?.anchor) {
      const page = $('#content').getBoundingClientRect();
      left = Math.max(8, Math.min(innerWidth - w - 8, page.left + page.width * fill.anchor.x));
      top = Math.max(8, Math.min(innerHeight - popup.offsetHeight - 8, page.top + page.height * fill.anchor.y + 4));
      popup.classList.remove('up');
    } else {
      const up = r.top > innerHeight / 2;
      popup.classList.toggle('up', up);
      left = Math.max(8, Math.min(Math.max(8, r.right - w), innerWidth - 8 - w));
      top = Math.max(8, up ? r.top - 8 - popup.offsetHeight : r.bottom + 8);
    }
    popup.style.left = `${left}px`;
    popup.style.top = `${top}px`;
    const now = `${Math.round(left)},${Math.round(top)}`;
    if (spot && now !== spot && fromPage()) arm();
    spot = now;
  }
  // `wait` — окошко вызвала страница (или его содержимое сменилось по её сообщению).
  function open(wait) {
    const first = !isOpen();
    if (first) { popup.classList.add('on'); ax.setOverlay('pwp', true); spot = ''; }
    renderPopup();
    place();
    if (wait) arm();
    else if (first) disarm();
  }
  function close() {
    // Предложение закрыли не сохранением — Rust забывает его вместе с паролем формы.
    if (offer) ax.send({ cmd: 'password_offer_dismiss', id: offer.id });
    if (isOpen()) { popup.classList.remove('on'); ax.setOverlay('pwp', false); }
    offer = null;
    fill = null;
    spot = '';
    disarm();
    popup.replaceChildren();
  }
  // Что написано в предложении: меняется — окошко рисуется заново и снова ждёт.
  function offerLook(o) {
    const who = o.username || 'Без логина';
    if (!o.configured) return { title: 'Сохранить пароль?', sub: `${host(o.origin)} · ${who}`, button: 'Сохранить' };
    if (o.update === true) return { title: `Обновить пароль для ${who}?`, sub: host(o.origin), button: 'Обновить' };
    if (o.update === false) return { title: 'Сохранить пароль?', sub: `${host(o.origin)} · ${who}`, button: 'Сохранить' };
    // Хранилище заблокировано: есть ли там этот логин, не знаем.
    return { title: 'Сохранить или обновить пароль?', sub: `${host(o.origin)} · ${who}`, button: 'Сохранить' };
  }
  const offerKey = o => JSON.stringify([offerLook(o), o.unlocked]);
  function renderPopup() {
    if (offer) {
      const look = offerLook(offer);
      // Обновление меняет найденную запись в её контейнере — выбирать нечего.
      const body = !offer.unlocked || offer.update === true ? ''
        : `<label class="pw-field">Контейнер<select id="pwpContainer">${containers.map(c => `<option value="${esc(c.id)}" ${c.id === selected ? 'selected' : ''}>${esc(c.name)}</option>`).join('')}</select></label>`;
      popup.innerHTML = `<div class="trp-head"><span class="trp-ic">${icon('lock')}</span><span class="trp-t"><b>${esc(look.title)}</b><small>${esc(look.sub)}</small></span><button class="ib sm" data-pwp="dismiss" title="Не сейчас">${icon('x')}</button></div>
        <div class="pwp-body">${body}
        ${offer.error ? `<small class="pw-error">${esc(offer.error)}</small>` : ''}
        <div class="pw-actions"><button class="btn ghost" data-pwp="dismiss">Не сейчас</button><button class="btn primary" data-pwp="save">${esc(look.button)}</button></div></div>`;
    } else if (fill) {
      const locked = !fill.status.unlocked;
      popup.innerHTML = `<div class="trp-head"><span class="trp-ic">${icon('lock')}</span><span class="trp-t"><b>Пароли для ${esc(host(fill.origin))}</b><small>Автозаполнение только после выбора записи</small></span><button class="ib sm" data-pwp="close" title="Закрыть">${icon('x')}</button></div>
        <div class="pwp-body">
        ${fill.error ? `<small class="pw-error">${esc(fill.error)}</small>` : ''}
        ${!locked ? (fill.entries.length ? fill.entries.map(e => `<button class="pwp-entry" data-pwp-fill="${esc(e.id)}" data-container="${esc(e.container)}">${icon('key')}<span><b>${esc(e.username || 'Без логина')}</b><small>${esc(containerName(e.container))}</small></span>${icon('fwd')}</button>`).join('') : '<div class="pwp-empty">Для этого сайта записей нет</div>') : ''}
        <div class="pw-actions"><button class="lnk" data-pwp="manage">Управление паролями</button><span class="grow"></span>
          </div></div>`;
    }
    if (isOpen()) place();
  }
  // Убираем устаревшие подсказки при автоблокировке.
  function locked() {
    if ((offer && offer.unlocked) || (fill && fill.status.unlocked)) close();
  }
  popup.addEventListener('submit', e => { e.preventDefault(); });
  popup.addEventListener('click', e => {
    const b = e.target.closest('button');
    // Кнопки окошка, которое вызвала страница, ещё не ожили (см. ARM_MS).
    if (!b || !armed()) return;
    if (b.dataset.pwpFill && fill) {
      ax.send({ cmd: 'password_fill_apply', id: fill.id, container: b.dataset.container, entry: b.dataset.pwpFill });
      close();
      return;
    }
    switch (b.dataset.pwp) {
      case 'close': close(); break;
      case 'dismiss': close(); break;
      case 'save': if (offer) {
        ax.send({ cmd: 'password_offer_save', id: offer.id, container: $('#pwpContainer', popup)?.value || null });
      } break;
      case 'manage': close(); ax.openSettings('passwords'); break;
    }
  });
  document.addEventListener('mousedown', e => {
    if (!isOpen() || e.target.closest('#pwp') || e.target.closest('#pwBtn')) return;
    // Предложение сохранить щелчок мимо закрывает, только когда оно уже ожило: щелчок,
    // начатый ради страницы, не должен его отклонить.
    if (offer && !armed()) return;
    close();
  }, true);
  document.addEventListener('keydown', e => {
    if (e.key !== 'Escape' || !isOpen()) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (!offer || armed()) close();
  }, true);
  button.addEventListener('click', () => {
    if (isOpen()) { close(); return; }
    const t = ax.activeTab();
    if (t) ax.send({ cmd: 'password_fill', id: t.id });
  });
  addEventListener('resize', () => { if (isOpen()) place(); });

  function onOffer(m) {
    if (!enabled) return;
    // Только для открытой вкладки и только одно на экране: новое не заменяет то, что
    // человек уже видит (Rust такого и не шлёт — это на всякий случай).
    if (ax.activeTab()?.id !== m.tab || (offer && offer.id !== m.id)) {
      ax.send({ cmd: 'password_offer_dismiss', id: m.id });
      return;
    }
    const next = { id: m.id, tab: m.tab, origin: String(m.origin || ''), username: String(m.username || ''), configured: !!m.configured, unlocked: !!m.unlocked, update: typeof m.update === 'boolean' ? m.update : null, error: '' };
    if (offer) {
      // Повторный вход с тем же логином: на экране меняется разве что надпись.
      next.error = offer.error;
      const changed = offerKey(next) !== offerKey(offer);
      offer = next;
      if (changed) {
        const kept = $('#pwpContainer', popup)?.value;
        renderPopup();
        if (kept && $('#pwpContainer', popup)) $('#pwpContainer', popup).value = kept;
        arm();
      }
      return;
    }
    offer = next;
    fill = null;
    open(true);
  }
  function onOfferDone(m) {
    if (!offer || offer.id !== m.id) return;
    if (m.error) { offer.error = m.error; renderPopup(); }
    else { offer = null; close(); }
  }
  function onOffersClear(m) {
    if (offer && Array.isArray(m.ids) && m.ids.includes(offer.id)) { offer = null; close(); }
  }
  function onField(m) {
    // Не поверх другого окошка браузера: иначе страница могла бы подменить его своим.
    if (ax.activeTab()?.id !== m.id || isOpen() || ax.overlayOpen()) return;
    if (!enabled || !status.configured || !status.unlocked) return;
    const matches = entries.filter(e => e.origin === m.origin);
    if (!matches.length) return;
    const x = Number(m.x), y = Number(m.y);
    if (!(x >= 0 && x <= 1 && y >= 0 && y <= 1)) return;
    fill = { id: m.id, origin: m.origin, status: { ...status }, entries: matches, error: '', anchor: { x, y } };
    open(true);
  }
  function onFillPanel(m) {
    if (!enabled || offer || ax.activeTab()?.id !== m.id) return;
    fill = { id: m.id, origin: m.origin, status: m.status, entries: Array.isArray(m.entries) ? m.entries : [], error: m.error || '', anchor: null };
    open(false);
  }
  function render(t) {
    button.hidden = !enabled || !ax.isPage(t) || !!t.sleeping;
    if (isOpen() && ((fill && fill.id !== t?.id) || (offer && offer.tab !== t?.id))) close();
  }

  return { sectionHtml, setEnabled, syncSheet, onState, onRecord, onGenerated, onOffer, onOfferDone, onOffersClear, onFillPanel, onField, onSources, render, close, refresh };
}
