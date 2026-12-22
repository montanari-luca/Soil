//! When the user takes the computer back. Pure rules: positions and times in, a verdict out.

use std::time::{Duration, Instant};

use crate::geometry::{Point, Rect};

/// How long the pointer must rest before the user counts as done.
pub const STILL_FOR: Duration = Duration::from_millis(1500);
/// How long to wait for that.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(20);
/// Rounding between where Soil sent the pointer and where the OS says it is.
const TOLERANCE: f64 = 3.0;

/// Whether the pointer was moved by someone other than Soil. `expected` is where Soil left it, if it knows.
pub fn moved_by_user(expected: Option<Point>, now: Option<Point>) -> bool {
    matches!((expected, now), (Some(e), Some(n)) if e.distance(n) > TOLERANCE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    /// Keep watching.
    Waiting,
    /// The pointer has rested long enough.
    Still,
    /// The user is still busy after the longest wait.
    Busy,
}

/// Watches a pointer the user moved until it rests.
#[derive(Debug)]
pub struct RestWatch {
    started: Instant,
    last: Point,
    last_moved: Instant,
    patience: Duration,
}

impl RestWatch {
    pub fn new(now: Instant, pointer: Point, patience: Duration) -> Self {
        Self {
            started: now,
            last: pointer,
            last_moved: now,
            patience: patience.min(GIVE_UP_AFTER),
        }
    }

    pub fn sample(&mut self, now: Instant, pointer: Point) -> Rest {
        if self.last.distance(pointer) > 0.5 {
            self.last = pointer;
            self.last_moved = now;
        }
        if now.duration_since(self.last_moved) >= STILL_FOR {
            Rest::Still
        } else if now.duration_since(self.started) >= self.patience {
            Rest::Busy
        } else {
            Rest::Waiting
        }
    }
}

/// Spots the user pushing the pointer into the top-left corner of the main display.
#[derive(Debug, Default)]
pub struct CornerWatch {
    was_inside: Option<bool>,
}

impl CornerWatch {
    pub fn is_corner(pointer: Point, main: &Rect) -> bool {
        pointer.x - main.x <= TOLERANCE && pointer.y - main.y <= TOLERANCE && main.contains(pointer)
    }

    /// True when the pointer has just entered the corner and Soil didn't send it there. A pointer that already
    /// rested in the corner at the first sample doesn't count.
    pub fn sample(&mut self, pointer: Point, main: &Rect, expected: Option<Point>) -> bool {
        let inside = Self::is_corner(pointer, main);
        let entered = inside && self.was_inside == Some(false);
        let by_soil = expected.is_some_and(|e| Self::is_corner(e, main));
        self.was_inside = Some(inside);
        entered && !by_soil
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1470.0,
        height: 956.0,
    };

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn only_a_real_difference_is_the_user() {
        assert!(!moved_by_user(Some(p(10.0, 10.0)), Some(p(11.0, 9.0))));
        assert!(moved_by_user(Some(p(10.0, 10.0)), Some(p(60.0, 10.0))));
        assert!(
            !moved_by_user(None, Some(p(60.0, 10.0))),
            "nothing to compare with yet"
        );
        assert!(
            !moved_by_user(Some(p(1.0, 1.0)), None),
            "Wayland: the pointer is unknown"
        );
    }

    #[test]
    fn rests_after_a_second_and_a_half() {
        let t = Instant::now();
        let mut w = RestWatch::new(t, p(0.0, 0.0), GIVE_UP_AFTER);
        assert_eq!(w.sample(t + ms(1000), p(50.0, 0.0)), Rest::Waiting);
        assert_eq!(w.sample(t + ms(2400), p(50.0, 0.0)), Rest::Waiting);
        assert_eq!(w.sample(t + ms(2500), p(50.0, 0.0)), Rest::Still);
    }

    #[test]
    fn gives_up_while_the_user_keeps_moving() {
        let t = Instant::now();
        let mut w = RestWatch::new(t, p(0.0, 0.0), Duration::from_secs(60));
        for i in 1..200 {
            assert_eq!(w.sample(t + ms(i * 100), p(i as f64, 0.0)), Rest::Waiting);
        }
        assert_eq!(w.sample(t + ms(20_000), p(900.0, 0.0)), Rest::Busy);
    }

    #[test]
    fn a_short_budget_shortens_the_wait() {
        let t = Instant::now();
        let mut w = RestWatch::new(t, p(0.0, 0.0), ms(500));
        assert_eq!(w.sample(t + ms(500), p(9.0, 0.0)), Rest::Busy);
    }

    #[test]
    fn entering_the_corner_stops() {
        let mut c = CornerWatch::default();
        assert!(!c.sample(p(400.0, 300.0), &MAIN, None));
        assert!(c.sample(p(0.0, 0.0), &MAIN, Some(p(400.0, 300.0))));
        assert!(!c.sample(p(0.0, 0.0), &MAIN, None), "it entered only once");
    }

    #[test]
    fn a_corner_soil_or_history_explains_does_not_stop() {
        let mut parked = CornerWatch::default();
        assert!(!parked.sample(p(1.0, 1.0), &MAIN, None));
        let mut ours = CornerWatch::default();
        assert!(!ours.sample(p(400.0, 300.0), &MAIN, None));
        assert!(!ours.sample(p(0.0, 0.0), &MAIN, Some(p(1.0, 1.0))));
    }

    #[test]
    fn other_corners_and_displays_do_not_stop() {
        let mut c = CornerWatch::default();
        c.sample(p(400.0, 300.0), &MAIN, None);
        assert!(!c.sample(p(1469.0, 0.0), &MAIN, None));
        assert!(!c.sample(p(-5.0, 0.0), &MAIN, None));
        assert!(!c.sample(p(0.0, 955.0), &MAIN, None));
    }
}
