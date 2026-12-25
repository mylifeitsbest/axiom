//! Короткая история переключений. Только числа, без адресов и записи на диск.

use super::{Duration, Instant, TabId};
use crate::taskman::TabUse;

const RECENT: Duration = Duration::from_secs(90);
const GRACE: Duration = Duration::from_secs(15);
const MAX_RECENT: usize = 31;

#[derive(Default)]
pub struct Policy {
    // Последние разные вкладки. При возврате А → Б → В → А держим и Б, и В.
    visits: Vec<(TabId, Instant)>,
    hot: Vec<(TabId, Instant)>,
    pub low: bool,
    pub deadline: Option<Instant>,
}

impl Policy {
    pub fn visit(&mut self, id: TabId, now: Instant) {
        self.visits
            .retain(|&(_, at)| now.duration_since(at) < RECENT);
        self.hot.retain(|&(_, at)| now.duration_since(at) < RECENT);
        if let Some(i) = self.visits.iter().position(|&(v, _)| v == id) {
            if i > 0 {
                for &(v, _) in &self.visits[..=i] {
                    self.hot.retain(|&(h, _)| h != v);
                    self.hot.push((v, now));
                }
            }
            self.visits.remove(i);
        }
        self.visits.insert(0, (id, now));
        self.visits.truncate(MAX_RECENT);
        self.hot
            .retain(|&(h, _)| self.visits.iter().any(|&(v, _)| v == h));
    }

    fn frequent(&self, id: TabId, now: Instant) -> bool {
        self.hot
            .iter()
            .any(|&(v, at)| v == id && now.duration_since(at) < RECENT)
    }

    /// Не запрашиваем список процессов, если вес страниц не влияет на выбор.
    #[cfg(any(windows, test))]
    pub fn needs_costs(&self, live: &[(Instant, TabId)], now: Instant) -> bool {
        let mut hot = live
            .iter()
            .filter(|&&(_, id)| self.frequent(id, now))
            .peekable();
        if hot.peek().is_some() {
            return self.low
                && hot.clone().count() > 1
                && hot.all(|&(at, _)| now.saturating_duration_since(at) >= GRACE);
        }
        live.len() > 1
            && live
                .iter()
                .all(|&(at, _)| now.saturating_duration_since(at) >= GRACE)
    }

    /// Отдельный проход после серии переключений. Общий процесс может остаться
    /// целиком у соседней вкладки, поэтому его память не обещаем освободить.
    pub fn trim(
        &self,
        mut live: Vec<(Instant, TabId)>,
        room: usize,
        costs: &[TabUse],
        now: Instant,
    ) -> Vec<TabId> {
        if live.len() <= 1 || room == 0 {
            return Vec::new();
        }
        let hot = live
            .iter()
            .filter(|&&(_, id)| self.frequent(id, now))
            .count();
        let keep = if self.low { 1 } else { hot.max(1).min(room) };
        if live.len() <= keep {
            return Vec::new();
        }
        live.sort_by_cached_key(|&(at, id)| {
            let age = now.saturating_duration_since(at);
            // Назад по короткому переключению должно быть мгновенно.
            // У давно забытых страниц один штраф за каждые 32 МиБ, до минуты.
            let mib = costs
                .iter()
                .find(|t| t.id == id && !t.shared)
                .map_or(0, |t| t.usage.memory / (1024 * 1024));
            let penalty = if age < GRACE {
                0
            } else {
                (mib / 32).min(6) * 10
            };
            (!self.frequent(id, now), age + Duration::from_secs(penalty))
        });
        live.into_iter()
            .skip(keep)
            .rev()
            .map(|(_, id)| id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taskman::Usage;

    #[test]
    fn one_pass_keeps_last_but_repeated_switches_expand_the_set() {
        let now = Instant::now();
        let mut p = Policy::default();
        for id in [1, 2, 3] {
            p.visit(id, now);
        }
        let pages = vec![(now - Duration::from_secs(1), 1), (now, 2)];
        assert!(!p.needs_costs(&pages, now));
        assert_eq!(p.trim(pages.clone(), 3, &[], now), vec![1]);
        p.visit(1, now);
        let pages = vec![(now - Duration::from_secs(1), 2), (now, 3)];
        assert!(p.trim(pages.clone(), 3, &[], now).is_empty());
        assert_eq!(p.trim(pages.clone(), 1, &[], now), vec![2]);
        assert_eq!(p.trim(pages.clone(), 3, &[], now + RECENT), vec![2]);
        p.low = true;
        assert_eq!(p.trim(pages, 3, &[], now), vec![2]);
    }

    #[test]
    fn old_heavy_tab_goes_first_but_shared_cost_does_not_count() {
        let now = Instant::now();
        let p = Policy::default();
        let mut heavy = TabUse {
            id: 2,
            shared: false,
            usage: Usage {
                memory: 200 << 20,
                ..Usage::default()
            },
        };
        let pages = vec![
            (now - Duration::from_secs(40), 1),
            (now - Duration::from_secs(25), 2),
        ];
        assert_eq!(
            p.trim(pages.clone(), 2, std::slice::from_ref(&heavy), now),
            vec![2]
        );
        assert!(p.needs_costs(&pages, now));
        heavy.shared = true;
        assert_eq!(p.trim(pages, 2, &[heavy], now), vec![1]);
    }

    #[test]
    fn history_is_bounded_even_across_many_tabs() {
        let now = Instant::now();
        let mut p = Policy::default();
        for id in 1..1000 {
            p.visit(id, now);
            p.visit(id + 1, now);
        }
        assert!(p.visits.len() <= MAX_RECENT && p.hot.len() <= MAX_RECENT);
    }
}
