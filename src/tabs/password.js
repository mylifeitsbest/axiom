/* Только захват отправленной формы и щелчка по полю входа. Канал односторонний:
   ответов и записей менеджера страница через него не получает.

   Windows: WebView2 ставит скрипт во все фреймы и в мир самой страницы — во фреймах
   скрипт сразу выходит, а всё, что он шлёт, Rust всё равно проверяет. Linux: скрипт
   живёт в изолированном мире главного фрейма, сайт его канала не видит. */
(() => {
  'use strict';
  // До любых обработчиков: во фреймах (реклама, чужие виджеты) менеджер молчит.
  if (window !== window.top) return;
  if (window.__axiomPasswordCapture) return;
  Object.defineProperty(window, '__axiomPasswordCapture', { value: true });

  // Транспорт берём сразу, пока скрипты сайта ещё не начали работать.
  const webkit = window.webkit?.messageHandlers?.axiomPassword;
  const webview = window.chrome?.webview;
  const post = webkit ? body => webkit.postMessage(body)
    : webview?.postMessage ? webview.postMessage.bind(webview) : null;
  if (!post) return;
  // Пока браузер не подтвердил включение, даже не читаем содержимое форм.
  // При смене настройки тот же канал отключает уже загруженные страницы.
  let enabled = false;
  if (webkit) {
    window.__axiomPasswordSet = on => { enabled = on === true; };
  } else {
    webview.addEventListener('message', e => {
      if (typeof e.data?.axiomCapture === 'boolean') enabled = e.data.axiomCapture;
    });
  }
  post('axiomCaptureReady');
  const stringify = JSON.stringify;
  // Сайт документа, прочитанный здесь: Rust сверяет его со своим адресом вкладки.
  const send = message => post(stringify({ ...message, origin: location.origin }));

  document.addEventListener('click', event => {
    if (!enabled) return;
    const input = event.target;
    if (!event.isTrusted || !(input instanceof HTMLInputElement) ||
        input.disabled || input.readOnly || /(?:new-password|one-time-code)/.test(input.autocomplete)) return;
    const login = ['text', 'email', 'tel'].includes(input.type) &&
      (/\busername\b/.test(input.autocomplete) || !!input.form?.querySelector('input[type="password"]:not([autocomplete~="new-password"])'));
    if (!login && input.type !== 'password') return;
    const rect = input.getBoundingClientRect();
    send({ axiomPasswordField: true, x: Math.max(0, Math.min(1, rect.left / innerWidth)),
      y: Math.max(0, Math.min(1, rect.bottom / innerHeight)) });
  }, true);

  document.addEventListener('submit', event => {
    if (!enabled) return;
    try {
      const form = event.target;
      if (!(form instanceof HTMLFormElement)) return;
      const fields = [...form.querySelectorAll('input[type="password"]')]
        .filter(input => !input.disabled && input.value);
      if (!fields.length) return;
      const passwords = [...new Set(fields.map(input => input.value))];
      // Смена пароля и нестандартные формы с несколькими разными секретами:
      // не угадываем, какое из полей нужно сохранить.
      if (passwords.length !== 1) return;

      const candidates = [...form.querySelectorAll('input')]
        .filter(input => !input.disabled && input.value)
        .filter(input => ['text', 'email', 'tel'].includes(input.type));
      const named = candidates.find(input =>
        /(^|\s)username(\s|$)/i.test(input.autocomplete || ''));
      const user = named || candidates[0];
      const username = user ? user.value : '';
      const password = fields[0].value;
      if (!password || password.length > 4096 || username.length > 1024) return;
      send({ axiomPassword: 1, username, password });
    } catch {
      // Страница может заменить DOM-API; менеджер при этом просто молчит.
    }
  }, true);
})();
