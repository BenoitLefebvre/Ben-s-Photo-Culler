//! Turning the wheel of a mouse, or moving fingers on a trackpad, as steps.

use eframe::egui::{Event, MouseWheelSource, MouseWheelUnit, TouchPhase};

/// How far fingers move for one step, in points.
const STRETCH: f32 = 40.0;
/// After a step, fingers do nothing for this long. So one flick is one step.
const REST: f64 = 0.25;
/// Events this far apart, in seconds, are not from one smooth movement.
const GAP: f64 = 0.05;
/// A notch is never told as fewer points than this.
const NOTCH: f32 = 4.0;

#[derive(Default)]
pub struct Wheel {
    /// Fingers are on the trackpad.
    is_touched: bool,
    /// When it last moved.
    last: Option<f64>,
    /// How far fingers have moved since the last step.
    way: f32,
    /// When fingers last made a step.
    stepped: Option<f64>,
}

impl Wheel {
    /// How many steps up, or down if negative, an event at `now` asks for.
    pub fn turn(&mut self, event: &Event, now: f64) -> i32 {
        let Event::MouseWheel {
            unit,
            delta,
            phase,
            source,
            ..
        } = event
        else {
            return 0;
        };
        match phase {
            TouchPhase::Start => {
                self.is_touched = true;
                self.way = 0.0;
                return 0;
            }
            TouchPhase::End | TouchPhase::Cancel => {
                self.is_touched = false;
                return 0;
            }
            TouchPhase::Move => {}
        }
        let is_apart = self.last.is_none_or(|last| now - last >= GAP);
        self.last = Some(now);
        // What the system adds after a flick was not asked for.
        if *source == MouseWheelSource::Momentum || delta.y == 0.0 || delta.x.abs() > delta.y.abs()
        {
            return 0;
        }
        let step = if delta.y > 0.0 { 1 } else { -1 };
        // The system makes notches larger or smaller by how fast they come, so
        // their size says nothing.
        if *unit != MouseWheelUnit::Point {
            return step;
        }
        // Some mice tell notches in points. Unlike fingers, they do not say when
        // a movement begins.
        let is_notch = !self.is_touched && is_apart && delta.y.abs() >= NOTCH;
        if self.way * delta.y < 0.0 {
            self.way = 0.0;
        }
        self.way += delta.y;
        let rests = self.stepped.is_some_and(|time| now - time < REST);
        if is_notch || (!rests && self.way.abs() >= STRETCH) {
            self.way = 0.0;
            self.stepped = Some(now);
            return step;
        }
        if rests {
            self.way = 0.0;
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Modifiers, Vec2, vec2};

    use super::*;

    fn event(
        unit: MouseWheelUnit,
        delta: Vec2,
        phase: TouchPhase,
        from: MouseWheelSource,
    ) -> Event {
        Event::MouseWheel {
            unit,
            delta,
            phase,
            source: from,
            modifiers: Modifiers::NONE,
        }
    }

    fn lines(count: f32) -> Event {
        let (unit, from) = (MouseWheelUnit::Line, MouseWheelSource::Wheel);
        event(unit, vec2(0.0, count), TouchPhase::Move, from)
    }

    fn fingers(phase: TouchPhase, delta: Vec2) -> Event {
        event(
            MouseWheelUnit::Point,
            delta,
            phase,
            MouseWheelSource::Trackpad,
        )
    }

    fn momentum(phase: TouchPhase, points: f32) -> Event {
        let delta = vec2(0.0, points);
        event(
            MouseWheelUnit::Point,
            delta,
            phase,
            MouseWheelSource::Momentum,
        )
    }

    #[test]
    fn one_notch_is_one_step_however_fast_it_was_turned() {
        let mut wheel = Wheel::default();
        // The system makes slow turns smaller and fast ones larger.
        for (at, count, step) in [
            (1.0, 1.0, 1),
            (1.5, 0.1, 1),
            (1.51, 7.5, 1),
            (1.52, 1.0, 1),
            (1.53, -0.1, -1),
            (1.53, -12.0, -1),
            (1.6, 0.0, 0),
        ] {
            assert_eq!(wheel.turn(&lines(count), at), step, "{at}");
        }
    }

    #[test]
    fn a_notch_told_in_points_is_one_step_too() {
        // Some mice do so, without saying when a movement begins.
        let mut wheel = Wheel::default();
        let (unit, from) = (MouseWheelUnit::Point, MouseWheelSource::Trackpad);
        for (at, points, step) in [(1.0, 14.0, 1), (1.1, 14.0, 1), (1.2, -14.0, -1)] {
            let notch = event(unit, vec2(0.0, points), TouchPhase::Move, from);
            assert_eq!(wheel.turn(&notch, at), step, "{at}");
        }
    }

    #[test]
    fn small_movements_add_up_and_start_again_when_they_turn() {
        let mut wheel = Wheel::default();
        let mut now = 1.0;
        let mut moved = |points: f32, count: usize| -> i32 {
            let mut steps = 0;
            for _ in 0..count {
                now += 0.02;
                let event = fingers(TouchPhase::Move, vec2(0.0, points));
                steps += wheel.turn(&event, now);
            }
            steps
        };
        assert_eq!(moved(3.0, 5), 0);
        assert_eq!(moved(-3.0, 9), 0, "nothing is left of the way up");
        assert_eq!(moved(3.0, 9), 0);
        assert_eq!(moved(3.0, 9), 1);
        // A second of it is a few steps, not all at once.
        let steps = moved(6.0, 50);
        assert!((2..=4).contains(&steps), "{steps}");
    }

    #[test]
    fn a_flick_is_one_step_and_its_momentum_none() {
        let mut wheel = Wheel::default();
        let mut steps = wheel.turn(&fingers(TouchPhase::Start, Vec2::ZERO), 1.0);
        for i in 1..8 {
            let now = 1.0 + 0.016 * f64::from(i);
            steps += wheel.turn(&fingers(TouchPhase::Move, vec2(1.0, 45.0)), now);
        }
        steps += wheel.turn(&fingers(TouchPhase::End, Vec2::ZERO), 1.13);
        assert_eq!(steps, 1);
        steps = wheel.turn(&momentum(TouchPhase::Start, 0.0), 1.14);
        for i in 0..60 {
            let now = 1.15 + 0.016 * f64::from(i);
            steps += wheel.turn(&momentum(TouchPhase::Move, 40.0), now);
        }
        steps += wheel.turn(&momentum(TouchPhase::End, 0.0), 2.2);
        assert_eq!(steps, 0);
        // The next flick counts from its beginning.
        wheel.turn(&fingers(TouchPhase::Start, Vec2::ZERO), 2.3);
        assert_eq!(
            wheel.turn(&fingers(TouchPhase::Move, vec2(0.0, 45.0)), 2.31),
            1
        );
    }

    #[test]
    fn moving_sideways_is_no_step() {
        let mut wheel = Wheel::default();
        wheel.turn(&fingers(TouchPhase::Start, Vec2::ZERO), 1.0);
        for i in 1..50 {
            let now = 1.0 + 0.02 * f64::from(i);
            let event = fingers(TouchPhase::Move, vec2(12.0, 5.0));
            assert_eq!(wheel.turn(&event, now), 0);
        }
    }
}
