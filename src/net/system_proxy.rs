//! Windows. Когда VPN выставил системный прокси или адрес PAC, оставляем
//! выбор сервера, исключения и авторизацию самому WebView2. Адреса не читаем
//! в строки, не сохраняем и не записываем в журнал.

/// Сам по себе флаг автоматического обнаружения (WPAD) часто включён
/// и на машинах без прокси. Здесь не запускаем поиск в сети.
#[cfg(windows)]
pub(super) fn configured() -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HGLOBAL},
        Networking::WinHttp::{
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WinHttpGetIEProxyConfigForCurrentUser,
        },
    };

    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: WinHTTP инициализирует структуру и возвращает строки, выделенные
    // через GlobalAlloc. Смотрим только первый символ и освобождаем все три.
    unsafe {
        if WinHttpGetIEProxyConfigForCurrentUser(&mut config).is_err() {
            return false;
        }
        let configured = [config.lpszProxy, config.lpszAutoConfigUrl]
            .iter()
            .any(|s| !s.is_null() && *s.0 != 0);
        for s in [
            config.lpszProxy,
            config.lpszAutoConfigUrl,
            config.lpszProxyBypass,
        ] {
            if !s.is_null() {
                let _ = GlobalFree(Some(HGLOBAL(s.0.cast())));
            }
        }
        configured
    }
}

#[cfg(not(windows))]
pub(super) fn configured() -> bool {
    false
}

/// Включённый собственный прокси всегда имеет приоритет. Если системного
/// прокси нет, оставляем прежнее мгновенное переключение щитом.
pub(super) fn use_relay(available: bool, on: bool, system: bool) -> bool {
    available && (on || !system)
}

/// Уже работающий WebView2 не меняет --proxy-server на ходу. При выключении
/// прокси Axiom не разрываем маршрут до согласия на переход к системному.
pub(super) fn restart(relay: bool, active: bool, requested: bool, system: bool) -> bool {
    if requested {
        !relay
    } else {
        relay && active && system
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_shield_leaves_windows_proxy_to_engine() {
        assert!(!use_relay(true, false, true));
        assert!(use_relay(true, false, false));
        for system in [false, true] {
            assert!(use_relay(true, true, system));
            assert!(!use_relay(false, false, system));
            assert!(!use_relay(false, true, system));
        }
    }

    #[test]
    fn restart_only_for_switching_between_system_and_relay() {
        assert!(restart(false, false, true, true));
        assert!(restart(true, true, false, true));
        assert!(!restart(true, true, true, true));
        assert!(!restart(false, false, false, true));
        assert!(!restart(true, false, false, true));
        assert!(!restart(true, false, true, false));
        assert!(!restart(true, true, false, false));
    }
}
