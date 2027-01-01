//! Notices that nothing arrives any more, long before QUIC gives a connection up.
use std::time::{Duration, Instant};

/// Something arrives at least every second, because clients ping that often.
const SILENCE: Duration = Duration::from_secs(3);
/// After a longer break between checks, nobody knows when something arrived last.
const MAX_BREAK: Duration = Duration::from_secs(2);

/// `LinkMonitor` in the Apple client does the same.
#[derive(Default)]
pub struct LinkMonitor {
    received: u64,
    /// When `received` last changed, and when that was checked last.
    times: Option<(Instant, Instant)>,
}

impl LinkMonitor {
    /// Call this several times a second with a counter of what arrived. Returns whether the
    /// connection seems to be interrupted.
    pub fn is_silent(&mut self, received: u64, now: Instant) -> bool {
        let since = match self.times {
            Some((since, checked)) if received == self.received && now.duration_since(checked) < MAX_BREAK => since,
            _ => now,
        };
        self.received = received;
        self.times = Some((since, now));
        now.duration_since(since) >= SILENCE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_shows_after_three_seconds_and_ends_at_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut link = LinkMonitor::default();
        // A ping a second is enough.
        for ms in (0..10_000).step_by(100) {
            assert!(!link.is_silent(ms / 1000, at(ms)));
        }
        // The last change was at 9 s.
        for ms in (10_000..20_000).step_by(100) {
            assert_eq!(link.is_silent(9, at(ms)), ms >= 12_000, "{ms}");
        }
        assert!(!link.is_silent(10, at(20_000)));
        assert!(!link.is_silent(10, at(20_100)));
    }

    #[test]
    fn a_break_between_checks_is_no_silence() {
        let start = Instant::now();
        let mut link = LinkMonitor::default();
        assert!(!link.is_silent(1, start));
        // For example, because the device slept.
        let later = start + Duration::from_secs(60);
        assert!(!link.is_silent(1, later));
        assert!(!link.is_silent(1, later + Duration::from_secs(1)));
    }
}
