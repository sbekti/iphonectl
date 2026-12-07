//! Pacing one viewer's requests for a keyframe.
//!
//! The phone has one encoder for every viewer, and each keyframe it sends goes to all of them. A viewer that
//! keeps falling behind, or whose keyframe doesn't come, asks less and less often, so it can't fill everyone's
//! stream with keyframes.

use std::time::Duration;

use tokio::time::Instant;

/// The shortest and longest wait between requests.
const FIRST_DELAY: Duration = Duration::from_millis(500);
const MAX_DELAY: Duration = Duration::from_secs(4);

/// A viewer that hasn't fallen behind for this long starts again at [`FIRST_DELAY`].
const CALM: Duration = Duration::from_secs(5);

pub struct KeyframeAsks {
    /// When the next request may go out. None lets it go right away.
    next: Option<Instant>,
    /// The wait that follows the next request.
    wait: Duration,
    last_lag: Option<Instant>,
}

impl KeyframeAsks {
    pub fn new() -> Self {
        Self { next: None, wait: FIRST_DELAY, last_lag: None }
    }

    /// Notes that the viewer fell behind.
    pub fn lagged(&mut self, now: Instant) {
        if self.last_lag.is_none_or(|lag| now.duration_since(lag) > CALM) {
            self.next = None;
            self.wait = FIRST_DELAY;
        }
        self.last_lag = Some(now);
    }

    /// When the next request may go out.
    pub fn next_at(&self, now: Instant) -> Instant {
        self.next.unwrap_or(now)
    }

    /// Whether a request may go out now. If it may, it counts as sent, and the one after waits longer.
    pub fn ask(&mut self, now: Instant) -> bool {
        if now < self.next_at(now) {
            return false;
        }
        self.next = Some(now + self.wait);
        self.wait = (self.wait * 2).min(MAX_DELAY);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn waits_longer_after_each_request_up_to_a_limit() {
        let mut at = Instant::now();
        let mut asks = KeyframeAsks::new();
        assert!(asks.ask(at));
        for gap in [500, 1000, 2000, 4000, 4000] {
            at += ms(gap);
            assert!(!asks.ask(at - ms(1)), "asked before {gap} ms passed");
            assert!(asks.ask(at), "didn't ask after {gap} ms");
        }
    }

    #[test]
    fn falling_behind_again_soon_keeps_the_longer_wait() {
        let start = Instant::now();
        let mut asks = KeyframeAsks::new();
        asks.lagged(start);
        assert!(asks.ask(start));
        asks.lagged(start + ms(600));
        assert!(asks.ask(start + ms(600)));
        asks.lagged(start + ms(1000));
        assert!(!asks.ask(start + ms(1000)));
        assert_eq!(asks.next_at(start + ms(1000)), start + ms(1600));
    }

    #[test]
    fn falling_behind_after_a_calm_spell_starts_over() {
        let start = Instant::now();
        let mut asks = KeyframeAsks::new();
        asks.lagged(start);
        for i in 0..4 {
            assert!(asks.ask(start + MAX_DELAY * i));
        }
        let later = start + ms(13_000);
        asks.lagged(later);
        assert!(asks.ask(later));
        assert_eq!(asks.next_at(later), later + FIRST_DELAY);
    }
}
