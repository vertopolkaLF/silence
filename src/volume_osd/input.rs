//! Mouse hit testing for the click-through window. Keep the hook's lock separate
//! from window placement, monitor queries and audio/session calls.
use super::{POINT, RECT, card_shown};
use crate::wheel_volume::WheelAccumulator;
use std::sync::Mutex;

/// All distances are physical pixels relative to the animated card.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum Controls {
    #[default]
    Dismiss,
    Track,
    Inline {
        speaker_x: f32,
    },
    Bar {
        strip: f32,
        left: f32,
        width: f32,
        gap: f32,
    },
    Dial,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Adjust {
    Set(u8),
    Step(i32),
    Mute,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    Hide,
    PlayPause,
    Volume(Option<String>, Adjust),
    Consumed,
}

#[derive(Clone, Copy)]
enum Slider {
    Bar { left: f32, width: f32 },
    Dial { x: f32, y: f32 },
}

impl Slider {
    fn percent(self, pt: POINT) -> u8 {
        let fraction = match self {
            Self::Bar { left, width } => (pt.x as f32 - left) / width.max(1.),
            Self::Dial { x, y } => {
                // The 57 ticks in meters::dial span -140..140 degrees from noon.
                let angle = (pt.x as f32 - x).atan2(y - pt.y as f32).to_degrees();
                (angle + 140.) / 280.
            }
        };
        (fraction.clamp(0., 1.) * 100.).round() as u8
    }
}

#[derive(Default)]
struct Input {
    bounds: RECT,
    controls: Controls,
    app: Option<String>,
    wheel: WheelAccumulator,
    // Freeze the scale on press so a resizing card cannot move the slider.
    drag: Option<(Slider, u8)>,
}

impl Input {
    fn update(&mut self, bounds: RECT, controls: Controls, app: Option<String>) {
        if self.app != app
            || std::mem::discriminant(&self.controls) != std::mem::discriminant(&controls)
        {
            self.drag = None;
            self.wheel = WheelAccumulator::new();
        }
        self.bounds = bounds;
        self.controls = controls;
        self.app = app;
    }

    fn contains(&self, pt: POINT) -> bool {
        let b = self.bounds;
        pt.x >= b.left && pt.x < b.right && pt.y >= b.top && pt.y < b.bottom
    }

    fn press(&mut self, pt: POINT, left_button: bool) -> Option<Action> {
        if !self.contains(pt) {
            return None;
        }
        if !left_button {
            return Some(Action::Hide);
        }
        let b = self.bounds;
        let x = (pt.x - b.left) as f32;
        let y = (pt.y - b.top) as f32;
        let slider = match self.controls {
            Controls::Dismiss => return Some(Action::Hide),
            Controls::Track => return Some(Action::PlayPause),
            Controls::Inline { speaker_x } if x < speaker_x => return Some(Action::PlayPause),
            Controls::Inline { .. } => None,
            Controls::Bar { strip, .. } if y < strip => return Some(Action::PlayPause),
            Controls::Bar {
                left, width, gap, ..
            } if x >= left - gap * 0.5 => {
                if x > left + width + gap * 0.5 {
                    return Some(Action::Consumed);
                }
                Some(Slider::Bar {
                    left: b.left as f32 + left,
                    width,
                })
            }
            Controls::Bar { .. } => None,
            Controls::Dial => {
                let cx = (b.right - b.left) as f32 * 0.5;
                let cy = (b.bottom - b.top) as f32 * 0.5;
                let (dx, dy) = (x - cx, y - cy);
                let on_ticks = dx.hypot(dy) >= cy * 0.60 && dx.atan2(-dy).to_degrees().abs() < 150.;
                on_ticks.then_some(Slider::Dial {
                    x: b.left as f32 + cx,
                    y: b.top as f32 + cy,
                })
            }
        };
        let adjust = if let Some(slider) = slider {
            let value = slider.percent(pt);
            self.drag = Some((slider, value));
            Adjust::Set(value)
        } else {
            Adjust::Mute
        };
        Some(Action::Volume(self.app.clone(), adjust))
    }

    fn drag_to(&mut self, pt: POINT) -> Option<Action> {
        let (slider, last) = self.drag.as_mut()?;
        let value = slider.percent(pt);
        // Crossing the gap under the dial must not jump from silent to full volume.
        if matches!(slider, Slider::Dial { .. }) && last.abs_diff(value) > 50 {
            return None;
        }
        if *last == value {
            return None;
        }
        *last = value;
        Some(Action::Volume(self.app.clone(), Adjust::Set(value)))
    }

    fn scroll(&mut self, pt: POINT, delta: i16) -> Option<Action> {
        if self.controls == Controls::Dismiss || !self.contains(pt) {
            return None;
        }
        let steps = self.wheel.feed(delta);
        Some(if steps == 0 {
            Action::Consumed
        } else {
            Action::Volume(self.app.clone(), Adjust::Step(steps))
        })
    }
}

static INPUT: Mutex<Option<Input>> = Mutex::new(None);

pub(super) fn publish(bounds: RECT, controls: Controls, app: Option<String>) {
    INPUT
        .lock()
        .unwrap()
        .get_or_insert_default()
        .update(bounds, controls, app);
}

