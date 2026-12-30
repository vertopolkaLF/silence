//! Two monochrome SVG masks make a real die-cut outline, not a rounded card.
//! Outline text once with the bundled font so GPUI never depends on SVG fonts.
use super::theme::Look;
use gpui::{Transformation, div, point, prelude::*, px, radians, rgb, size, svg};
use resvg::usvg;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

const MIC_CENTER_X: f32 = 58.;
const CAPTION_OFFSET_X: f32 = 18.;
const CAPTION_BASELINE: f32 = 94.;

#[derive(Clone, PartialEq)]
struct Key {
    label: String,
    muted: bool,
    icon_pair: String,
    icon: bool,
    text: bool,
}

#[cfg_attr(test, derive(Debug, PartialEq))]
struct Artwork {
    paper: Vec<u8>,
    ink: Vec<u8>,
    fold: Vec<u8>,
}

struct CachedArtwork {
    key: Key,
    width: u32,
    art: Rc<Artwork>,
}

thread_local! {
    // One entry per crossfade layer, even while the width animates.
    static ART: RefCell<VecDeque<CachedArtwork>> = const { RefCell::new(VecDeque::new()) };
}

pub(super) fn clear_cache() {
    ART.with(|cache| cache.borrow_mut().clear());
}

fn options(text: bool) -> usvg::Options<'static> {
    let mut options = usvg::Options::default();
    if text {
        options
            .fontdb_mut()
            .load_font_data(include_bytes!("../../assets/fonts/overlay/Nunito.ttf").to_vec());
    }
    options
}

fn artwork(look: &Look, logical_width: f32) -> Rc<Artwork> {
    let key = Key {
        label: look.label.to_string(),
        muted: look.icon_path.ends_with("muted"),
        icon_pair: look
            .icon_path
            .strip_prefix("cute-sticker/")
            .and_then(|path| path.split_once('/'))
            .map_or("lucide", |(pair, _)| pair)
            .to_string(),
        icon: look.has_icon,
        text: look.has_text,
    };
    cached_artwork(key, logical_width.ceil() as u32)
}

fn cached_artwork(key: Key, width: u32) -> Rc<Artwork> {
    ART.with(|cache| {
        let mut cache = cache.borrow_mut();
        // Only the combined layout has a fixed origin. Single elements are centered.
        let cached = cache
            .iter_mut()
            .find(|entry| entry.key == key && (entry.width == width || (key.icon && key.text)));
        if let Some(entry) = cached {
            if entry.width == width {
                return entry.art.clone();
            }
            let art = entry
                .resized(width)
                .unwrap_or_else(|| build_artwork(&key, width));
            entry.width = width;
            entry.art = Rc::new(art);
            return entry.art.clone();
        }
        let art = Rc::new(build_artwork(&key, width));
        if cache.len() == 2 {
            cache.pop_front();
        }
        cache.push_back(CachedArtwork {
            key,
            width,
            art: art.clone(),
        });
        art
    })
}

fn build_artwork(key: &Key, width: u32) -> Artwork {
    // Share the font database between masks, then release it with the usvg trees.
    let options = options(key.text);
    Artwork {
        paper: mask(key, width, true, &options),
        ink: mask(key, width, false, &options),
        fold: fold(key, width),
    }
}

fn mask_height(width: f32) -> f32 {
    146. + (width - 132.).max(0.) * 0.18
}

