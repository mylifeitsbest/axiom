//! Один и тот же значок в окне tao и в настройках (assets/make_icons.py).

use crate::settings::Settings;
use tao::window::{Icon, Window};

const STYLES: [&str; 5] = ["classic", "porcelain", "aurora", "sunset", "polar"];
const SIDE: u32 = 64;
const BYTES: usize = SIDE as usize * SIDE as usize * 4;

pub(super) fn selected(settings: &Settings) -> usize {
    let style = settings
        .appearance
        .get("windowIcon")
        .and_then(|v| v.as_str());
    STYLES
        .iter()
        .position(|&s| Some(s) == style)
        .unwrap_or_default()
}

fn rgba(index: usize) -> Option<Vec<u8>> {
    let pixels = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(
        include_bytes!("../../assets/window-icons.rgba.z"),
        BYTES * STYLES.len(),
    )
    .ok()?;
    pixels.as_chunks::<BYTES>().0.get(index).map(|p| p.to_vec())
}

pub(super) fn load(index: usize) -> Option<Icon> {
    // У стандартного значка в exe есть варианты для разной плотности экрана.
    #[cfg(windows)]
    if index == 0 {
        use tao::platform::windows::IconExtWindows;
        if let Ok(icon) = Icon::from_resource(1, None) {
            return Some(icon);
        }
    }
    Icon::from_rgba(rgba(index)?, SIDE, SIDE).ok()
}

pub(super) fn apply(window: &Window, icon: Option<Icon>) {
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        window.set_taskbar_icon(icon.clone());
    }
    window.set_window_icon(icon);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_window_icons_are_distinct() {
        let mut settings = Settings::default();
        let mut icons = std::collections::HashSet::new();
        for (i, &style) in STYLES.iter().enumerate() {
            settings
                .appearance
                .insert("windowIcon".into(), style.into());
            assert_eq!(selected(&settings), i);
            let pixels = rgba(i).unwrap_or_default();
            assert_eq!(pixels.len(), BYTES);
            assert!(icons.insert(pixels));
        }
        settings
            .appearance
            .insert("windowIcon".into(), "unknown".into());
        assert_eq!(selected(&settings), 0);
    }
}
