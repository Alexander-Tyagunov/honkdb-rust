//! Moments on both clocks of the computer, for a time that must also count while the computer sleeps.

use std::time::{Duration, Instant, SystemTime};

/// One moment on two clocks. On some systems, the first clock stands still while the computer sleeps. The second
/// one goes on, but a person or a program can change it.
#[derive(Clone, Copy)]
pub(crate) struct Moment {
    steady: Instant,
    time: SystemTime,
}

impl Moment {
    /// Tells if at most `most` passed from this moment to `now`, on each of the two clocks. When the clock of the
    /// computer went back to before this moment, nobody knows how much passed, so the answer is no.
    pub fn is_within(self, most: Duration, now: Moment) -> bool {
        now.steady.saturating_duration_since(self.steady) <= most
            && now.time.duration_since(self.time).is_ok_and(|passed| passed <= most)
    }

    /// Moves the first clock ahead, and the second one ahead and back.
    #[cfg(test)]
    pub fn moved(self, steady: Duration, ahead: Duration, back: Duration) -> Self {
        Moment { steady: self.steady + steady, time: self.time + ahead - back }
    }
}

/// Gives the present moment. A test can put another clock in its place.
#[derive(Default)]
pub(crate) struct Clocks {
    #[cfg(test)]
    replaced: std::sync::Mutex<Option<Box<dyn Fn() -> Moment + Send>>>,
}

impl Clocks {
    pub fn now(&self) -> Moment {
        #[cfg(test)]
        if let Some(now) = &*self.replaced.lock().unwrap() {
            return now();
        }
        Moment { steady: Instant::now(), time: SystemTime::now() }
    }

    #[cfg(test)]
    pub fn replace(&self, now: impl Fn() -> Moment + Send + 'static) {
        *self.replaced.lock().unwrap() = Some(Box::new(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_clocks_must_be_within_the_time() {
        const NONE: Duration = Duration::ZERO;
        const TICK: Duration = Duration::from_micros(1);
        let most = Duration::from_secs(1800);
        let start = Clocks::default().now();
        for (steady, ahead, back, expected) in [
            (NONE, NONE, NONE, true),
            (most, most, NONE, true),
            (most, NONE, NONE, true),
            (most + TICK, most, NONE, false),
            (most, most + TICK, NONE, false),
            (NONE, most + TICK, NONE, false),
            (NONE, NONE, TICK, false),
            (most, NONE, TICK, false),
        ] {
            let now = start.moved(steady, ahead, back);
            assert_eq!(start.is_within(most, now), expected, "{steady:?} {ahead:?} {back:?}");
        }
    }
}
