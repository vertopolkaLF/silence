//! The content area (`assets/styles/layout.css`): sliding tab panels, the
//! scroll container with a thin scrollbar, and active sub-section tracking.
use super::nav::{SettingsTab, SmoothScroll, TabSlideDirection};
use crate::settings_ui::{
    SettingsApp,
    anim::{self, Easing, Transition, cubic_bezier},
    sections,
};
use gpui::{
    AnyElement, BoxShadow, Context, InteractiveElement, IntoElement, ParentElement, Pixels,
    ScrollDelta, ScrollHandle, ScrollWheelEvent, Styled, Window, div, point, prelude::*, px,
};
use std::time::Instant;

/// Section blocks already include 28 px of leading space below the title bar.
const SCROLL_MARGIN_TOP: f32 = 14.;
const SMOOTH_SCROLL_MS: f32 = 450.;
/// One mouse-wheel notch glides instead of jumping.
const WHEEL_SCROLL_MS: f32 = 220.;
/// `easeOutCubic`: fast start, so rapid notches feel immediate.
const WHEEL_EASING: Easing = Easing::Bezier(0.33, 1., 0.68, 1.);
/// Width reserved by `scrollbar-gutter: stable` with a thin scrollbar.
const SCROLLBAR_GUTTER: f32 = 10.;

