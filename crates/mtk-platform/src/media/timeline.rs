use std::time::{Duration, Instant};

/// How far from where it should be a position is a jump, and not the clocks of
/// the player and the system drifting apart.
const JUMP: Duration = Duration::from_millis(1500);

/// The position as the system was last told it, which it plays on from.
pub struct Timeline {
    position: Duration,
    at: Instant,
    playing: bool,
}

impl Timeline {
    pub fn new(position: Duration, playing: bool, at: Instant) -> Self {
        Self {
            position,
            at,
            playing,
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Where playing on from the last position leads.
    pub fn position(&self, now: Instant) -> Duration {
        if self.playing {
            self.position + now.duration_since(self.at)
        } else {
            self.position
        }
    }

    /// Whether `position` is not where playing on leads.
    pub fn is_jump(&self, position: Duration, now: Instant) -> bool {
        position.abs_diff(self.position(now)) > JUMP
    }

    /// Time since the last position, if it moved on its own since.
    #[cfg(any(target_os = "windows", test))]
    pub fn played_on(&self, now: Instant) -> Duration {
        if self.playing {
            now.duration_since(self.at)
        } else {
            Duration::ZERO
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_is_a_jump_unless_playing_leads_there() {
        let at = Instant::now();
        let s = Duration::from_secs_f32;

        let playing = Timeline::new(s(10.0), true, at);
        assert!(!playing.is_jump(s(11.0), at + s(1.0)));
        assert!(!playing.is_jump(s(70.0), at + s(60.0)));
        assert!(playing.is_jump(s(30.0), at + s(1.0)));
        assert!(playing.is_jump(s(2.0), at + s(1.0)));
        assert_eq!(playing.played_on(at + s(4.0)), s(4.0));

        // A paused one stays where it is, however long.
        let paused = Timeline::new(s(10.0), false, at);
        assert!(!paused.is_jump(s(10.0), at + s(60.0)));
        assert!(paused.is_jump(s(20.0), at + s(1.0)));
        assert_eq!(paused.played_on(at + s(60.0)), s(0.0));
    }
}
