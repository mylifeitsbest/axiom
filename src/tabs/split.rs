//! Разделённый вид: две вкладки окна рядом, как в Chrome, Edge и Opera.
//!
//! Пара вкладок стоит в полосе рядом (левая — первой) и живёт, пока её не разъединят:
//! открыта одна из них — на экране обе, каждая в своей половине области страницы,
//! между ними — разделитель интерфейса, которым меняют ширину половин. Открыли
//! вкладку вне пары — она на всю область, а пара ждёт в полосе. Активна та половина,
//! по которой щёлкнули последней (её адрес в адресной строке, вокруг неё рамка акцента).
//!
//! Места половин считает Rust ([`panes`]), а интерфейс (`ui/app.js`, `splitPanes`)
//! рисует рамки и разделитель по той же формуле: обе стороны знают только область
//! страницы и долю левой половины.

use tao::event_loop::EventLoopProxy;
use wry::WebView;

use super::{TabId, zoom::Area};
use crate::events::UserEvent;

/// Промежуток между половинами (логические px): в нём разделитель.
pub const GAP: f64 = 8.0;
/// Рамка вокруг каждой половины: у активной — цвета акцента.
pub const FRAME: f64 = 2.0;
/// Уже половина не бывает, пока область страницы позволяет.
pub const MIN_WIDTH: f64 = 220.0;
/// Доля левой половины у новой пары.
pub const DEFAULT_RATIO: f64 = 0.5;
/// Крайние доли, которые запоминаются (дальше всё равно упрётся в [`MIN_WIDTH`]).
const MIN_RATIO: f64 = 0.1;
const MAX_RATIO: f64 = 0.9;

/// Пара вкладок одного окна.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Split {
    pub left: TabId,
    pub right: TabId,
    /// Доля левой половины в области страницы (без промежутка).
    pub ratio: f64,
}

impl Split {
    pub fn has(&self, id: TabId) -> bool {
        self.left == id || self.right == id
    }

    /// Вторая вкладка пары.
    pub fn other(&self, id: TabId) -> Option<TabId> {
        if self.left == id {
            Some(self.right)
        } else if self.right == id {
            Some(self.left)
        } else {
            None
        }
    }
}

/// Доля, которую можно запомнить: конечная и не у самого края.
pub fn clamp_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(MIN_RATIO, MAX_RATIO)
    } else {
        DEFAULT_RATIO
    }
}

/// Ширина левой половины (с рамкой) в области `width`, где между половинами `gap`.
/// Каждой половине — не меньше [`MIN_WIDTH`]; узкая область — пополам.
fn left_width(width: f64, gap: f64, ratio: f64) -> f64 {
    let room = (width - gap).max(0.0);
    if room < 2.0 * MIN_WIDTH {
        return (room / 2.0).round();
    }
    (room * clamp_ratio(ratio))
        .round()
        .clamp(MIN_WIDTH, room - MIN_WIDTH)
}

/// Места страниц левой и правой половины в области `area` (логические px).
/// `framed` — обычный вид: промежуток с разделителем и рамки; без них — во весь
/// экран (F11), страницы встык.
pub fn panes(area: Area, ratio: f64, framed: bool) -> [Area; 2] {
    let (gap, frame) = if framed { (GAP, FRAME) } else { (0.0, 0.0) };
    let left = left_width(area.w, gap, ratio);
    let right = (area.w - gap - left).max(0.0);
    let inset = |x: f64, w: f64| Area {
        x: x + frame,
        y: area.y + frame,
        w: (w - 2.0 * frame).max(1.0),
        h: (area.h - 2.0 * frame).max(1.0),
    };
    [inset(area.x, left), inset(area.x + left + gap, right)]
}

/// Щелчок (или клавиатура) в странице: она получила фокус. Если это вторая половина
/// разделённого вида, она становится активной вкладкой (`App::on_page_focused`).
#[cfg(windows)]
pub fn watch(webview: &WebView, id: TabId, events: EventLoopProxy<UserEvent>) {
    use webview2_com::FocusChangedEventHandler;
    use wry::WebViewExtWindows;

    let handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
        let _ = events.send_event(UserEvent::PageFocused(id));
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: контроллер принадлежит webview и живёт столько же, сколько он.
    let result = unsafe { webview.controller().add_GotFocus(&handler, &mut token) };
    if let Err(err) = result {
        eprintln!("фокус страницы не отслеживается: {err}");
    }
}

