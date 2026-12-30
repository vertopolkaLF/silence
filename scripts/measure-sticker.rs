//! Run via measure-sticker.py. Time CPU-side artwork only, with the outgoing layer warm.
#![allow(dead_code)]

#[path = "../src/gpui_overlay/motion.rs"]
mod motion;
#[path = "../src/overlay_icons.rs"]
mod overlay_icons;
use std::time::{Duration, Instant};

struct Look {
    label: String,
    icon_path: String,
    has_icon: bool,
    has_text: bool,
}

fn look(pair: &str, state: &str, label: &str) -> Look {
    Look {
        label: label.into(),
        icon_path: format!("cute-sticker/{pair}/{state}"),
        has_icon: true,
        has_text: true,
    }
}

macro_rules! version {
    ($name:ident) => {
        mod $name {
            use super::Look;
            thread_local! {
                pub static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
            }
            include!(concat!(
                "../target/sticker-bench/",
                stringify!($name),
                ".rs"
            ));

            pub fn bytes(look: &Look, width: f32) -> [Vec<u8>; 3] {
                let art = artwork(look, width);
                [art.paper.clone(), art.ink.clone(), art.fold.clone()]
            }

            pub fn draw(look: &Look, width: f32) {
                std::hint::black_box(artwork(look, width));
            }
        }
    };
}
version!(before);
version!(after);

fn verify() {
    let mut count = 0;
    let pairs = overlay_icons::featured_overlay_icon_pairs()
        .iter()
        .chain(overlay_icons::extra_overlay_icon_pairs());
    for pair in pairs {
        for state in ["muted", "live"] {
            for label in [
                "silence!",
                "on air!",
                "Microphone on",
                "Тише <&>\"'",
                "静かな音",
                "",
            ] {
                let mut layer = look(pair.id, state, label);
                for (icon, text) in [(true, true), (true, false), (false, true), (false, false)] {
                    layer.has_icon = icon;
                    layer.has_text = text;
                    for w in [
                        183.522, 118., 132., 132.1, 164., 169.274, 180., 276.368, 490., 165.,
                    ] {
                        let old = before::bytes(&layer, w);
                        let new = after::bytes(&layer, w);
                        assert!(
                            old == new,
                            "{} {state} {label:?} {icon} {text} {w}",
                            pair.id
                        );
                        count += 1;
                    }
                }
            }
        }
    }
    println!("{count} byte-identical sets of paper, ink and fold");
}

fn measure(
    fps: u32,
    from: f32,
    to: f32,
    draw: impl Fn(&Look, f32),
    clear: fn(),
    builds: impl Fn() -> usize,
) -> (usize, u128, u128) {
    let muted = look("fluent", "muted", "silence!");
    let live = look(
        "fluent",
        "live",
        if to > 200. {
            "Microphone on"
        } else {
            "on air!"
        },
    );
    let mut times = [0; 31];
    let mut total = 0;
    for time in &mut times {
        clear();
        let mut width = motion::Motion::new(from, 260);
        let start = Instant::now();
        width.retarget(to, start);
        draw(&muted, from);
        builds();
        let begin = Instant::now();
        for i in 0..=(fps * 260).div_ceil(1000) {
            let ms = 1000 * i / fps;
            let w = width.value(start + Duration::from_millis(ms.into()));
            if ms < 220 {
                draw(&muted, w);
            }
            draw(&live, w);
        }
        *time = begin.elapsed().as_micros();
        total += builds();
    }
    times.sort_unstable();
    (total / times.len(), times[15], times[29])
}

fn main() {
    verify();
    println!("fps width   before/after (builds, p50 us, p95 us)");
    for (fps, from, to) in [
        (60, 180., 180.),
        (60, 180., 164.),
        (60, 183.522, 183.522),
        (60, 183.522, 169.274),
        (144, 183.522, 169.274),
        (60, 183.522, 276.368),
    ] {
        let old = measure(fps, from, to, before::draw, before::clear_cache, || {
            before::BUILDS.with(|n| n.replace(0))
        });
        let new = measure(fps, from, to, after::draw, after::clear_cache, || {
            after::BUILDS.with(|n| n.replace(0))
        });
        println!("{fps} {from}..{to} {old:?} / {new:?}");
    }
}
