//! Поле ввода Google в панели ИИ.
//!
//! В панели одна строка — своя, под ответом (`ui/helper.js`): просьбы к браузеру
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
//!
//! Панель и страница — одно целое: тот же стиль прячет левую полосу Google
//! (`[data-xid="m3fCN"]`: история, «Новый чат», настройки — у неё свой оттенок,
//! а «Новый разговор» есть в шапке панели) и значок Google над ней, а цвета
//! страницы ([`LOOK`]) панель берёт себе. Колонку под полосу (64 px слева в сетке
//! разговора `[data-xid="Lr04i"]`, когда панель шире ~500 px) сетка получает
//! такую же, как в узкой панели, где полосы нет: ответ начинается вровень со строкой.

/// Скрипт каждой новой страницы панели: стиль, который прячет поле Google, его
/// левую полосу с колонкой под неё и значок. Только в главном фрейме. Документ ещё
/// пуст — стиль встаёт, как только появится корневой элемент.
pub const HIDE: &str = r#"(() => {
  if (window !== window.top) return;
  const put = () => {
    if (document.getElementById('axiom-ai-composer')) return;
    const style = document.createElement('style');
    style.id = 'axiom-ai-composer';
    style.textContent = '[data-xid="aim-mars-input-plate"], [data-xid="m3fCN"], body > header[jsname="kNXmHc"] { display: none !important; }'
      + ' [data-xid="Lr04i"], [data-xid="Lr04i"] > * { grid-template-columns: 4px repeat(12, minmax(0, 1fr)) 4px !important; }';
    (document.head || document.documentElement).appendChild(style);
  };
  if (document.documentElement) put();
  else new MutationObserver((_, seen) => {
    if (document.documentElement) { seen.disconnect(); put(); }
  }).observe(document, { childList: true });
})();"#;

/// Скрипт: цвета страницы — фон, текст и поле ввода Google с рамкой (поле спрятано,
/// но стиль у него считается). Значение разбирает [`look`].
pub const LOOK: &str = r#"(() => {
  if (!document.body) return null;
  const css = (el) => getComputedStyle(el);
  const look = { bg: css(document.body).backgroundColor, text: css(document.body).color };
  const plate = document.querySelector('[data-xid="aim-mars-input-plate"]');
  const field = plate && [...plate.querySelectorAll('*')].find((el) => {
    const s = css(el);
    const r = parseFloat(s.borderTopLeftRadius);
    return s.backgroundColor.startsWith('rgb(') && r >= 12 && r <= 40;
  });
  if (field) { look.field = css(field).backgroundColor; look.edge = css(field).borderTopColor; }
  return look;
})()"#;

/// Цвета страницы Google, которые панель берёт себе.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Look {
    /// Фон страницы.
    pub bg: String,
    /// Текст: панель в цветах страницы пишет её цветом, а не цветом своей темы —
    /// Google меняет тему только с новой страницей, и тёмный текст светлой темы
    /// на его тёмном фоне не прочесть.
    pub text: String,
    /// Поле ввода; `None` — поля на странице нет.
    pub field: Option<String>,
    /// Рамка поля.
    pub edge: Option<String>,
}

/// Разбирает ответ [`LOOK`]. Цвета уходят в стиль интерфейса, поэтому берутся
/// только непрозрачные `rgb(…)` из `getComputedStyle`; без фона или текста — ничего.
pub fn look(raw: &str) -> Option<Look> {
    #[derive(serde::Deserialize)]
    struct Raw {
        bg: Option<String>,
        text: Option<String>,
        field: Option<String>,
        edge: Option<String>,
    }
    let raw: Raw = serde_json::from_str(raw).ok()?;
    let color = |c: Option<String>| c.filter(|c| opaque(c));
    let bg = color(raw.bg)?;
    let text = color(raw.text)?;
    let field = color(raw.field);
    let edge = color(raw.edge).filter(|_| field.is_some());
    Some(Look {
        bg,
        text,
        field,
        edge,
    })
}