impl CachedArtwork {
    fn resized(&self, width: u32) -> Option<Artwork> {
        if width == 0 {
            return None;
        }
        // usvg emits an identity viewport without a viewBox. Validate the entire
        // opening tag on both masks so parse errors or writer changes rebuild safely.
        let root = |width: f32| {
            let height = mask_height(width);
            format!(r#"<svg width="{width}" height="{height}" xmlns="http://www.w3.org/2000/svg">"#)
        };
        let old = root(self.width as f32);
        let new = root(width as f32);
        let resize = |svg: &[u8]| {
            let paths = svg.strip_prefix(old.as_bytes())?;
            Some([new.as_bytes(), paths].concat())
        };
        Some(Artwork {
            paper: resize(&self.art.paper)?,
            ink: resize(&self.art.ink)?,
            fold: fold(&self.key, width),
        })
    }
}

fn fold(key: &Key, width: u32) -> Vec<u8> {
    let width = width as f32;
    let height = mask_height(width);
    let y = if key.text && key.icon {
        CAPTION_BASELINE - (width - 90.).max(0.) * 0.14
    } else if key.text {
        112.
    } else {
        84.
    };
    let x = if key.text && key.icon {
        width - 14.
    } else {
        width / 2.
            + if key.text {
                (width / 2. - 18.).min(52.)
            } else {
                29.
            }
    };
    format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {width} {height}'><g transform='translate({} {})'><path d='M2 29 Q9 6 29 2 Q30 18 2 29Z' fill='black'/></g></svg>", x - 20., y - 28.).into_bytes()
}

fn mask(key: &Key, width: u32, paper: bool, options: &usvg::Options<'_>) -> Vec<u8> {
    let width = width as f32;
    // Caption origin is fixed relative to the mic, independent of label width.
    let center = if key.icon && key.text {
        MIC_CENTER_X
    } else {
        width / 2.
    };
    let stroke = if paper { 5.6 } else { 2.6 };
    let mut body = String::new();
    if key.icon {
        let icon = crate::overlay_icons::overlay_icon_svg(&key.icon_pair, key.muted);
        let root = icon.split_once('>').unwrap().0;
        let view_box = root
            .split_once("viewBox=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let view_width = view_box
            .split_whitespace()
            .nth(2)
            .and_then(|width| width.parse::<f32>().ok())
            .unwrap_or(24.);
        let stroke_width = stroke * view_width / 24.;
        let inner = icon
            .split_once('>')
            .unwrap()
            .1
            .rsplit_once("</svg>")
            .unwrap()
            .0
            .replace("currentColor", "#000");
        // Normalize every Iconify viewBox (including Phosphor's 256-unit grid)
        // and give filled and outlined icons the same paper cut-edge treatment.
        let mut normalized = String::new();
        let mut remaining = inner.as_str();
        while let Some((before, after)) = remaining.split_once("stroke-width=\"") {
            normalized.push_str(before);
            let Some((_, rest)) = after.split_once('"') else {
                break;
            };
            remaining = rest;
        }
        normalized.push_str(remaining);
        let inner = format!(
            "<svg width='24' height='24' viewBox='{view_box}' overflow='visible'><g stroke='#000' stroke-width='{stroke_width}' stroke-linejoin='round'>{normalized}</g></svg>"
        );
        let top = if key.text { 4. } else { 18. };
        body.push_str(&format!(
            "<g transform=\"translate({} {top}) scale(3.5)\">{inner}</g>",
            center - 42.
        ));
        // Little stars share the white cut edge, like the visual reference.
        for (x, y, s) in [(center + 48., 23., 5.), (center - 48., 69., 3.)] {
            let outline = if paper { 7. } else { 0. };
            body.push_str(&format!("<path d=\"M{x} {} Q{} {} {} {y} Q{} {} {x} {} Q{} {} {} {y} Q{} {} {x} {}Z\" fill=\"#000\" stroke=\"#000\" stroke-width=\"{outline}\" stroke-linejoin=\"round\"/>",
                y-s, x+s*0.25, y-s*0.25, x+s, x+s*0.25, y+s*0.25, y+s,
                x-s*0.25, y+s*0.25, x-s, x-s*0.25, y-s*0.25, y-s));
        }
    }
    if key.text {
        let label = key
            .label
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;");
        let center = center + if key.icon { CAPTION_OFFSET_X } else { 0. };
        let baseline = if key.icon { CAPTION_BASELINE } else { 78. };
        let anchor = if key.icon { "start" } else { "middle" };
        let outline = if paper { 10. } else { 0. };
        body.push_str(&format!("<text x=\"{center}\" y=\"{baseline}\" text-anchor=\"{anchor}\" font-family=\"Nunito\" font-weight=\"900\" font-size=\"26\" fill=\"#000\" stroke=\"#000\" stroke-width=\"{outline}\" stroke-linejoin=\"round\" paint-order=\"stroke fill\" transform=\"rotate(-8 {center} {baseline})\">{label}</text>"));
    }
    let height = mask_height(width);
    let source = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">{body}</svg>"
    );
    // GPUI's SVG masks contain paths only. usvg shapes and converts our text first.
    match usvg::Tree::from_str(&source, options) {
        Ok(tree) => tree.to_string(&usvg::WriteOptions::default()).into_bytes(),
        Err(error) => {
            eprintln!("Cute Sticker artwork: {error}");
            source.into_bytes()
        }
    }
}

pub(super) fn render(
    look: &Look,
    width: f32,
    height: f32,
    scale: f32,
    lift: f32,
    weight: f32,
) -> gpui::Div {
    let art = artwork(look, width / scale);
    // Stay opaque while the adhesive releases; fade only once the sticker is lifted.
    let opacity = (1. - ((lift - 0.72) / 0.28).clamp(0., 1.)) * weight;
    let transform = Transformation::rotate(radians(-0.26 * lift))
        .with_scaling(size(1. + 0.06 * lift, 1. - 0.30 * lift))
        .with_translation(point(px(9. * scale * lift), px(-22. * scale * lift)));
    let mut sticker = div()
        .absolute()
        .top_0()
        .left_0()
        .w(px(width))
        .h(px(height))
        .opacity(opacity);
    // The shadow separates and softens as the paper lifts off the surface.
    for spread in [0., 1.5, 3.] {
        sticker = sticker.child(
            svg()
                .data(&art.paper)
                .absolute()
                .size_full()
                .text_color(super::color_alpha(0x68475a, 0.10 - spread * 0.016))
                .with_transformation(transform.with_translation(point(
                    px((2. + 9. * lift + spread) * scale),
                    px((3. + 12. * lift + spread) * scale),
                ))),
        );
    }
    sticker = sticker
        .child(
            svg()
                .data(&art.paper)
                .absolute()
                .size_full()
                .text_color(rgb(0xffffff))
                .with_transformation(transform),
        )
        .child(
            svg()
                .data(&art.ink)
                .absolute()
                .size_full()
                .text_color(rgb(look.icon))
                .with_transformation(transform),
        );
    if lift > 0.001 {
        // A rolled-back paper corner follows the lower-right edge of the lettering.
        sticker = sticker.child(
            svg()
                .data(&art.fold)
                .absolute()
                .size_full()
                .opacity(lift)
                .text_color(rgb(0xfff0e1))
                .with_transformation(transform),
        );
    }
    sticker
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(label: &str) -> Key {
        Key {
            label: label.into(),
            muted: false,
            icon_pair: "fluent".into(),
            icon: true,
            text: true,
        }
    }

    #[test]
    fn resized_masks_match_fresh_outlines_for_every_icon() {
        let pairs = crate::overlay_icons::featured_overlay_icon_pairs()
            .iter()
            .chain(crate::overlay_icons::extra_overlay_icon_pairs());
        for pair in pairs {
            for muted in [false, true] {
                let key = Key {
                    muted,
                    icon_pair: pair.id.into(),
                    ..key("Тише <&> \"'!")
                };
                let entry = CachedArtwork {
                    art: Rc::new(build_artwork(&key, 184)),
                    key,
                    width: 184,
                };
                for width in [118, 132, 165, 276] {
                    assert_eq!(
                        entry.resized(width).unwrap(),
                        build_artwork(&entry.key, width),
                        "{} muted={muted} width={width}",
                        pair.id
                    );
                }
            }
        }
    }

    #[test]
    fn centered_layouts_follow_width() {
        clear_cache();
        for (icon, text) in [(false, true), (true, false), (false, false)] {
            let key = Key {
                icon,
                text,
                ..key("on air!")
            };
            cached_artwork(key.clone(), 180);
            assert_eq!(*cached_artwork(key.clone(), 164), build_artwork(&key, 164));
        }
    }

    #[test]
    fn invalid_size_or_unexpected_svg_falls_back_to_full_build() {
        clear_cache();
        let key = key("silence!");
        cached_artwork(key.clone(), 180);
        ART.with(|cache| {
            let mut cache = cache.borrow_mut();
            let entry = &mut cache[0];
            assert!(entry.resized(0).is_none());
            Rc::get_mut(&mut entry.art).unwrap().ink = b"<svg/>".to_vec();
            assert!(entry.resized(164).is_none());
        });
        assert_eq!(*cached_artwork(key.clone(), 164), build_artwork(&key, 164));
    }

    #[test]
    fn two_layers_survive_resizing_and_clear_releases_both() {
        clear_cache();
        let muted = Key {
            muted: true,
            ..key("silence!")
        };
        let live = key("on air!");
        for width in [180, 170, 164, 180] {
            let a = cached_artwork(muted.clone(), width);
            let b = cached_artwork(live.clone(), width);
            assert!(Rc::ptr_eq(&a, &cached_artwork(muted.clone(), width)));
            assert!(Rc::ptr_eq(&b, &cached_artwork(live.clone(), width)));
        }
        let last = cached_artwork(live, 180);
        cached_artwork(key("custom"), 200);
        ART.with(|cache| assert_eq!(cache.borrow().len(), 2));
        assert_eq!(Rc::strong_count(&last), 2);
        clear_cache();
        ART.with(|cache| assert!(cache.borrow().is_empty()));
        assert_eq!(Rc::strong_count(&last), 1);
    }
}
