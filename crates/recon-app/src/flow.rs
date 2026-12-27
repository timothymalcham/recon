//! A flow being shown on the map: which boxes on screen its steps pass
//! through, how much of the path has been drawn, and which step is being read.
//!
//! A flow is drawn on whatever the map is showing. A step inside a closed
//! crate stops at the crate; open the crate and the same step stops at its
//! file. Nothing is opened on the flow's behalf.

use std::time::{Duration, Instant};

use crate::geom::Tween;

/// How long the path takes to reach the next box, and how long it rests on a step.
const TRAVEL: Duration = Duration::from_millis(520);
const DWELL: Duration = Duration::from_millis(900);
const LEAD_IN: Duration = Duration::from_millis(520);

/// One box the path stops at, and the run of steps that happen inside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub item: usize,
    pub first: usize,
    pub last: usize,
}

pub struct Play {
    pub stops: Vec<Stop>,
    /// The stop each step is at.
    pub at: Vec<usize>,
    pub step: usize,
    /// How far the path is drawn, in stops: 1.5 is halfway from the second to the third.
    pub head: Tween,
    /// How present the flow is on the map: fades in when chosen, out when dismissed.
    pub mix: Tween,
    /// Where the flow leaves the process: shown once the path has arrived.
    pub arrived: Tween,
    pub auto: bool,
    next_at: Instant,
    pub leaving: bool,
}

impl Play {
    pub fn new(now: Instant) -> Play {
        let mut mix = Tween::fixed(0.0);
        mix.retarget(1.0, Duration::from_millis(260), now);
        Play {
            stops: Vec::new(),
            at: Vec::new(),
            step: 0,
            head: Tween::fixed(0.0),
            mix,
            arrived: Tween::fixed(0.0),
            auto: true,
            next_at: now + LEAD_IN,
            leaving: false,
        }
    }

    /// Sets the box each step is in. Called again whenever the map changes,
    /// so the path follows what is on screen.
    pub fn set_stops(&mut self, items: &[usize], now: Instant) {
        let mut stops: Vec<Stop> = Vec::new();
        let mut at = Vec::with_capacity(items.len());
        for (step, &item) in items.iter().enumerate() {
            match stops.last_mut() {
                Some(stop) if stop.item == item => stop.last = step,
                _ => stops.push(Stop { item, first: step, last: step }),
            }
            at.push(stops.len() - 1);
        }
        if stops == self.stops {
            return;
        }
        self.stops = stops;
        self.at = at;
        self.step = self.step.min(items.len().saturating_sub(1));
        // The map moved under the path: redraw it up to where the reader is.
        let here = self.at.get(self.step).copied().unwrap_or(0) as f32;
        if self.head.target() != here || !self.head.active(now) {
            self.head = Tween::fixed(here);
        }
        self.arrive_if_there(now);
    }

    /// A path of one step is at its end from the start: there is no move to
    /// the last step to show where it leaves.
    fn arrive_if_there(&mut self, now: Instant) {
        if self.steps() > 0 && self.last_step() && self.arrived.target() != 1.0 {
            self.arrived.retarget(1.0, LEAD_IN + Duration::from_millis(240), now);
        }
    }

    pub fn steps(&self) -> usize {
        self.at.len()
    }

    fn last_step(&self) -> bool {
        self.step + 1 >= self.steps()
    }

    /// Moves to a step. Going one stop forward draws the path there; any
    /// other move shows it at once.
    pub fn go(&mut self, step: usize, now: Instant) {
        let step = step.min(self.steps().saturating_sub(1));
        let (from, to) = (self.at.get(self.step).copied().unwrap_or(0), self.at.get(step).copied().unwrap_or(0));
        self.step = step;
        if to == from + 1 {
            self.head.retarget(to as f32, crate::geom::moving(TRAVEL), now);
        } else if to != from {
            self.head = Tween::fixed(to as f32);
        }
        let arrived = if self.last_step() { 1.0 } else { 0.0 };
        if self.arrived.target() != arrived {
            let wait = if to == from + 1 { TRAVEL } else { Duration::ZERO };
            self.arrived.retarget(arrived, wait + Duration::from_millis(240), now);
        }
    }

