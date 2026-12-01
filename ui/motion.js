'use strict';
// Кнопки, которые появляются с «прыжком» (.in, @keyframes pop), исчезают так же
// плавно: класс .out проигрывает появление в обратную сторону, и только потом
// кнопка получает hidden. Без анимаций (скорость 0, «Уменьшить движение»)
// и у невидимой кнопки — сразу.

const outs = new WeakMap(); // кнопка → отменить её уход

function setShown(el, show) {
  const cancel = outs.get(el);
  if (show) {
    // Снова нужна, пока уходила: остаётся на месте без повторного «прыжка».
    if (cancel) cancel();
    el.hidden = false;
    return;
  }
  if (el.hidden || cancel) return;
  const k = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--k')) || 0;
  if (!k || !el.offsetParent || matchMedia('(prefers-reduced-motion: reduce)').matches) {
    el.hidden = true;
    return;
  }
  const stop = () => {
    clearTimeout(timer);
    el.removeEventListener('animationend', onEnd);
    el.classList.remove('out');
    outs.delete(el);
  };
  const done = () => { stop(); el.hidden = true; };
  // Свои анимации у значка и у ::before/::after (кольцо загрузок) — не конец ухода.
  const onEnd = (e) => { if (e.target === el && !e.pseudoElement && e.animationName === 'popOut') done(); };
  // Страховка: animationend может не прийти (окно свернули, стиль сменили).
  const timer = setTimeout(done, 300 * k + 150);
  el.classList.remove('in');
  el.classList.add('out');
  el.addEventListener('animationend', onEnd);
  outs.set(el, stop);
}
