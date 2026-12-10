data => {
  'use strict';
  if (location.origin !== data.origin || window !== window.top) return false;
  const visible = input => !input.disabled && !input.readOnly &&
    input.getClientRects().length > 0;
  const active = document.activeElement;
  const field = active instanceof HTMLInputElement && visible(active) ? active : null;
  const passwords = [...document.querySelectorAll('input[type="password"]')]
    .filter(input => visible(input) && (!field?.form || input.form === field.form));
  const password = (field?.type === 'password' && field) || passwords.find(input =>
    /(^|\s)current-password(\s|$)/i.test(input.autocomplete || '')) || passwords[0];
  const form = password?.form || field?.form;
  const candidates = form ? [...form.querySelectorAll('input')]
    .filter(visible)
    .filter(input => ['text', 'email', 'tel'].includes(input.type)) : [];
  const named = candidates.find(input =>
    /(^|\s)username(\s|$)/i.test(input.autocomplete || ''));
  const username = (field && ['text', 'email', 'tel'].includes(field.type) &&
    (password || /\busername\b/.test(field.autocomplete)) && field) || named || candidates[0];
  if (!password && !(username && data.username && /\busername\b/.test(username.autocomplete))) return false;

  const set = (input, value) => {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    if (descriptor?.set) descriptor.set.call(input, value);
    else input.value = value;
    input.dispatchEvent(new Event('input', { bubbles: true }));
    input.dispatchEvent(new Event('change', { bubbles: true }));
  };
  if (username && data.username) set(username, data.username);
  if (password) set(password, data.password);
  (password || username).focus({ preventScroll: true });
  return true;
}
