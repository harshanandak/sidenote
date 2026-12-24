//! Stretches of a recording, in time.
//!
//! Adapted from Hex `src/meeting/speakers/evidence.rs` at `26e54a836`.

/// A stretch of the recording, in milliseconds from its start. It never ends
/// before it starts: one made the wrong way round is turned round.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Interval {
    start_ms: u64,
    end_ms: u64,
}

impl Interval {
    pub fn new(one_end_ms: u64, other_end_ms: u64) -> Self {
        Self {
            start_ms: one_end_ms.min(other_end_ms),
            end_ms: one_end_ms.max(other_end_ms),
        }
    }

    pub fn start_ms(self) -> u64 {
        self.start_ms
    }

    pub fn end_ms(self) -> u64 {
        self.end_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interval_made_the_wrong_way_round_is_turned_round() {
        let interval = Interval::new(900, 200);
        assert_eq!((interval.start_ms(), interval.end_ms()), (200, 900));
        assert_eq!(interval, Interval::new(200, 900));
    }
}