/// WebKitGTK: фокус самого виджета страницы.
#[cfg(target_os = "linux")]
pub fn watch(webview: &WebView, id: TabId, events: EventLoopProxy<UserEvent>) {
    use gtk::{glib, prelude::*};
    use wry::WebViewExtUnix;

    let widget = webview.webview().upcast::<gtk::Widget>();
    widget.connect_focus_in_event(move |_, _| {
        let _ = events.send_event(UserEvent::PageFocused(id));
        glib::Propagation::Proceed
    });
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn watch(_webview: &WebView, _id: TabId, _events: EventLoopProxy<UserEvent>) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: f64, y: f64, w: f64, h: f64) -> Area {
        Area { x, y, w, h }
    }

    #[test]
    fn halves_share_the_page_area() {
        let [l, r] = panes(area(10.0, 80.0, 1008.0, 600.0), 0.5, true);
        // (1008 − 8) / 2 = 500 на каждую половину, внутри — рамка 2 px.
        assert_eq!(l, area(12.0, 82.0, 496.0, 596.0));
        assert_eq!(r, area(520.0, 82.0, 496.0, 596.0));
        // Правый край правой половины — край области.
        assert_eq!(r.x + r.w + FRAME, 10.0 + 1008.0);
    }

    #[test]
    fn ratio_moves_the_divider_but_keeps_minimum() {
        let [l, r] = panes(area(0.0, 0.0, 1008.0, 600.0), 0.3, true);
        assert_eq!(l.w + 2.0 * FRAME, 300.0);
        assert_eq!(r.w + 2.0 * FRAME, 700.0);
        // Почти до края — упирается в наименьшую ширину.
        let [l, r] = panes(area(0.0, 0.0, 1008.0, 600.0), 0.02, true);
        assert_eq!(l.w + 2.0 * FRAME, MIN_WIDTH);
        assert_eq!(r.w + 2.0 * FRAME, 1000.0 - MIN_WIDTH);
        let [_, r] = panes(area(0.0, 0.0, 1008.0, 600.0), 0.99, true);
        assert_eq!(r.w + 2.0 * FRAME, MIN_WIDTH);
        // Узкая область — пополам, что бы ни было в доле.
        let [l, r] = panes(area(0.0, 0.0, 400.0, 300.0), 0.8, true);
        assert_eq!(l.w, r.w);
    }

    #[test]
    fn fullscreen_halves_have_no_gap() {
        let [l, r] = panes(area(0.0, 0.0, 1920.0, 1080.0), 0.5, false);
        assert_eq!(l, area(0.0, 0.0, 960.0, 1080.0));
        assert_eq!(r, area(960.0, 0.0, 960.0, 1080.0));
    }

    #[test]
    fn odd_ratios_are_tamed() {
        assert_eq!(clamp_ratio(f64::NAN), DEFAULT_RATIO);
        assert_eq!(clamp_ratio(f64::INFINITY), DEFAULT_RATIO);
        assert_eq!(clamp_ratio(-3.0), MIN_RATIO);
        assert_eq!(clamp_ratio(0.42), 0.42);
        // Пустая область — без паники и отрицательных размеров.
        let [l, r] = panes(area(0.0, 0.0, 0.0, 0.0), 0.5, true);
        assert!(l.w >= 1.0 && r.w >= 1.0 && l.h >= 1.0);
    }

    #[test]
    fn pair_knows_its_halves() {
        let s = Split {
            left: 3,
            right: 7,
            ratio: 0.5,
        };
        assert!(s.has(3) && s.has(7) && !s.has(5));
        assert_eq!(s.other(3), Some(7));
        assert_eq!(s.other(7), Some(3));
        assert_eq!(s.other(5), None);
    }
}