    /// While playing by itself: the step to move to now, if it is time.
    pub fn due(&mut self, now: Instant) -> Option<usize> {
        if !self.auto || self.leaving || now < self.next_at {
            return None;
        }
        if self.last_step() {
            self.auto = false;
            return None;
        }
        let next = self.step + 1;
        let travels = self.at.get(next) != self.at.get(self.step);
        self.next_at = now + DWELL + if travels { TRAVEL } else { Duration::ZERO };
        Some(next)
    }

    /// Plays again from the first step.
    pub fn restart(&mut self, now: Instant) {
        self.step = 0;
        self.head = Tween::fixed(0.0);
        self.arrived = Tween::fixed(0.0);
        self.auto = true;
        self.next_at = now + LEAD_IN;
        self.arrive_if_there(now);
    }

    pub fn is_last(&self) -> bool {
        self.last_step()
    }

    pub fn pause(&mut self) {
        self.auto = false;
    }

    pub fn toggle(&mut self, now: Instant) {
        self.auto = !self.auto && !self.last_step();
        self.next_at = now + Duration::from_millis(200);
    }

    pub fn leave(&mut self, now: Instant) {
        self.leaving = true;
        self.auto = false;
        self.mix.retarget(0.0, Duration::from_millis(220), now);
    }

    pub fn gone(&self, now: Instant) -> bool {
        self.leaving && !self.mix.active(now)
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.auto || self.head.active(now) || self.mix.active(now) || self.arrived.active(now)
    }
}

/// The first `t` of a curve given as four control points.
pub fn curve_start(c: &[(f32, f32)], t: f32) -> Vec<(f32, f32)> {
    let mid = |a: (f32, f32), b: (f32, f32)| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    let (ab, bc, cd) = (mid(c[0], c[1]), mid(c[1], c[2]), mid(c[2], c[3]));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    vec![c[0], ab, abc, mid(abc, bcd)]
}

/// The first `t` of a route given as its corners, by length.
pub fn route_start(points: &[(f32, f32)], t: f32) -> Vec<(f32, f32)> {
    let len = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    let total: f32 = points.windows(2).map(|w| len(w[0], w[1])).sum();
    let mut left = total * t;
    let mut out = vec![points[0]];
    for w in points.windows(2) {
        let l = len(w[0], w[1]);
        if l <= left {
            out.push(w[1]);
            left -= l;
            continue;
        }
        if l > 0.0 && left > 0.5 {
            let k = left / l;
            out.push((w[0].0 + (w[1].0 - w[0].0) * k, w[0].1 + (w[1].1 - w[0].1) * k));
        }
        break;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_in_one_box_share_a_stop() {
        let now = Instant::now();
        let mut play = Play::new(now);
        play.set_stops(&[4, 4, 9, 4], now);
        assert_eq!(play.stops, vec![Stop { item: 4, first: 0, last: 1 }, Stop { item: 9, first: 2, last: 2 }, Stop { item: 4, first: 3, last: 3 }]);
        assert_eq!(play.at, vec![0, 0, 1, 2]);
    }

    #[test]
    fn the_path_keeps_its_place_when_the_map_changes() {
        let now = Instant::now();
        let mut play = Play::new(now);
        play.set_stops(&[1, 1, 2, 3], now);
        play.go(2, now);
        // The box the first two steps were in is opened: they are now in two files.
        play.set_stops(&[5, 6, 2, 3], now);
        assert_eq!(play.step, 2);
        assert_eq!(play.head.target(), 2.0);
    }

    #[test]
    fn playing_stops_at_the_last_step() {
        let start = Instant::now();
        let mut play = Play::new(start);
        play.set_stops(&[1, 2], start);
        let later = start + Duration::from_secs(5);
        assert_eq!(play.due(later), Some(1));
        play.go(1, later);
        assert_eq!(play.due(later + Duration::from_secs(5)), None);
        assert!(!play.auto);
        assert_eq!(play.arrived.target(), 1.0);
    }

    #[test]
    fn a_path_of_one_step_shows_where_it_leaves() {
        let now = Instant::now();
        let mut play = Play::new(now);
        play.set_stops(&[4], now);
        assert_eq!(play.arrived.target(), 1.0);
        // A longer one does not, until it gets there.
        let mut play = Play::new(now);
        play.set_stops(&[4, 5], now);
        assert_eq!(play.arrived.target(), 0.0);
    }

    #[test]
    fn a_route_is_cut_by_length() {
        let cut = route_start(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], 0.75);
        assert_eq!(cut, vec![(0.0, 0.0), (10.0, 0.0), (10.0, 5.0)]);
    }
}