/// `rgb(34, 36, 42)`: три числа 0–255, и больше ничего.
fn opaque(color: &str) -> bool {
    color
        .strip_prefix("rgb(")
        .and_then(|c| c.strip_suffix(')'))
        .is_some_and(|inner| {
            let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
            parts.len() == 3 && parts.iter().all(|p| p.parse::<u8>().is_ok())
        })
}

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
  // После отменённой загрузки не прикладываем забытое фото к текстовому вопросу.
  if (!field || plate.querySelector('[data-s2a-modality="image"]')) return 'none';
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

/// Вход в аккаунт, проверка Google, страницы ошибок и другие документы
/// в этой же панели не должны получить ни картинку, ни текст.
pub fn image_page(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.origin().ascii_serialization() == "https://www.google.com"
            && u.path() == "/search"
            && u.query_pairs()
                .find(|(k, _)| k == "udm")
                .is_some_and(|(_, v)| v == "50")
    })
}

pub fn image_js(
    request: u64,
    action: crate::ipc::ImageAction,
    query: &str,
    jpeg: Option<&str>,
) -> serde_json::Result<String> {
    let args = serde_json::to_string(&(request.to_string(), action, query, jpeg))?;
    Ok(format!("({})({args})", include_str!("image.js")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_only_goes_to_the_ai_document() -> serde_json::Result<()> {
        assert!(image_page("https://www.google.com/search?q=cat&udm=50"));
        for url in [
            "https://accounts.google.com/search?udm=50",
            "https://www.google.com/sorry/index",
            "https://www.google.com/search?udm=2&udm=50",
            "https://www.google.com:8080/search?udm=50",
            "http://www.google.com/search?udm=50",
        ] {
            assert!(!image_page(url));
        }
        let js = image_js(3, crate::ipc::ImageAction::Paste, "a\"\nb", Some("/9j/"))?;
        assert!(js.ends_with(r#"(["3","paste","a\"\nb","/9j/"])"#));
        Ok(())
    }

    #[test]
    fn question_is_a_js_string() {
        let js = ask_js("а \"кавычки\"\n</script>");
        assert!(js.ends_with(r#"})("а \"кавычки\"\n</script>")"#), "{js}");
        assert!(js.contains("input-plate-send-button"));
        assert!(!js.contains("input-plate-voice-send-button"));
    }

    #[test]
    fn hides_the_composer_and_the_rail() {
        assert!(HIDE.contains(r#"[data-xid="aim-mars-input-plate"]"#));
        assert!(HIDE.contains(r#"[data-xid="m3fCN"]"#));
        assert!(HIDE.contains("window !== window.top"));
    }

    #[test]
    fn takes_only_plain_colors() {
        let page = r#"{"bg":"rgb(34, 36, 42)","text":"rgb(232, 234, 242)","field":"rgb(54, 56, 64)","edge":"rgb(78, 80, 89)"}"#;
        assert_eq!(
            look(page),
            Some(Look {
                bg: "rgb(34, 36, 42)".into(),
                text: "rgb(232, 234, 242)".into(),
                field: Some("rgb(54, 56, 64)".into()),
                edge: Some("rgb(78, 80, 89)".into()),
            })
        );
        // Без поля — без рамки; прозрачное и чужое в стиль не попадает.
        let odd = r#"{"bg":"rgb(255, 255, 255)","text":"rgb(31, 31, 31)","field":"rgba(0, 0, 0, 0)","edge":"rgb(1, 2, 3)"}"#;
        assert_eq!(
            look(odd),
            Some(Look {
                bg: "rgb(255, 255, 255)".into(),
                text: "rgb(31, 31, 31)".into(),
                field: None,
                edge: None,
            })
        );
        for bad in [
            r#"{"bg":"rgb(1, 2, 3); color: red","text":"rgb(1, 2, 3)"}"#,
            r#"{"bg":"rgb(1, 2, 300)","text":"rgb(1, 2, 3)"}"#,
            r#"{"bg":"red","text":"rgb(1, 2, 3)"}"#,
            r#"{"bg":"rgb(1, 2, 3)"}"#,
            r#"{"text":"rgb(1, 2, 3)","field":"rgb(1, 2, 3)"}"#,
            "null",
        ] {
            assert_eq!(look(bad), None, "{bad}");
        }
    }
}
