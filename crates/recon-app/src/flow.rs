//! A path being shown: which step is being read, how far the wire to it has
//! been drawn, and when to go on to the next while it plays by itself.

use std::time::{Duration, Instant};

use crate::geom::{Tween, moving};

/// How long the wire takes to the next step, and how long each step is up for.
const TRAVEL: Duration = Duration::from_millis(420);
const DWELL: Duration = Duration::from_millis(1600);

pub struct Play {
    pub step: usize,
    steps: usize,
    /// How far the path is drawn, in steps: 1.5 is halfway from the second to the third.
    pub head: Tween,
    /// How present the path is: fades in when chosen, out when dismissed.
    pub mix: Tween,
    pub auto: bool,
    next_at: Instant,
    pub leaving: bool,
}

impl Play {
    pub fn new(steps: usize, now: Instant) -> Play {
        let mut mix = Tween::fixed(0.0);
        mix.retarget(1.0, Duration::from_millis(220), now);
        Play { step: 0, steps, head: Tween::fixed(0.0), mix, auto: false, next_at: now, leaving: false }
    }

    pub fn steps(&self) -> usize {
        self.steps
    }

    pub fn is_last(&self) -> bool {
        self.step + 1 >= self.steps
    }

    /// Moves to a step. Going one forward draws the wire there; any other
    /// move shows it at once.
    pub fn go(&mut self, step: usize, now: Instant) {
        let step = step.min(self.steps.saturating_sub(1));
        if step == self.step + 1 {
            self.head.retarget(step as f32, moving(TRAVEL), now);
        } else if step != self.step {
            self.head = Tween::fixed(step as f32);
        }
        self.step = step;
    }

    /// How far a step is lit as the one being read. The light goes out where
    /// it was as the wire sets off, and comes on as the wire arrives.
    pub fn lit(&self, step: usize, now: Instant) -> f32 {
        (1.0 - (self.head.value(now) - step as f32).abs() / 0.4).clamp(0.0, 1.0)
    }

    /// While playing by itself: the step to move to now, if it is time.
    pub fn due(&mut self, now: Instant) -> Option<usize> {
        if !self.auto || self.leaving || now < self.next_at {
            return None;
        }
        if self.is_last() {
            self.auto = false;
            return None;
        }
        self.next_at = now + DWELL;
        Some(self.step + 1)
    }

    pub fn pause(&mut self) {
        self.auto = false;
    }

    /// Plays on from here, or from the start when it is at its end.
    pub fn toggle(&mut self, now: Instant) {
        self.auto = !self.auto && self.steps > 1;
        if self.auto && self.is_last() {
            self.go(0, now);
        }
        self.next_at = now + DWELL;
    }

    pub fn leave(&mut self, now: Instant) {
        self.leaving = true;
        self.auto = false;
        self.mix.retarget(0.0, Duration::from_millis(180), now);
    }

    pub fn gone(&self, now: Instant) -> bool {
        self.leaving && !self.mix.active(now)
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.auto || self.head.active(now) || self.mix.active(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_step_lights_as_the_wire_gets_to_it() {
        let now = Instant::now();
        let mut play = Play::new(3, now);
        play.go(1, now);
        assert_eq!((play.lit(0, now), play.lit(1, now)), (1.0, 0.0));
        let there = now + TRAVEL;
        assert_eq!((play.lit(0, there), play.lit(1, there)), (0.0, 1.0));
        // Any other move is made at once.
        play.go(0, there);
        assert_eq!((play.lit(0, there), play.lit(1, there)), (1.0, 0.0));
    }

    #[test]
    fn it_plays_to_the_end_and_stops_there() {
        let mut now = Instant::now();
        let mut play = Play::new(3, now);
        assert_eq!(play.due(now + DWELL), None, "it waits to be asked");
        play.toggle(now);
        assert_eq!(play.due(now), None, "the first step is read before the next");
        for step in [1, 2] {
            now += DWELL;
            assert_eq!(play.due(now), Some(step));
            play.go(step, now);
            assert_eq!(play.due(now), None);
        }
        now += DWELL;
        assert_eq!(play.due(now), None);
        assert!(!play.auto && play.is_last());
        // Played again from its end, it starts over.
        play.toggle(now);
        assert_eq!((play.step, play.auto), (0, true));
        play.toggle(now);
        assert!(!play.auto);
    }

    #[test]
    fn only_a_step_forward_is_drawn_on_the_way() {
        let now = Instant::now();
        let mut play = Play::new(5, now);
        play.go(1, now);
        assert!(play.head.active(now) || crate::geom::reduced());
        play.go(4, now);
        assert_eq!(play.head.value(now), 4.0);
        play.go(9, now);
        assert_eq!(play.step, 4);
        play.go(0, now);
        assert_eq!((play.step, play.head.value(now)), (0, 0.0));
    }

    #[test]
    fn a_path_of_one_step_has_nothing_to_play() {
        let now = Instant::now();
        let mut play = Play::new(1, now);
        play.toggle(now);
        assert!(!play.auto && play.is_last());
        play.leave(now);
        assert!(!play.gone(now) && play.gone(now + Duration::from_secs(1)));
    }
}