pub(super) fn clear() {
    *INPUT.lock().unwrap() = None;
}

pub(crate) fn press(pt: POINT, left: bool) -> Option<Action> {
    if !card_shown() {
        return None;
    }
    INPUT.lock().unwrap().as_mut()?.press(pt, left)
}

pub(crate) fn scroll(pt: POINT, delta: i16) -> Option<Action> {
    if !card_shown() {
        return None;
    }
    INPUT.lock().unwrap().as_mut()?.scroll(pt, delta)
}

pub(crate) fn drag_to(pt: POINT, release: bool) -> Option<Action> {
    let mut guard = INPUT.lock().unwrap();
    let input = guard.as_mut()?;
    let action = input.drag_to(pt);
    if release {
        input.drag = None;
    }
    action
}

pub(crate) fn dragging() -> bool {
    INPUT
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|input| input.drag.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: RECT = RECT {
        left: -600,
        top: 100,
        right: -200,
        bottom: 300,
    };
    const BAR: Controls = Controls::Bar {
        strip: 108.,
        left: 80.,
        width: 240.,
        gap: 20.,
    };

    fn pt(x: i32, y: i32) -> POINT {
        POINT {
            x: CARD.left + x,
            y: CARD.top + y,
        }
    }

    #[test]
    fn passive_card_dismisses_and_leaves_scroll_and_shadow_alone() {
        let mut input = Input::default();
        input.update(CARD, Controls::Dismiss, None);
        assert_eq!(input.press(pt(0, 0), true), Some(Action::Hide));
        assert_eq!(input.press(pt(400, 100), true), None);
        assert_eq!(input.press(pt(20, 200), true), None);
        assert_eq!(input.scroll(pt(100, 50), 120), None);
    }

    #[test]
    fn combined_card_keeps_playback_mute_and_bar_separate() {
        let mut input = Input::default();
        input.update(CARD, BAR, None);
        assert_eq!(input.press(pt(200, 107), true), Some(Action::PlayPause));
        assert_eq!(
            input.press(pt(40, 108), true),
            Some(Action::Volume(None, Adjust::Mute))
        );
        assert_eq!(input.press(pt(200, 150), false), Some(Action::Hide));
        assert_eq!(
            input.press(pt(200, 150), true),
            Some(Action::Volume(None, Adjust::Set(50)))
        );
        assert_eq!(input.drag_to(pt(201, 150)), None);
        assert_eq!(
            input.drag_to(pt(500, 30)),
            Some(Action::Volume(None, Adjust::Set(100)))
        );
        assert_eq!(
            input.drag_to(pt(-50, 30)),
            Some(Action::Volume(None, Adjust::Set(0)))
        );
    }

    #[test]
    fn changing_apps_cancels_drag_and_resets_wheel_remainder() {
        let mut input = Input::default();
        input.update(CARD, BAR, Some("one".into()));
        let cursor = pt(200, 150);
        input.press(cursor, true);
        assert_eq!(input.scroll(cursor, 60), Some(Action::Consumed));
        input.update(CARD, BAR, Some("two".into()));
        assert_eq!(input.drag_to(pt(250, 150)), None);
        assert_eq!(input.scroll(cursor, 60), Some(Action::Consumed));
        assert_eq!(
            input.scroll(cursor, 60),
            Some(Action::Volume(Some("two".into()), Adjust::Step(1)))
        );
        input.press(cursor, true);
        input.update(CARD, Controls::Dismiss, None);
        assert_eq!(input.drag_to(pt(250, 150)), None);
    }

    #[test]
    fn compact_and_standalone_tracks_are_clickable_and_scrollable() {
        let mut input = Input::default();
        input.update(CARD, Controls::Inline { speaker_x: 300. }, None);
        assert_eq!(input.press(pt(299, 100), true), Some(Action::PlayPause));
        assert_eq!(
            input.press(pt(300, 100), true),
            Some(Action::Volume(None, Adjust::Mute))
        );
        input.update(CARD, Controls::Track, None);
        assert_eq!(input.press(pt(300, 100), true), Some(Action::PlayPause));
        assert_eq!(
            input.scroll(pt(300, 100), -120),
            Some(Action::Volume(None, Adjust::Step(-1)))
        );
    }

    #[test]
    fn dial_follows_the_tick_arc_with_mute_in_the_middle() {
        let mut input = Input::default();
        input.update(
            RECT {
                right: CARD.left + 200,
                ..CARD
            },
            Controls::Dial,
            None,
        );
        assert_eq!(
            input.press(pt(100, 100), true),
            Some(Action::Volume(None, Adjust::Mute))
        );
        assert_eq!(
            input.press(pt(100, 20), true),
            Some(Action::Volume(None, Adjust::Set(50)))
        );
        assert_eq!(
            input.drag_to(pt(49, 161)),
            Some(Action::Volume(None, Adjust::Set(0)))
        );
        assert_eq!(input.drag_to(pt(151, 161)), None);
        assert_eq!(
            input.press(pt(151, 161), true),
            Some(Action::Volume(None, Adjust::Set(100)))
        );
    }
}