pub(crate) fn render(
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> impl IntoElement {
    let palette = app.palette;
    let sliding = app.nav.transition.is_some();
    let animating = app.nav.tick();
    if animating {
        window.request_animation_frame();
    }
    // A hotkey editor requested from another tab opens once Hotkeys has slid in.
    if app.nav.transition.is_none() && app.nav.displayed_tab == SettingsTab::Hotkeys {
        if let Some(request) = app.pending_hotkey_modal_after_nav.take() {
            app.hotkey_modal_request = Some(request);
        }
    }
    // The incoming page first records its section bounds after the slide.
    if !animating && app.nav.pending_section.is_some() {
        if !sliding && app.nav.scroll.bounds().size.height.as_f32() > 0. {
            if let Some(id) = app.nav.pending_section.take() {
                scroll_to_section(app, id, window, cx);
            }
        }
        window.request_animation_frame();
    }
    apply_smooth_scroll(app, window);
    track_active_section(app);

    let mut content = div()
        .id("content")
        .relative()
        .flex_1()
        .h_full()
        .min_w_0()
        .overflow_hidden()
        .bg(palette.content_bg.hsla())
        .rounded_tl(px(16.))
        .rounded_bl(px(16.))
        .shadow(vec![BoxShadow {
            color: palette.highlight_line.hsla(),
            offset: point(px(-1.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: false,
        }]);

    if let Some((transition, t)) = app.nav.progress() {
        // `--tab-transition-ease: cubic-bezier(1, 0.1, 0, 1)` over 300ms.
        let eased = cubic_bezier(1., 0.1, 0., 1., t);
        let width = window.viewport_size().width.as_f32() - 240.;
        let (out_x, in_x) = match transition.direction {
            TabSlideDirection::Left => (-eased, 1. - eased),
            TabSlideDirection::Right => (eased, eased - 1.),
        };
        let outgoing = app.nav.outgoing_scroll.clone();
        let incoming = app.nav.scroll.clone();
        content = content
            .child(panel(
                app,
                transition.from,
                &outgoing,
                false,
                out_x * width,
                window,
                cx,
            ))
            .child(panel(
                app,
                transition.to,
                &incoming,
                false,
                in_x * width,
                window,
                cx,
            ));
    } else {
        let scroll = app.nav.scroll.clone();
        let tab = app.nav.displayed_tab;
        content = content.child(panel(app, tab, &scroll, true, 0., window, cx));
    }
    content
}

fn panel(
    app: &mut SettingsApp,
    tab: SettingsTab,
    scroll: &ScrollHandle,
    resting: bool,
    offset_x: f32,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let palette = app.palette;
    let blocks = sections::render(app, tab, window, cx);
    let blocks = blocks
        .into_iter()
        .enumerate()
        .map(|(index, block)| {
            if tab.is_subpage_outline() {
                return block;
            }
            let Some(section) = tab.outline().get(index) else {
                return block;
            };
            let selected = app.nav.selected_section == Some(section.id);
            let opacity = anim::tween(
                window,
                cx,
                ("section-marker", tab.order() * 16 + index),
                selected as u8 as f32,
                Transition::new(180, Easing::Ease),
            );
            let (marker_top, marker_height) = if index == 0 {
                (10., 20.)
            } else if matches!(tab, SettingsTab::Sounds | SettingsTab::VolumeWheel)
                || (tab == SettingsTab::MicMuting && index != 1)
            {
                (29., 18.)
            } else if tab == SettingsTab::MicMuting {
                (37., 18.)
            } else {
                (38., 20.)
            };
            div()
                .relative()
                .flex_shrink_0()
                .w_full()
                .child(block)
                .child(
                    div()
                        .absolute()
                        .left(px(5.))
                        .top(px(marker_top))
                        .w(px(3.))
                        .h(px(marker_height))
                        .rounded_full()
                        .bg(palette.accent_text.opacity(opacity).hsla()),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();
    // The thumb fades in once the panel rests (`scrollbar-color` transition).
    let thumb_alpha = anim::tween(
        window,
        cx,
        ("scroll-thumb", tab.order()),
        resting as u8 as f32,
        Transition::new(200, Easing::Ease),
    );
    let thumb = scrollbar_thumb(scroll, window).map(|(top, height)| {
        div()
            .absolute()
            .right(px(2.))
            .top(px(top))
            .w(px(6.))
            .h(px(height))
            .rounded_full()
            .bg(palette.surface_color(5).opacity(thumb_alpha).hsla())
    });

    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(offset_x))
        .w_full()
        .child(
            div()
                .id(("content-scroll", tab.order()))
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .pr(px(SCROLLBAR_GUTTER))
                .child({
                    let page = div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .min_h_full()
                        .px(px(38.))
                        .py(px(44.))
                        .children(blocks);
                    if resting {
                        // On the page, not the scroll container: a child's
                        // listener runs before the container's own scrolling.
                        page.on_children_prepainted(|bounds, _, _| {
                            record_section_tops(bounds.iter().map(|b| b.origin.y).collect())
                        })
                        .on_scroll_wheel(cx.listener(on_wheel))
                        .into_any_element()
                    } else {
                        page.into_any_element()
                    }
                }),
        )
        .children(thumb)
        .into_any_element()
}

/// Thumb geometry for a vertical scroll container, or `None` without overflow.
fn scrollbar_thumb(scroll: &ScrollHandle, _window: &Window) -> Option<(f32, f32)> {
    let viewport = scroll.bounds().size.height.as_f32();
    let max = scroll.max_offset().y.as_f32();
    if viewport <= 0. || max <= 0.5 {
        return None;
    }
    let content = viewport + max;
    let height = (viewport * viewport / content).max(24.);
    let progress = (-scroll.offset().y.as_f32() / max).clamp(0., 1.);
    Some((progress * (viewport - height), height))
}

fn track_active_section(app: &mut SettingsApp) {
    if app.nav.transition.is_some()
        || app.nav.selected_section.is_some()
        || app.nav.displayed_tab.is_subpage_outline()
    {
        return;
    }
    let sections = app.nav.displayed_tab.sections();
    if sections.len() < 2 {
        return;
    }
    let scroll = &app.nav.scroll;
    let viewport = scroll.bounds().size.height.as_f32();
    let offset = -scroll.offset().y.as_f32();
    let activation = offset + viewport * 0.35;
    let tops = section_tops(scroll);
    let mut active = sections[0].id;
    for (section, top) in sections.iter().zip(tops) {
        if top <= activation {
            active = section.id;
        }
    }
    if offset < 1. {
        active = sections[0].id;
    } else if offset >= scroll.max_offset().y.as_f32() - 1. {
        active = sections.last().unwrap().id;
    }
    app.nav.active_section = active;
}

/// Content-relative tops of the section blocks inside the page column.
fn section_tops(scroll: &ScrollHandle) -> Vec<f32> {
    SECTION_TOPS
        .with(|tops| tops.borrow().clone())
        .into_iter()
        .map(|top| top - scroll.bounds().origin.y.as_f32() - scroll.offset().y.as_f32())
        .collect()
}

thread_local! {
    /// Window-space tops of the current page's section blocks, recorded during
    /// prepaint by [`crate::settings_ui::shell::content::record_section_tops`].
    static SECTION_TOPS: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn record_section_tops(tops: Vec<Pixels>) {
    SECTION_TOPS
        .with(|cell| *cell.borrow_mut() = tops.into_iter().map(|top| top.as_f32()).collect());
}

/// Sub-section click: smooth-scroll the section to the top of the viewport.
pub(crate) fn scroll_to_section(
    app: &mut SettingsApp,
    id: &'static str,
    _window: &mut Window,
    cx: &mut Context<SettingsApp>,
) {
    let sections = app.nav.displayed_tab.sections();
    let Some(index) = sections.iter().position(|section| section.id == id) else {
        return;
    };
    let scroll = &app.nav.scroll;
    let tops = section_tops(scroll);
    let Some(top) = tops.get(index).copied() else {
        return;
    };
    let max = scroll.max_offset().y.as_f32();
    let current = -scroll.offset().y.as_f32();
    // `max_offset` can be negative before the first layout; clamp would panic.
    let target = if index == 0 {
        0.
    } else {
        (top - SCROLL_MARGIN_TOP).clamp(0., max.max(0.))
    };
    // Several headings can share a clamped offset on short pages. Keep the
    // requested one selected until the user scrolls the page manually.
    app.nav.active_section = id;
    app.nav.selected_section = Some(id);
    app.nav.smooth_scroll = Some(SmoothScroll {
        from: current,
        to: target,
        started: Instant::now(),
        duration_ms: SMOOTH_SCROLL_MS,
        easing: Easing::EaseInOut,
    });
    // Not `window.request_animation_frame()`: outside render it has no current
    // view and panics. The re-render runs `apply_smooth_scroll`, which keeps
    // requesting frames until the scroll settles.
    cx.notify();
}

fn apply_smooth_scroll(app: &mut SettingsApp, window: &mut Window) {
    let Some(smooth) = app.nav.smooth_scroll else {
        return;
    };
    app.nav
        .scroll
        .set_offset(point(px(0.), px(-smooth.value())));
    if smooth.progress() >= 1. {
        app.nav.smooth_scroll = None;
    } else {
        window.request_animation_frame();
    }
}

/// Mouse wheel: glide to the new offset, adding notches to the running target.
/// Touchpads report pixel deltas that are already smooth; they scroll natively.
fn on_wheel(
    app: &mut SettingsApp,
    event: &ScrollWheelEvent,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) {
    app.nav.selected_section = None;
    if !matches!(event.delta, ScrollDelta::Lines(_)) {
        app.nav.smooth_scroll = None;
        return;
    }
    let delta = event.delta.pixel_delta(window.line_height()).y.as_f32();
    if delta == 0. {
        return;
    }
    cx.stop_propagation();
    let scroll = &app.nav.scroll;
    let max = scroll.max_offset().y.as_f32().max(0.);
    let current = -scroll.offset().y.as_f32();
    let base = match app.nav.smooth_scroll {
        Some(smooth) if smooth.progress() < 1. => smooth.to,
        _ => current,
    };
    let target = (base - delta).clamp(0., max);
    if (target - current).abs() < 0.5 {
        return;
    }
    app.nav.smooth_scroll = Some(SmoothScroll {
        from: current,
        to: target,
        started: Instant::now(),
        duration_ms: WHEEL_SCROLL_MS,
        easing: WHEEL_EASING,
    });
    cx.notify();
}
