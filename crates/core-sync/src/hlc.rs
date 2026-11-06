use serde::{Deserialize, Serialize};

/// A hybrid logical clock reading, ordered by `(wall_ms, counter, device)`.
/// Serialized as `[wall_ms, counter, device]`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(from = "(u64, u32, u32)", into = "(u64, u32, u32)")]
pub struct Hlc {
    pub wall_ms: u64,
    pub counter: u32,
    pub device: u32,
}

impl From<(u64, u32, u32)> for Hlc {
    fn from((wall_ms, counter, device): (u64, u32, u32)) -> Self {
        Self {
            wall_ms,
            counter,
            device,
        }
    }
}

impl From<Hlc> for (u64, u32, u32) {
    fn from(h: Hlc) -> Self {
        (h.wall_ms, h.counter, h.device)
    }
}

/// One device's clock: issues readings that never go backwards, even if the
/// wall clock does, and that sort after every reading it has seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    device: u32,
    last: Hlc,
}

/// No representable timestamp remains after the latest observed reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("hybrid logical clock exhausted")]
pub struct ClockExhausted;

impl Clock {
    pub fn new(device: u32, last: Hlc) -> Self {
        Self { device, last }
    }

    pub fn device(&self) -> u32 {
        self.device
    }

    /// The latest reading issued or seen.
    pub fn last(&self) -> Hlc {
        self.last
    }

    /// A new reading for a local edit.
    ///
    /// # Errors
    /// Returns [`ClockExhausted`] if both wall time and counter are maximal,
    /// leaving the last reading unchanged. The caller must reject the edit.
    pub fn tick(&mut self, now_ms: i64) -> Result<Hlc, ClockExhausted> {
        let now = u64::try_from(now_ms).unwrap_or(0);
        let next = if now > self.last.wall_ms {
            Hlc {
                wall_ms: now,
                counter: 0,
                device: self.device,
            }
        } else {
            let (wall_ms, counter) = match self.last.counter.checked_add(1) {
                Some(counter) => (self.last.wall_ms, counter),
                None => (self.last.wall_ms.checked_add(1).ok_or(ClockExhausted)?, 0),
            };
            Hlc {
                wall_ms,
                counter,
                device: self.device,
            }
        };
        self.last = next;
        Ok(next)
    }

    /// Moves the clock past a reading from another device.
    pub fn observe(&mut self, seen: Hlc) {
        if seen > self.last {
            self.last = seen;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carry_and_total_exhaustion_are_explicit() {
        let mut clock = Clock::new(1, Hlc::from((500, u32::MAX, 2)));
        assert_eq!(clock.tick(100).unwrap(), Hlc::from((501, 0, 1)));
        let max = Hlc::from((u64::MAX, u32::MAX, 2));
        clock.observe(max);
        assert_eq!(clock.tick(100), Err(ClockExhausted));
        assert_eq!(clock.last(), max);
        assert_eq!(clock.tick(i64::MAX), Err(ClockExhausted));
    }

    #[test]
    fn orders_by_wall_then_counter_then_device() {
        let a = Hlc::from((5, 0, 9));
        let b = Hlc::from((5, 1, 1));
        let c = Hlc::from((6, 0, 0));
        assert!(a < b && b < c);
        assert!(Hlc::from((5, 1, 1)) < Hlc::from((5, 1, 2)));
    }

    #[test]
    fn ticks_follow_the_wall_and_never_go_back() {
        let mut clock = Clock::new(7, Hlc::default());
        let t1 = clock.tick(100).unwrap();
        assert_eq!(t1, Hlc::from((100, 0, 7)));
        let t2 = clock.tick(100).unwrap();
        assert_eq!(t2, Hlc::from((100, 1, 7)));
        let t3 = clock.tick(50).unwrap();
        assert_eq!(t3, Hlc::from((100, 2, 7)), "wall clock went back");
        let t4 = clock.tick(200).unwrap();
        assert_eq!(t4, Hlc::from((200, 0, 7)));
    }

    #[test]
    fn observing_a_later_reading_moves_the_clock_past_it() {
        let mut clock = Clock::new(1, Hlc::default());
        clock.tick(100).unwrap();
        clock.observe(Hlc::from((500, 3, 2)));
        clock.observe(Hlc::from((10, 0, 2)));
        assert_eq!(clock.last(), Hlc::from((500, 3, 2)));
        assert_eq!(clock.tick(100).unwrap(), Hlc::from((500, 4, 1)));
    }

    #[test]
    fn serializes_as_a_triple() {
        let h = Hlc::from((1_700_000_000_000, 2, 3));
        let json = serde_json::to_string(&h).unwrap();
        assert_eq!(json, "[1700000000000,2,3]");
        assert_eq!(serde_json::from_str::<Hlc>(&json).unwrap(), h);
    }
}
