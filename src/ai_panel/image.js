([id, action, text, jpeg]) => {
  // Повторная проверка в самом документе на случай навигации между вызовами.
  if (self !== top || location.origin !== 'https://www.google.com' || location.pathname !== '/search'
      || new URLSearchParams(location.search).get('udm') !== '50') return 'error';
  const zero = document.querySelector('[data-xid="aim-zero-state-input-plate"]');
  const plate = zero?.getClientRects().length ? zero : document.querySelector('[data-xid="aim-mars-input-plate"]');
  const field = plate?.querySelector('textarea');
  if (!field || !plate.isConnected || field.disabled || document.readyState === 'loading') return 'wait';
  const chip = plate.querySelector('[data-s2a-modality="image"]');
  const change = value => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(field, value);
    field.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: value }));
  };
  if (action === 'prepare' || action === 'check') return 'ready';
  if (action === 'paste') {
    if (chip || field.value.trim()) return 'error';
    const bytes = Uint8Array.from(atob(jpeg), c => c.charCodeAt(0));
    const data = new DataTransfer();
    data.items.add(new File([bytes], 'image.jpg', { type: 'image/jpeg' }));
    plate.dataset.axiomImage = id;
    field.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: data }));
    return 'pasted';
  }
  if (plate.dataset.axiomImage !== id) return 'error';
  if (action === 'cancel') {
    // Google добавляет миниатюру асинхронно. Отмена может прийти раньше неё.
    let tries = 0;
    const discard = () => {
      if (plate.dataset.axiomImage !== id || !plate.isConnected) return;
      const button = plate.querySelector('[data-s2a-modality="image"] :is([role="button"],button)');
      if (!button && ++tries < 40) { setTimeout(discard, 250); return; }
      delete plate.dataset.axiomImage;
      button?.click();
    };
    discard();
    if (text && field.value === text) change('');
    return 'ok';
  }
  if (!chip || !chip.querySelector('img')) return 'wait';
  if (text && !field.value) { change(text); return 'wait'; }
  if (field.value !== text) return 'error';
  const send = plate.querySelector('[data-xid="input-plate-send-button"]');
  if (!send || send.disabled || send.getAttribute('aria-disabled') === 'true') return 'wait';
  delete plate.dataset.axiomImage;
  send.click();
  return 'ok';
}
