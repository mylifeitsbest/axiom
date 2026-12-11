//! Значок звука на вкладке: горит, пока страница звучит, и не мигает в паузах.
//!
//! WebView2 сообщает, что страница перестала играть (`IsDocumentPlayingAudioChanged`),
//! уже через ~0,2 с тишины. В видео и стриме тишина бывает постоянно: паузы между
//! фразами, тихие сцены, догрузка, — и значок то появлялся, то пропадал. Поэтому
//! «звук кончился» принимаем, только когда тишина продлилась [`HOLD`] (Chrome так же
//! держит значок пару секунд после последнего звука). Заиграло раньше — значок
//! и не гас. Кончился звук по-настоящему — гаснет через [`HOLD`].

use std::time::{Duration, Instant};

/// Сколько тишины ждать, прежде чем погасить значок звука.
pub const HOLD: Duration = Duration::from_secs(3);

/// Звук вкладки по событиям движка, с выдержкой на паузы.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Sound {
    /// Значок горит.
    on: bool,
    /// С какого момента страница молчит, пока значок ещё горит.
    quiet: Option<Instant>,
}

/// Что делать после события движка.
#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    /// Значок как был.
    Same,
    /// Значок зажёгся: показать.
    Lit,
    /// Страница замолчала: значок пока горит, через [`HOLD`] вызвать [`Sound::settle`].
    Quiet,
}

impl Sound {
    /// Значок звука горит.
    pub fn on(&self) -> bool {
        self.on
    }

    /// Движок сообщил, играет ли страница звук.
    pub fn heard(&mut self, playing: bool, now: Instant) -> Heard {
        if playing {
            self.quiet = None;
            if self.on {
                return Heard::Same;
            }
            self.on = true;
            return Heard::Lit;
        }
        if !self.on || self.quiet.is_some() {
            return Heard::Same;
        }
        self.quiet = Some(now);
        Heard::Quiet
    }

    /// Выдержка прошла: гасит значок, если страница так и молчит [`HOLD`].
    /// `true` — значок погас.
    pub fn settle(&mut self, now: Instant) -> bool {
        match self.quiet {
            Some(since) if now.saturating_duration_since(since) >= HOLD => {
                *self = Self::default();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn lights_at_once_and_goes_out_after_the_hold() {
        let t = Instant::now();
        let mut s = Sound::default();
        assert!(!s.on());
        assert_eq!(s.heard(true, t), Heard::Lit);
        assert!(s.on());
        assert_eq!(s.heard(false, at(t, 1_500)), Heard::Quiet);
        // Значок горит всю выдержку.
        assert!(s.on());
        assert!(!s.settle(at(t, 1_500 + 2_999)));
        assert!(s.on());
        assert!(s.settle(at(t, 1_500 + 3_000)));
        assert!(!s.on());
        // Повторная проверка ничего не меняет.
        assert!(!s.settle(at(t, 10_000)));
    }

    #[test]
    fn a_pause_shorter_than_the_hold_does_not_blink() {
        let t = Instant::now();
        let mut s = Sound::default();
        s.heard(true, t);
        // Пауза между фразами: замолчала и через секунду заиграла снова.
        assert_eq!(s.heard(false, at(t, 5_000)), Heard::Quiet);
        assert_eq!(s.heard(true, at(t, 6_000)), Heard::Same);
        // Проверка от той паузы приходит, когда звук уже идёт: значок горит.
        assert!(!s.settle(at(t, 8_000)));
        assert!(s.on());
    }

    #[test]
    fn only_the_last_pause_counts() {
        let t = Instant::now();
        let mut s = Sound::default();
        s.heard(true, t);
        assert_eq!(s.heard(false, at(t, 1_000)), Heard::Quiet);
        s.heard(true, at(t, 2_000));
        assert_eq!(s.heard(false, at(t, 3_000)), Heard::Quiet);
        // Проверка от первой паузы: от второй прошло меньше выдержки.
        assert!(!s.settle(at(t, 4_000)));
        assert!(s.on());
        assert!(s.settle(at(t, 6_000)));
        assert!(!s.on());
    }

    #[test]
    fn repeated_silence_does_not_restart_the_hold() {
        let t = Instant::now();
        let mut s = Sound::default();
        s.heard(true, t);
        assert_eq!(s.heard(false, at(t, 1_000)), Heard::Quiet);
        assert_eq!(s.heard(false, at(t, 2_500)), Heard::Same);
        assert!(s.settle(at(t, 4_000)));
    }

    #[test]
    fn silence_without_sound_changes_nothing() {
        let t = Instant::now();
        let mut s = Sound::default();
        assert_eq!(s.heard(false, t), Heard::Same);
        assert!(!s.on());
        assert!(!s.settle(at(t, 5_000)));
    }
}
