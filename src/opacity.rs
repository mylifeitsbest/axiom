pub fn percent(value: Option<f64>) -> u8 {
    value
        .filter(|v| v.is_finite())
        .unwrap_or(100.)
        .round()
        .clamp(45., 100.) as u8
}
#[cfg(windows)]
pub fn apply(hwnd: isize, opacity: u8) -> std::io::Result<()> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn SetWindowLongW(hwnd: isize, index: i32, value: i32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: isize, color: u32, alpha: u8, flags: u32) -> i32;
    }
    const STYLE: i32 = -20;
    const LAYERED: i32 = 0x80000;
    let alpha = ((u32::from(opacity.clamp(45, 100)) * 255 + 50) / 100) as u8;
    // SAFETY: вызов из потока окна, hwnd получен у живого объекта tao.
    unsafe {
        let old = GetWindowLongW(hwnd, STYLE);
        if alpha == 255 {
            if old & LAYERED != 0 {
                SetWindowLongW(hwnd, STYLE, old & !LAYERED);
                if GetWindowLongW(hwnd, STYLE) & LAYERED != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            return Ok(());
        }
        if old & LAYERED == 0 {
            SetWindowLongW(hwnd, STYLE, old | LAYERED);
        }
        if SetLayeredWindowAttributes(hwnd, 0, alpha, 2) == 0 {
            let error = std::io::Error::last_os_error();
            if old & LAYERED == 0 {
                SetWindowLongW(hwnd, STYLE, old);
            }
            return Err(error);
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn limits() {
        for (v, want) in [
            (None, 100),
            (Some(0.), 45),
            (Some(85.1), 85),
            (Some(115.), 100),
            (Some(f64::NAN), 100),
        ] {
            assert_eq!(super::percent(v), want);
        }
    }
}
#[cfg(all(test, windows))]
#[test]
fn native_window_alpha() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateWindowExW(
            ex: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: isize,
            menu: isize,
            instance: isize,
            param: isize,
        ) -> isize;
        fn GetLayeredWindowAttributes(
            hwnd: isize,
            color: *mut u32,
            alpha: *mut u8,
            flags: *mut u32,
        ) -> i32;
        fn DestroyWindow(hwnd: isize) -> i32;
    }
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: скрытое тестовое окно принадлежит текущему потоку.
    unsafe {
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            100,
            100,
            0,
            0,
            0,
            0,
        );
        assert_ne!(h, 0);
        for (v, want) in [(80, 204), (100, 255)] {
            assert!(apply(h, v).is_ok());
            if v == 100 {
                let mut a = 0;
                assert_eq!(
                    GetLayeredWindowAttributes(
                        h,
                        std::ptr::null_mut(),
                        &mut a,
                        std::ptr::null_mut()
                    ),
                    0
                );
                continue;
            }
            let mut a = 0;
            assert_ne!(
                GetLayeredWindowAttributes(h, std::ptr::null_mut(), &mut a, std::ptr::null_mut()),
                0
            );
            assert_eq!(a, want);
        }
        println!("DWM native: {}", backdrop(h, true));
        backdrop(h, false);
        DestroyWindow(h);
    }
}

#[cfg(windows)]
pub fn backdrop(hwnd: isize, enabled: bool) -> bool {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const i32, size: u32) -> i32;
        fn DwmExtendFrameIntoClientArea(hwnd: isize, margins: *const i32) -> i32;
    }
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    let kind = if enabled { 3 } else { 1 }; // DWMSBT_TRANSIENTWINDOW / NONE
    let margins = if enabled { [-1i32; 4] } else { [0i32; 4] };
    // SAFETY: живое окно tao. MARGINS содержит четыре последовательных LONG.
    unsafe {
        if DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &kind, 4) < 0 {
            return false;
        }
        if DwmExtendFrameIntoClientArea(hwnd, margins.as_ptr()) < 0 {
            DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &1, 4);
            return false;
        }
    }
    true
}
