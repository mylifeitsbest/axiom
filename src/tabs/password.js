/* Только захват отправленной формы. Канал односторонний: ответов и записей
   менеджера страница через него не получает. */
(() => {
  'use strict';
  if (window.__axiomPasswordCapture) return;
  Object.defineProperty(window, '__axiomPasswordCapture', { value: true });

  const send = body => {
    // WebKitGTK и WebView2 имеют разные нативные транспорты, но оба принимают
    // только строку и не предоставляют странице ответного API менеджера.
    if (window.webkit?.messageHandlers?.axiomPassword) {
      window.webkit.messageHandlers.axiomPassword.postMessage(body);
    } else if (window.chrome?.webview?.postMessage) {
      window.chrome.webview.postMessage(body);
    }
  };

  document.addEventListener('click', event => {
    const input = event.target;
    if (!event.isTrusted || window !== window.top || !(input instanceof HTMLInputElement) ||
        input.disabled || input.readOnly || /(?:new-password|one-time-code)/.test(input.autocomplete)) return;
    const login = ['text', 'email', 'tel'].includes(input.type) &&
      (/\busername\b/.test(input.autocomplete) || !!input.form?.querySelector('input[type="password"]:not([autocomplete~="new-password"])'));
    if (!login && input.type !== 'password') return;
    const rect = input.getBoundingClientRect();
    send(JSON.stringify({ axiomPasswordField: true, x: Math.max(0, Math.min(1, rect.left / innerWidth)),
      y: Math.max(0, Math.min(1, rect.bottom / innerHeight)) }));
  }, true);

  document.addEventListener('submit', event => {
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
      send(JSON.stringify({ axiomPassword: 1, username, password }));
    } catch {
      // Страница может заменить DOM-API; менеджер при этом просто молчит.
    }
  }, true);
})();
