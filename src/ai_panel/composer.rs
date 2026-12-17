//! Поле ввода Google в панели ИИ.
//!
//! В панели одна строка — своя, над ответом (`ui/helper.js`): просьбы к браузеру
//! выполняет помощник, вопросы уходят в AI Mode. Поэтому поле AI Mode внизу
//! страницы спрятано, а вопрос, пока в панели идёт разговор, вписывается в это
//! поле и отправляется кнопкой Google: разговор продолжается с тем же контекстом
//! («а чем он лучше C++?» после «что такое Rust»).
//!
//! Поле — блок `[data-xid="aim-mars-input-plate"]`, кнопка — `input-plate-send-button`
//! (у голосовой — `input-plate-voice-send-button`). Google сменит разметку — поле
//! снова станет видно, а вопрос из строки откроет новый разговор: скрипт ответит,
//! что поля нет (`App::ai_ask`).
//!
//! Сеть тут ни при чём: вопрос уходит в Google так же, как если бы его набрали
//! в поле Google.

/// Скрипт каждой новой страницы панели: стиль, который прячет поле Google.
/// Только в главном фрейме. Документ ещё пуст — стиль встаёт, как только появится
/// корневой элемент.
pub const HIDE: &str = r#"(() => {
  if (window !== window.top) return;
  const put = () => {
    if (document.getElementById('axiom-ai-composer')) return;
    const style = document.createElement('style');
    style.id = 'axiom-ai-composer';
    style.textContent = '[data-xid="aim-mars-input-plate"] { display: none !important; }';
    (document.head || document.documentElement).appendChild(style);
  };
  if (document.documentElement) put();
  else new MutationObserver((_, seen) => {
    if (document.documentElement) { seen.disconnect(); put(); }
  }).observe(document, { childList: true });
})();"#;

/// Ответ [`ask_js`], когда вопрос вписан в поле.
pub const SENT: &str = "\"ok\"";

/// Скрипт: вписать `text` в поле разговора и нажать «Отправить». Значение —
/// `"ok"`, если поле есть (кнопка нажмётся, как только Google закончит прошлый
/// ответ: пока он пишет, вместо неё «Остановить»), иначе `"none"`.
pub fn ask_js(text: &str) -> String {
    // Строка JSON — готовая строка JS: кавычки, переводы строк и `</script>` в ней безопасны.
    let text = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"((text) => {{
  const plate = document.querySelector('[data-xid="aim-mars-input-plate"]');
  const field = plate && plate.querySelector('textarea');
  if (!field) return 'none';
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(field, text);
  field.dispatchEvent(new InputEvent('input', {{ bubbles: true, inputType: 'insertText', data: text }}));
  let tries = 0;
  const go = () => {{
    if (field.value !== text) return;
    const send = plate.querySelector('[data-xid="input-plate-send-button"]');
    if (send && !send.disabled && send.getAttribute('aria-disabled') !== 'true') {{ send.click(); return; }}
    if (++tries < 120) setTimeout(go, 250);
  }};
  go();
  return 'ok';
}})({text})"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_is_a_js_string() {
        let js = ask_js("а \"кавычки\"\n</script>");
        assert!(js.ends_with(r#"})("а \"кавычки\"\n</script>")"#), "{js}");
        assert!(js.contains("input-plate-send-button"));
        assert!(!js.contains("input-plate-voice-send-button"));
    }

    #[test]
    fn hides_only_the_composer() {
        assert!(HIDE.contains(r#"[data-xid="aim-mars-input-plate"]"#));
        assert!(HIDE.contains("window !== window.top"));
    }
}
