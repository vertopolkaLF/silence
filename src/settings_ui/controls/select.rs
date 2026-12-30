//! Floating select from `controls.rs` and `.ui-select-*` in `controls.css`.
use super::{
    SettingsApp, anim, hover_tween,
    text_input::{TextInputEvent, TextInputOptions, text_input},
    track_pointer,
};
use crate::settings_ui::{
    assets::icon,
    color::{TRANSPARENT, lerp},
    style::palette,
    theme::Tint,
};
use gpui::{prelude::*, *};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

type Callback = Rc<dyn Fn(&mut SettingsApp, SharedString, &mut Window, &mut Context<SettingsApp>)>;
type OptionBuilder = Rc<dyn Fn(&SettingsApp, Option<&str>) -> Vec<SelectOption>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectOption {
    pub value: SharedString,
    pub label: SharedString,
    pub group_label: Option<SharedString>,
    pub value_font: Option<SharedString>,
    pub detail: Option<SharedString>,
    /// Embedded asset names without `icons/` and `.svg`.
    pub icon: Option<SharedString>,
    pub end_icon: Option<SharedString>,
}

impl SelectOption {
    pub fn new(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            group_label: None,
            value_font: None,
            detail: None,
            icon: None,
            end_icon: None,
        }
    }
    pub fn group(mut self, value: impl Into<SharedString>) -> Self {
        self.group_label = Some(value.into());
        self
    }
    pub fn detail(mut self, value: impl Into<SharedString>) -> Self {
        self.detail = Some(value.into());
        self
    }
    pub fn icon(mut self, value: impl Into<SharedString>) -> Self {
        self.icon = Some(value.into());
        self
    }
    pub fn end_icon(mut self, value: impl Into<SharedString>) -> Self {
        self.end_icon = Some(value.into());
        self
    }
}

#[derive(Clone)]
pub(crate) struct SelectOptions {
    pub options: Rc<Vec<SelectOption>>,
    pub option_builder: Option<OptionBuilder>,
    pub searchable: bool,
    pub disabled: bool,
    pub show_current_detail: bool,
    /// Some sections override the original 44px minimum with a 48px trigger.
    pub trigger_height: Option<f32>,
    pub on_option_action: Option<Callback>,
    /// Applies a hovered (or arrow-key highlighted) option without choosing
    /// it. Closing the menu without a choice calls it again with the value
    /// that was set before the menu opened.
    pub on_preview: Option<Callback>,
    /// Card-row form: this label on the left with the current option's detail
    /// under it, the value on the right, no surface of its own.
    pub row_label: Option<SharedString>,
}

impl SelectOptions {
    pub fn new(options: Vec<SelectOption>) -> Self {
        Self::shared(Rc::new(options))
    }
    pub fn shared(options: Rc<Vec<SelectOption>>) -> Self {
        Self {
            options,
            option_builder: None,
            searchable: false,
            disabled: false,
            show_current_detail: true,
            trigger_height: None,
            on_option_action: None,
            on_preview: None,
            row_label: None,
        }
    }
    /// Build just the trigger (including its fallback) for Some(value), or
    /// the entire list for None, including during the closing animation.
    pub fn lazy(build: impl Fn(&SettingsApp, Option<&str>) -> Vec<SelectOption> + 'static) -> Self {
        Self {
            option_builder: Some(Rc::new(build)),
            ..Self::new(Vec::new())
        }
    }
    pub fn row(mut self, label: impl Into<SharedString>) -> Self {
        self.row_label = Some(label.into());
        self
    }
    pub fn on_preview(
        mut self,
        callback: impl Fn(&mut SettingsApp, SharedString, &mut Window, &mut Context<SettingsApp>)
        + 'static,
    ) -> Self {
        self.on_preview = Some(Rc::new(callback));
        self
    }
    pub fn on_option_action(
        mut self,
        callback: impl Fn(&mut SettingsApp, SharedString, &mut Window, &mut Context<SettingsApp>)
        + 'static,
    ) -> Self {
        self.on_option_action = Some(Rc::new(callback));
        self
    }
}

struct State {
    bounds: Option<Bounds<Pixels>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    query: SharedString,
    highlighted: usize,
    // An arrow or search edit already positioned the cursor before the open render.
    highlighted_early: bool,
    highlighted_child: usize,
    center_pending: bool,
    open: bool,
    closing: Option<Instant>,
    menu_height: Option<f32>,
    current: Option<SelectOption>,
    previous: Option<SelectOption>,
    swapped: Option<Instant>,
    scroll_top: bool,
    scroll_bottom: bool,
    /// The chosen value from before the first preview of this opening.
    preview_origin: Option<SharedString>,
    /// Last value handed to `on_preview`.
    previewed: Option<SharedString>,
}

/// Shows `target` through `on_preview`, remembering what to restore.
fn preview(
    app: &mut SettingsApp,
    state: &Entity<State>,
    chosen: &SharedString,
    target: SharedString,
    callback: Option<&Callback>,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) {
    let Some(callback) = callback else {
        return;
    };
    let changed = state.update(cx, |s, _| {
        if s.preview_origin.is_none() {
            s.preview_origin = Some(chosen.clone());
        }
        let current = s.previewed.as_ref().or(s.preview_origin.as_ref());
        if current == Some(&target) {
            return false;
        }
        s.previewed = Some(target.clone());
        true
    });
    if changed {
        callback(app, target, window, cx);
    }
}

/// A choice is about to be applied: nothing to restore.
fn keep_preview(state: &Entity<State>, cx: &mut Context<SettingsApp>) {
    state.update(cx, |s, _| {
        s.preview_origin = None;
        s.previewed = None;
    });
}

/// Closes the menu. A preview still on screen goes back to the value that
/// was chosen before the menu opened.
fn close(
    app: &mut SettingsApp,
    state: &Entity<State>,
    id: &SharedString,
    preview: Option<&Callback>,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) {
    if app.open_select.as_ref() == Some(id) {
        app.open_select = None;
    }
    let restore = state.update(cx, |s, _| {
        let origin = s.preview_origin.take();
        let previewed = s.previewed.take();
        origin.filter(|origin| previewed.as_ref().is_some_and(|shown| shown != origin))
    });
    if let (Some(origin), Some(preview)) = (restore, preview) {
        preview(app, origin, window, cx);
    }
    state.update(cx, |state, cx| {
        state.query = "".into();
        state.highlighted = 0;
        cx.notify();
    });
    // Restore keyboard ownership to the trigger before unmounting the search entity.
    let focus = state.read(cx).focus.clone();
    focus.focus(window, cx);
    cx.notify();
}

fn option_copy(
    option: &SelectOption,
    detail: bool,
    current: bool,
    dense: bool,
    ink: crate::settings_ui::color::Oklch,
    p: crate::settings_ui::theme::Palette,
) -> Div {
    div()
        .min_w_0()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .min_w_0()
                .text_size(px(if current || dense { 14. } else { 16. }))
                .font_weight(FontWeight(if current {
                    560.
                } else if dense {
                    500.
                } else {
                    400.
                }))
                .line_height(relative(1.18))
                .text_color(ink.hsla())
                .when(!current, |this| this.line_clamp(2))
                .when(!detail || option.detail.is_none(), |this| {
                    this.relative().top(px(-1.))
                })
                .child(option.label.clone()),
        )
        .when(detail, |this| {
            this.when_some(option.detail.clone(), |this, detail| {
                this.child(
                    div()
                        .text_size(px(12.))
                        .line_height(relative(1.2))
                        .text_color(p.muted.hsla())
                        .text_ellipsis()
                        .child(detail),
                )
            })
        })
}

fn show_menu(open: bool, was_open: bool, closing: Option<Duration>) -> bool {
    // On the first closing frame the timestamp hasn't been set yet.
    open || was_open || closing.is_some_and(|elapsed| elapsed < Duration::from_millis(220))
}

fn selected_index(options: &[SelectOption], value: &SharedString) -> usize {
    options.iter().position(|o| &o.value == value).unwrap_or(0)
}

fn filter_options(options: &Rc<Vec<SelectOption>>, query: &str) -> Rc<Vec<SelectOption>> {
    let query = query.trim();
    if query.is_empty() {
        return Rc::clone(options);
    }
    let needle = query.to_lowercase();
    let matches = options
        .iter()
        .filter(|o| {
            o.label.to_lowercase().contains(&needle)
                || o.value.to_lowercase().contains(&needle)
                || o.detail
                    .as_ref()
                    .is_some_and(|d| d.to_lowercase().contains(&needle))
        })
        .cloned()
        .collect();
    Rc::new(matches)
}

fn pending_options(
    items: &Rc<Vec<SelectOption>>,
    value: &SharedString,
    query: &str,
    highlighted_early: bool,
    highlighted: &mut usize,
) -> Rc<Vec<SelectOption>> {
    if !highlighted_early {
        *highlighted = selected_index(items, value);
    }
    filter_options(items, query)
}

#[cfg(test)]
mod menu_tests {
    use super::{
        Duration, Rc, SelectOption, filter_options, pending_options, selected_index, show_menu,
    };

    #[test]
    fn blank_search_shares_options_and_search_preserves_order_and_metadata() {
        let items = Rc::new(vec![
            SelectOption::new("a", "Résumé").group("Group"),
            SelectOption::new("b", "Other"),
            SelectOption::new("résumé", "Third").icon("check-mark"),
            SelectOption::new("d", "Fourth").detail("My résumé"),
        ]);
        for query in ["", " \t "] {
            assert!(Rc::ptr_eq(&items, &filter_options(&items, query)));
        }
        let found = filter_options(&items, " RÉSUMÉ ");
        assert_eq!(
            found.as_slice(),
            &[items[0].clone(), items[2].clone(), items[3].clone()]
        );
        assert_eq!(items.len(), 4);
    }

    #[test]
    fn early_keys_use_full_selection_then_keep_navigation_and_search() {
        let items = Rc::new(vec![
            SelectOption::new("a", "First"),
            SelectOption::new("b", "Second"),
            SelectOption::new("c", "Last"),
        ]);
        let current = "c".into();
        let mut index = 0;
        let full = pending_options(&items, &current, "", false, &mut index);
        assert!(Rc::ptr_eq(&full, &items));
        assert_eq!(full[index].value, current);
        for moved in [0, 1] {
            index = moved;
            let menu = pending_options(&items, &current, "", true, &mut index);
            assert_eq!(menu[index], items[moved]);
        }
        index = 0;
        let found = pending_options(&items, &current, " SECOND ", true, &mut index);
        assert_eq!(found[index], items[1]);
        assert!(pending_options(&items, &current, "absent", true, &mut index).is_empty());
    }

    #[test]
    fn menu_needs_all_options_until_closing_finishes() {
        assert!(!show_menu(false, false, None));
        assert!(show_menu(true, false, None));
        assert!(show_menu(true, true, None));
        assert!(show_menu(false, true, None));
        assert!(show_menu(false, false, Some(Duration::from_millis(219))));
        assert!(!show_menu(false, false, Some(Duration::from_millis(220))));
        assert!(show_menu(true, false, Some(Duration::from_millis(220))));
    }

    #[test]
    fn opening_uses_the_first_matching_index_in_the_full_menu() {
        let items = [
            SelectOption::new("a", "First"),
            SelectOption::new("b", "Second"),
            SelectOption::new("b", "Duplicate"),
            SelectOption::new("c", "Last"),
        ];
        assert_eq!(selected_index(&items, &"c".into()), 3);
        assert_eq!(selected_index(&items, &"b".into()), 1);
        assert_eq!(selected_index(&items, &"missing".into()), 0);
        assert_eq!(selected_index(&[], &"missing".into()), 0);
    }
}

/// Select with a portal menu, native search and independent option actions.
/// `app` supplies the window-wide `open_select` arbitration; ids are SharedStrings.
/// Icon names are asset names, rather than the original CSS classes.
/// ```ignore
/// select("sound", selected, SelectOptions::new(vec![
///     SelectOption::new("bell", "Bell").group("Built in").icon("bell-linear").end_icon("play-bold"),
/// ]).on_option_action(|app, value, _, cx| { /* preview without selecting */ }),
/// app, window, cx, |app, value, _, cx| { /* apply immediately */ })
/// ```
pub(crate) fn select(
    id: impl Into<SharedString>,
    value: impl Into<SharedString>,
    mut options: SelectOptions,
    app: &mut SettingsApp,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
    on_change: impl Fn(&mut SettingsApp, SharedString, &mut Window, &mut Context<SettingsApp>) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let value = value.into();
    let p = palette(cx);
    if options.disabled && app.open_select.as_ref() == Some(&id) {
        app.open_select = None;
    }
    let open = !options.disabled && app.open_select.as_ref() == Some(&id);
    let state = window.use_keyed_state(
        (ElementId::from(id.clone()), "select-state"),
        cx,
        |_, cx| State {
            bounds: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            query: "".into(),
            highlighted: 0,
            highlighted_early: false,
            highlighted_child: 0,
            center_pending: true,
            open: false,
            closing: None,
            menu_height: None,
            current: None,
            previous: None,
            swapped: None,
            scroll_top: false,
            scroll_bottom: false,
            preview_origin: None,
            previewed: None,
        },
    );
    // While a preview is applied the config holds the hovered value; the
    // trigger and the selected row keep showing the real choice.
    let previous = state.read(cx);
    let value = previous.preview_origin.clone().unwrap_or(value);
    let show_menu = show_menu(open, previous.open, previous.closing.map(|t| t.elapsed()));
    let trigger_only = !show_menu;
    if let Some(build) = &options.option_builder {
        options.options = Rc::new(build(app, trigger_only.then_some(value.as_ref())));
    }
    let selected = selected_index(&options.options, &value);
    let current = options.options.get(selected).cloned();
    state.update(cx, |s, _| {
        if s.open != open {
            s.open = open;
            if open {
                if !s.highlighted_early {
                    s.highlighted = selected;
                }
                s.closing = None;
                s.menu_height = None;
                s.center_pending = true;
            } else {
                s.closing = Some(Instant::now());
                s.query = "".into();
            }
        }
        if s.current.as_ref().map(|o| &o.value) != current.as_ref().map(|o| &o.value) {
            s.previous = s.current.take();
            s.swapped = s.previous.as_ref().map(|_| Instant::now());
        }
        s.current = current.clone();
    });
    let visibility = anim::tween(
        window,
        cx,
        (ElementId::from(id.clone()), "menu-open"),
        open as u8 as f32,
        anim::UI,
    );
    let callback: Callback = Rc::new(on_change);
    let preview_callback = options.on_preview.clone();
    let query = state.read(cx).query.clone();
    let filtered = filter_options(&options.options, &query);
    let highlighted = state
        .read(cx)
        .highlighted
        .min(filtered.len().saturating_sub(1));
    let search_state = state.clone();
    let search_id = id.clone();
    let search_callback = callback.clone();
    // The trigger and the search field may both receive keys before the
    // first open render. Resolve the full selection once across both paths.
    let pending_builder = options.option_builder.take().filter(|_| trigger_only);
    let rendered = Rc::clone(&filtered);
    let pending_menu = std::cell::OnceCell::new();
    let pending_state = state.clone();
    let pending_value = value.clone();
    let key_options = Rc::new(move |app: &SettingsApp, cx: &mut Context<SettingsApp>| {
        let Some(build) = &pending_builder else {
            return rendered.clone();
        };
        let items = pending_menu.get_or_init(|| Rc::new(build(app, None)));
        pending_state.update(cx, |s, _| {
            pending_options(
                items,
                &pending_value,
                &s.query,
                s.highlighted_early,
                &mut s.highlighted,
            )
        })
    });
    let search_options = key_options.clone();
    let search_preview = preview_callback.clone();
    let search_value = value.clone();
    let search = text_input(
        (ElementId::from(id.clone()), "search"),
        query,
        TextInputOptions {
            placeholder: current
                .as_ref()
                .map(|o| o.label.clone())
                .unwrap_or_else(|| "Search".into()),
            ..Default::default()
        },
        window,
        cx,
        move |app, event, window, cx| match event {
            TextInputEvent::Change(query) => {
                search_state.update(cx, |s, cx| {
                    s.query = query;
                    s.highlighted = 0;
                    s.highlighted_early = !s.open;
                    s.center_pending = true;
                    cx.notify();
                });
                cx.notify();
            }
            TextInputEvent::Down | TextInputEvent::Up => {
                let search_filtered = search_options(app, cx);
                if search_filtered.is_empty() {
                    return;
                }
                let down = matches!(event, TextInputEvent::Down);
                let highlighted = search_state.update(cx, |s, cx| {
                    s.highlighted_early = !s.open;
                    s.highlighted = if down {
                        (s.highlighted + 1) % search_filtered.len()
                    } else {
                        (s.highlighted + search_filtered.len() - 1) % search_filtered.len()
                    };
                    s.center_pending = true;
                    cx.notify();
                    s.highlighted
                });
                preview(
                    app,
                    &search_state,
                    &search_value,
                    search_filtered[highlighted].value.clone(),
                    search_preview.as_ref(),
                    window,
                    cx,
                );
                cx.notify();
            }
            TextInputEvent::Enter(_) => {
                let search_filtered = search_options(app, cx);
                if let Some(option) = search_filtered.get(
                    search_state
                        .read(cx)
                        .highlighted
                        .min(search_filtered.len().saturating_sub(1)),
                ) {
                    keep_preview(&search_state, cx);
                    close(app, &search_state, &search_id, None, window, cx);
                    search_callback(app, option.value.clone(), window, cx);
                }
            }
            TextInputEvent::Escape => close(
                app,
                &search_state,
                &search_id,
                search_preview.as_ref(),
                window,
                cx,
            ),
            _ => {}
        },
    );
    let (pointer, hover, press) = hover_tween(id.clone(), window, cx);
    let press = if options.disabled { 0. } else { press };
    let row = options.row_label.is_some();
    let mut trigger = div()
        .id((ElementId::from(id.clone()), "trigger"))
        .relative()
        .w_full()
        .min_h(px(44.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .map(|this| {
            if row {
                this.min_h(px(58.))
                    .py(px(11.))
                    .pl(px(18.))
                    .pr(px(16.))
                    .rounded(px(14.))
                    .when(!options.disabled && (hover > 0. || press > 0.), |el| {
                        el.child(super::row_highlight(p, hover, press))
                    })
            } else {
                let lit = if options.disabled { 0. } else { hover.max(visibility) };
                this.top(px(1. * press))
                    .py(px(10.))
                    .border_1()
                    .border_color(TRANSPARENT.hsla())
                    .pl(px(14.))
                    .pr(px(12.))
                    .rounded(px(12.))
                    .bg(lerp(lerp(p.surface_2, p.surface_3, lit), p.surface_2, press * 0.5).hsla())
            }
        })
        .text_color(p.text.hsla())
        .track_focus(&state.read(cx).focus.clone().tab_stop(!options.disabled))
        .focus_visible(move |style| super::focus_outline(style, p.focus.hsla()))
        .when_some(options.trigger_height, |this, height| {
            this.h(px(height)).min_h(px(height))
        })
        .when(options.disabled, |this| this.cursor_not_allowed())
        .when(!options.disabled && !row, |this| {
            this.shadow(vec![
                BoxShadow {
                    color: p.highlight_line.opacity(visibility).hsla(),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(0.),
                    spread_radius: px(0.),
                    inset: true,
                },
                BoxShadow {
                    color: p.accent.opacity(0.2 * visibility).hsla(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: false,
                },
                BoxShadow {
                    color: p.shadow_faint.opacity(visibility).hsla(),
                    offset: point(px(0.), px(8.)),
                    blur_radius: px(18.),
                    spread_radius: px(0.),
                    inset: false,
                },
            ])
        });
    if let Some(label) = options.row_label.clone() {
        let detail = current
            .as_ref()
            .filter(|_| options.show_current_detail)
            .and_then(|o| o.detail.clone());
        trigger = trigger.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(relative(1.35))
                        .font_weight(FontWeight(600.))
                        .child(label),
                )
                .when_some(detail, |this, detail| {
                    this.child(
                        div()
                            .text_size(px(13.))
                            .line_height(relative(1.4))
                            .text_color(p.muted.hsla())
                            .child(detail),
                    )
                }),
        );
    }
    if options.searchable && open {
        trigger = trigger.child(
            div()
                .min_w_0()
                .map(|this| if row { this.w(px(220.)) } else { this.flex_1() })
                .text_size(px(14.))
                .font_weight(FontWeight(560.))
                .child(search.clone()),
        );
    } else if row {
        let s = state.read(cx);
        let elapsed = s.swapped.map(|t| t.elapsed().as_secs_f32());
        let entering = elapsed
            .map(|t| anim::Easing::Ease.apply(((t - 0.055) / 0.24).clamp(0., 1.)))
            .unwrap_or(1.);
        let exiting = elapsed
            .map(|t| anim::Easing::Ease.apply((t / 0.22).clamp(0., 1.)))
            .unwrap_or(1.);
        if elapsed.is_some_and(|t| t < 0.31) {
            window.request_animation_frame();
        }
        let ink = lerp(p.muted, p.text, 0.55 + 0.45 * hover.max(visibility)).hsla();
        let value = move |option: &SelectOption, alpha: f32| {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .min_w_0()
                .opacity(alpha)
                .when_some(option.icon.clone(), |this, name| {
                    this.child(
                        svg()
                            .path(icon(&name))
                            .size(px(17.))
                            .flex_shrink_0()
                            .text_color(p.accent_text.hsla()),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(14.))
                        .when_some(option.value_font.clone(), |this, family| this.font_family(family))
                        .font_weight(FontWeight(520.))
                        .line_height(relative(1.3))
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(ink)
                        .child(option.label.clone()),
                )
        };
        let previous = s.previous.clone().filter(|_| exiting < 1.);
        trigger = trigger.child(
            div()
                .relative()
                .flex_shrink_0()
                .max_w(relative(0.62))
                .min_w_0()
                .when_some(previous, |this, old| {
                    this.child(
                        value(&old, 1. - exiting)
                            .absolute()
                            .right_0()
                            .top(px(-12. * exiting)),
                    )
                })
                .when_some(current.clone(), |this, current| {
                    this.child(
                        value(&current, entering)
                            .relative()
                            .top(px(12. * (1. - entering))),
                    )
                }),
        );
    } else {
        let s = state.read(cx);
        let elapsed = s.swapped.map(|t| t.elapsed().as_secs_f32());
        let entering = elapsed
            .map(|t| anim::Easing::Ease.apply(((t - 0.055) / 0.24).clamp(0., 1.)))
            .unwrap_or(1.);
        let exiting = elapsed
            .map(|t| anim::Easing::Ease.apply((t / 0.22).clamp(0., 1.)))
            .unwrap_or(1.);
        let icon_enter = elapsed
            .map(|t| anim::Easing::Ease.apply(((t - 0.055) / 0.22).clamp(0., 1.)))
            .unwrap_or(1.);
        let icon_exit = elapsed
            .map(|t| anim::Easing::Ease.apply((t / 0.2).clamp(0., 1.)))
            .unwrap_or(1.);
        if elapsed.is_some_and(|t| t < 0.31) {
            window.request_animation_frame();
        }
        let mut content = div().flex_1().min_w_0().flex().items_center().gap(px(12.));
        let previous = s.previous.clone();
        if current.as_ref().and_then(|o| o.icon.as_ref()).is_some()
            || (exiting < 1. && previous.as_ref().and_then(|o| o.icon.as_ref()).is_some())
        {
            content = content.child(
                div()
                    .relative()
                    .size(px(18.))
                    .flex_shrink_0()
                    .when_some(
                        previous
                            .as_ref()
                            .and_then(|o| o.icon.clone())
                            .filter(|_| icon_exit < 1.),
                        |this, name| {
                            this.child(
                                svg()
                                    .absolute()
                                    .path(icon(&name))
                                    .size(px(18.))
                                    .text_color(p.accent_text.opacity(1. - icon_exit).hsla())
                                    .with_transformation(Transformation::scale(size(
                                        1. - icon_exit * 0.5,
                                        1. - icon_exit * 0.5,
                                    ))),
                            )
                        },
                    )
                    .when_some(
                        current.as_ref().and_then(|o| o.icon.clone()),
                        |this, name| {
                            this.child(
                                svg()
                                    .path(icon(&name))
                                    .size(px(18.))
                                    .text_color(p.accent_text.opacity(icon_enter).hsla())
                                    .with_transformation(Transformation::scale(size(
                                        0.5 + icon_enter * 0.5,
                                        0.5 + icon_enter * 0.5,
                                    ))),
                            )
                        },
                    ),
            );
        }
        content = content.child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .when_some(previous.filter(|_| exiting < 1.), |this, old| {
                    this.child(
                        option_copy(&old, options.show_current_detail, true, false, p.text, p)
                            .absolute()
                            .top(px(-14. * exiting))
                            .opacity(1. - exiting),
                    )
                })
                .when_some(current.clone(), |this, current| {
                    this.child(
                        option_copy(&current, options.show_current_detail, true, false, p.text, p)
                            .relative()
                            .top(px(14. * (1. - entering)))
                            .opacity(entering),
                    )
                }),
        );
        trigger = trigger.child(content);
    }
    trigger = trigger.child(
        svg()
            .path(icon("alt-arrow-down-linear"))
            .size(px(17.))
            .flex_shrink_0()
            .text_color(
                lerp(
                    lerp(p.faint, p.muted, if row { hover } else { 0. }),
                    p.accent_text,
                    visibility,
                )
                .hsla(),
            )
            .with_transformation(Transformation::rotate(gpui::Radians(
                std::f32::consts::PI * visibility,
            ))),
    );
    let click_id = id.clone();
    let click_state = state.clone();
    let click_search = search.clone();
    let disabled = options.disabled;
    let searchable = options.searchable;
    let key_id = id.clone();
    let key_state = state.clone();
    let key_callback = callback.clone();
    let key_search = search.clone();
    let key_preview = preview_callback.clone();
    let key_value = value.clone();
    let click_preview = preview_callback.clone();
    let trigger = track_pointer(trigger, pointer)
        .on_key_down(cx.listener(move |app, event: &KeyDownEvent, window, cx| {
            if disabled {
                return;
            }
            let opened = app.open_select.as_ref() == Some(&key_id);
            match event.keystroke.key.as_str() {
                "tab" if opened => {
                    close(app, &key_state, &key_id, key_preview.as_ref(), window, cx);
                    // Let the enclosing focus scope advance from this trigger.
                    return;
                }
                "escape" if opened => {
                    close(app, &key_state, &key_id, key_preview.as_ref(), window, cx)
                }
                "enter" | "space" if !opened => {
                    app.open_select = Some(key_id.clone());
                    key_state.update(cx, |s, cx| {
                        s.query = "".into();
                        s.highlighted = selected;
                        s.highlighted_early = false;
                        cx.notify();
                    });
                    if searchable {
                        key_search.update(cx, |input, cx| input.focus_and_select_all(window, cx));
                    }
                    cx.notify();
                }
                "enter" | "space" if opened => {
                    let key_filtered = key_options(app, cx);
                    if let Some(option) = key_filtered.get(
                        key_state
                            .read(cx)
                            .highlighted
                            .min(key_filtered.len().saturating_sub(1)),
                    ) {
                        keep_preview(&key_state, cx);
                        close(app, &key_state, &key_id, None, window, cx);
                        key_callback(app, option.value.clone(), window, cx);
                    }
                }
                "up" | "down" if opened => {
                    let key_filtered = key_options(app, cx);
                    if key_filtered.is_empty() {
                        return;
                    }
                    let highlighted = key_state.update(cx, |s, cx| {
                        s.highlighted_early = !s.open;
                        s.highlighted = if event.keystroke.key == "down" {
                            (s.highlighted + 1) % key_filtered.len()
                        } else {
                            (s.highlighted + key_filtered.len() - 1) % key_filtered.len()
                        };
                        cx.notify();
                        s.highlighted
                    });
                    preview(
                        app,
                        &key_state,
                        &key_value,
                        key_filtered[highlighted].value.clone(),
                        key_preview.as_ref(),
                        window,
                        cx,
                    );
                    cx.notify();
                }
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
        }))
        .on_click(cx.listener(move |app, _, window, cx| {
            if disabled || (searchable && app.open_select.as_ref() == Some(&click_id)) {
                return;
            }
            if app.open_select.as_ref() == Some(&click_id) {
                close(app, &click_state, &click_id, click_preview.as_ref(), window, cx);
            } else {
                app.open_select = Some(click_id.clone());
                click_state.update(cx, |s, cx| {
                    s.query = "".into();
                    s.highlighted = selected;
                    s.highlighted_early = false;
                    cx.notify();
                });
                if searchable {
                    click_search.update(cx, |input, cx| {
                        input.set_value("", cx);
                        input.focus_and_select_all(window, cx);
                    });
                } else {
                    let focus = click_state.read(cx).focus.clone();
                    focus.focus(window, cx);
                }
                cx.notify();
            }
        }));
    let bounds_state = state.clone();
    let mut root = div()
        .relative()
        .w_full()
        .min_w_0()
        .opacity(if disabled { 0.45 } else { 1. })
        .on_children_prepainted(move |bounds, window, cx| {
            if let Some(bounds) = bounds.first().copied() {
                let changed = bounds_state.read(cx).bounds != Some(bounds);
                if changed {
                    bounds_state.update(cx, |s, _| s.bounds = Some(bounds));
                    window.request_animation_frame();
                }
            }
        })
        .id(id.clone())
        .child(trigger);
    let dismiss_state = state.clone();
    let dismiss_id = id.clone();
    let dismiss_preview = preview_callback.clone();
    // Outside listener does not consume the click: another select can open on the same click.
    root = root.on_mouse_down_out(cx.listener(move |app, event: &MouseDownEvent, window, cx| {
        let s = dismiss_state.read(cx);
        let bounds = s.scroll.bounds();
        if app.open_select.as_ref() == Some(&dismiss_id) && !bounds.contains(&event.position) {
            close(app, &dismiss_state, &dismiss_id, dismiss_preview.as_ref(), window, cx);
        }
    }));
    if !open && show_menu {
        window.request_animation_frame();
    }
    if show_menu && !disabled {
        if let Some(bounds) = state.read(cx).bounds {
            root = root.child(menu(
                &id,
                &value,
                &options,
                &filtered,
                highlighted,
                bounds,
                visibility,
                open,
                state,
                callback,
                window,
                cx,
            ));
        }
    }
    root
}

/// Width of the popover a card-row select opens.
const ROW_MENU_WIDTH: f32 = 280.;
/// Wider popover for card-row options that carry a detail line.
const ROW_MENU_RICH_WIDTH: f32 = 330.;
/// Tall enough to show a grouped, detailed list without scrolling.
const ROW_MENU_MAX_HEIGHT: f32 = 460.;

fn menu(
    id: &SharedString,
    value: &SharedString,
    options: &SelectOptions,
    filtered: &[SelectOption],
    highlighted: usize,
    bounds: Bounds<Pixels>,
    visibility: f32,
    open: bool,
    state: Entity<State>,
    callback: Callback,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> AnyElement {
    let p = palette(cx);
    let viewport = window.viewport_size();
    // A card-row select opens a compact popover under its value. The card is
    // already surface-2, so the popover is one step above it, and its rows
    // are the size of the row's own text.
    let row = options.row_label.is_some();
    // Options with a detail line get an icon tile and a taller row.
    let rich = row && options.options.iter().any(|o| o.detail.is_some());
    let max_height = if rich { ROW_MENU_MAX_HEIGHT } else { 280. };
    // Every popover borrows only a trace of the accent hue, so it reads as
    // the same warm material as the window, one step lifted. Colour is left
    // for the chosen option. It stays opaque: it floats over other rows.
    let menu_bg = p.select_menu_bg;
    let highlight_bg = p.tint(p.text, Tint::Wash, menu_bg);
    let tile_bg = p.tint(p.text, Tint::Wash, menu_bg);
    let tile_selected_bg = p.tint(p.accent, Tint::Selected, menu_bg);
    let divider = p.tint(p.text, Tint::Line, menu_bg);
    let row_height = if rich {
        44.
    } else if row {
        36.
    } else {
        44.
    };
    // Popover padding; row radius stays concentric with the 14px shell.
    let inset = if row { 5. } else { 6. };
    let mut rows = Vec::<AnyElement>::new();
    let mut group = None;
    let mut selected_child = 0;
    let mut desired_height: f32 = inset * 2.;
    for (index, option) in filtered.iter().enumerate() {
        if option.group_label != group {
            group = option.group_label.clone();
            if let Some(group) = &group {
                if row && !rows.is_empty() {
                    desired_height += 9.;
                    rows.push(
                        div()
                            .flex_shrink_0()
                            .mx(px(inset + 6.))
                            .my(px(4.))
                            .h(px(1.))
                            .bg(divider.hsla())
                            .into_any_element(),
                    );
                }
                desired_height += 27.;
                rows.push(
                    div()
                        .flex_shrink_0()
                        .mx(px(inset))
                        .pt(px(8.))
                        .pb(px(2.))
                        .px(px(10.))
                        .text_color(p.faint.hsla())
                        .text_size(px(11.))
                        .font_weight(FontWeight(700.))
                        .child(group.to_uppercase())
                        .into_any_element(),
                );
            }
        }
        if index == highlighted {
            selected_child = rows.len();
        }
        desired_height += row_height
            + if row {
                1.
            } else if option.detail.is_some() {
                9.
            } else {
                4.
            };
        let selected = option.value == *value;
        let key = ElementId::from((ElementId::from(id.clone()), option.value.clone()));
        let (pointer, hover, press) = hover_tween(key.clone(), window, cx);
        let highlight = anim::tween(
            window,
            cx,
            (key.clone(), "highlight"),
            (index == highlighted) as u8 as f32,
            anim::UI,
        )
        .max(hover)
        .max(press);
        // The chosen option is marked by accent ink (icon, label, check), never
        // a filled row; pointing at any option gives it a neutral wash. Row
        // popovers keep icons quiet until their option is chosen.
        let bg = lerp(
            lerp(TRANSPARENT, highlight_bg, highlight),
            p.surface_color[3],
            press * 0.45,
        );
        let lit = highlight.max(selected as u8 as f32);
        let icon_color = if selected || !row {
            p.accent_text
        } else {
            lerp(p.muted, p.text, highlight)
        };
        let label_color = if row && selected { p.accent_text } else { p.text };
        let choose_state = state.clone();
        let choose_id = id.clone();
        let choose_value = option.value.clone();
        let choose_callback = callback.clone();
        let hover_state = state.clone();
        let hover_value = option.value.clone();
        let hover_chosen = value.clone();
        let hover_preview = options.on_preview.clone();
        let mut row = track_pointer(
            div()
                .id(key.clone())
                .relative()
                .top(px(1. * press))
                .flex_shrink_0()
                .mx(px(inset))
                .min_h(px(row_height))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(if row { 9. } else { 10. }))
                .bg(bg.hsla())
                .text_color(lerp(p.muted, p.text, lit).opacity(1. - 0.1 * press).hsla())
                .child(
                    div()
                        .id((key.clone(), "choose"))
                        .flex_1()
                        .min_w_0()
                        .min_h(px(row_height))
                        .py(px(if row { 6. } else { 8. }))
                        .pl(px(10.))
                        // Row popover: puts the check right under the trigger's chevron.
                        .pr(px(if row { 12. } else { 10. }))
                        .flex()
                        .items_center()
                        .gap(px(if rich {
                            11.
                        } else if row {
                            10.
                        } else {
                            12.
                        }))
                        .when_some(option.icon.clone(), |this, name| {
                            let glyph = svg()
                                .path(icon(&name))
                                .size(px(if row { 17. } else { 18. }))
                                .flex_shrink_0()
                                .text_color(icon_color.hsla());
                            if rich {
                                this.child(
                                    div()
                                        .size(px(32.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(8.))
                                        .bg(if selected { tile_selected_bg } else { tile_bg }.hsla())
                                        .child(glyph),
                                )
                            } else {
                                this.child(glyph)
                            }
                        })
                        .child(option_copy(option, true, false, row, label_color, p))
                        .when(selected, |this| {
                            this.child(
                                svg()
                                    .path(icon("check-mark"))
                                    .size(px(15.))
                                    .flex_shrink_0()
                                    .text_color(p.accent_text.hsla()),
                            )
                        })
                        .when(hover_preview.is_some(), |this| {
                            this.on_hover(cx.listener(move |app, hovered: &bool, window, cx| {
                                if *hovered && open {
                                    preview(
                                        app,
                                        &hover_state,
                                        &hover_chosen,
                                        hover_value.clone(),
                                        hover_preview.as_ref(),
                                        window,
                                        cx,
                                    );
                                }
                            }))
                        })
                        .on_click(cx.listener(move |app, _, window, cx| {
                            if !open {
                                return;
                            }
                            keep_preview(&choose_state, cx);
                            close(app, &choose_state, &choose_id, None, window, cx);
                            choose_callback(app, choose_value.clone(), window, cx);
                        })),
                ),
            pointer,
        );
        if let Some(name) = &option.end_icon {
            if let Some(action) = options.on_option_action.clone() {
                let action_value = option.value.clone();
                let (pointer, hover, action_press) = hover_tween((key.clone(), "action"), window, cx);
                row = row.child(
                    track_pointer(
                        div()
                            .id((key, "action"))
                            .relative()
                            .top(px(1. * action_press))
                            .size(px(28.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(lerp(
                                lerp(TRANSPARENT, p.surface_color[1], hover),
                                p.surface_color[2],
                                action_press * 0.7,
                            )
                            .hsla())
                            .child(
                                svg()
                                    .path(icon(name))
                                    .size(px(15.))
                                    .text_color(lerp(p.muted, p.text, hover).hsla()),
                            ),
                        pointer,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |app, _, window, cx| {
                        cx.stop_propagation();
                        if open {
                            action(app, action_value.clone(), window, cx);
                        }
                    })),
                );
            } else {
                row = row.child(
                    svg()
                        .path(icon(&name))
                        .size(px(15.))
                        .flex_shrink_0()
                        .text_color(lerp(p.muted, p.text, highlight).hsla()),
                );
            }
        }
        rows.push(row.into_any_element());
    }
    if rows.is_empty() {
        desired_height = 52.;
        rows.push(
            div()
                .mx(px(inset))
                .px(px(10.))
                .py(px(12.))
                .text_size(px(13.))
                .text_color(p.muted.hsla())
                .child("No results")
                .into_any_element(),
        );
    }
    let above = (f32::from(bounds.top()) - 20.).max(0.);
    let below = (f32::from(viewport.height - bounds.bottom()) - 20.).max(0.);
    let desired_height = state
        .read(cx)
        .menu_height
        .unwrap_or(desired_height.min(max_height));
    let down = below >= desired_height || (below >= desired_height.min(140.) && below >= above);
    let height = desired_height.min(if down { below } else { above }).max(1.);
    let width = if row {
        (if rich { ROW_MENU_RICH_WIDTH } else { ROW_MENU_WIDTH }).min(f32::from(bounds.size.width))
    } else {
        f32::from(bounds.size.width)
    }
    .min(f32::from(viewport.width) - 24.);
    // Under the value: the popover's right edge is flush with the card's, so
    // the check mark lands right under the trigger's chevron.
    let anchor = if row {
        f32::from(bounds.right()) - width
    } else {
        f32::from(bounds.left())
    };
    let left = anchor.clamp(12., (f32::from(viewport.width) - 12. - width).max(12.));
    // A row is taller than its text, so the popover tucks in under the value.
    let gap = if row { -4. } else { 8. };
    let top = if down {
        f32::from(bounds.bottom()) + gap
    } else {
        f32::from(bounds.top()) - gap - height
    };
    let scroll = state.read(cx).scroll.clone();
    state.update(cx, |s, _| {
        if s.highlighted_child != selected_child {
            s.center_pending = true;
        }
        s.highlighted_child = selected_child;
    });
    let show_top = state.read(cx).scroll_top as u8 as f32;
    let show_bottom = state.read(cx).scroll_bottom as u8 as f32;
    let top_shadow = anim::tween(
        window,
        cx,
        (ElementId::from(id.clone()), "shadow-top"),
        show_top,
        anim::Transition::new(180, anim::Easing::Ease),
    );
    let bottom_shadow = anim::tween(
        window,
        cx,
        (ElementId::from(id.clone()), "shadow-bottom"),
        show_bottom,
        anim::Transition::new(180, anim::Easing::Ease),
    );
    let measured = state.clone();
    let shadow_scroll = scroll.clone();
    let measure = canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            if measured.read(cx).center_pending {
                let index = measured.read(cx).highlighted_child;
                if let Some(child) = shadow_scroll.bounds_for_item(index) {
                    let viewport = shadow_scroll.bounds();
                    let offset = shadow_scroll.offset();
                    if child.top() + offset.y < viewport.top()
                        || child.bottom() + offset.y > viewport.bottom()
                    {
                        let target = viewport.top()
                            + (viewport.size.height - child.size.height) / 2.
                            - child.top();
                        shadow_scroll.set_offset(point(
                            offset.x,
                            target.clamp(-shadow_scroll.max_offset().y, px(0.)),
                        ));
                        window.request_animation_frame();
                    }
                    measured.update(cx, |s, _| s.center_pending = false);
                }
            }
            let offset = -f32::from(shadow_scroll.offset().y);
            let max = f32::from(shadow_scroll.max_offset().y);
            let (top, bottom) = (max > 1. && offset > 1., max > 1. && offset < max - 1.);
            if measured.read(cx).scroll_top != top || measured.read(cx).scroll_bottom != bottom {
                measured.update(cx, |s, _| {
                    s.scroll_top = top;
                    s.scroll_bottom = bottom;
                });
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .size_full();
    let content_state = state.clone();
    let content_scroll = scroll.clone();
    let radius = 14.;
    let shadows = super::popover_shadows(1.);
    let menu = div()
        .id((ElementId::from(id.clone()), "menu"))
        .relative()
        .w(px(width))
        .h(px(height))
        .rounded(px(radius))
        .when(!row, |this| this.border_1().border_color(TRANSPARENT.hsla()))
        .bg(menu_bg.hsla())
        .opacity(visibility)
        .top(px((if down { -6. } else { 6. }) * (1. - visibility)))
        .shadow(shadows)
        // Block hover/scroll for the page underneath the floating menu.
        .occlude()
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .size_full()
                .py(px(inset))
                .flex()
                .flex_col()
                .gap(px(if row { 1. } else { 4. }))
                // A div with a tracked scroll handle reports no child bounds to
                // this listener; read them from the handle instead.
                .on_children_prepainted(move |_, window, cx| {
                    if content_state.read(cx).menu_height.is_none() {
                        let first = content_scroll.bounds_for_item(0);
                        let last = (0..)
                            .map_while(|ix| content_scroll.bounds_for_item(ix))
                            .last();
                        let measured = first
                            .zip(last)
                            .map(|(first, last)| {
                                f32::from(last.bottom() - first.top()) + inset * 2.
                            })
                            .unwrap_or(52.);
                        content_state.update(cx, |s, _| s.menu_height = Some(measured.min(max_height)));
                        window.request_animation_frame();
                    }
                })
                .id((ElementId::from(id.clone()), "list"))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .children(rows),
        )
        .child(
            div()
                .absolute()
                .top(px(0.))
                .w_full()
                .h(px(28.))
                .rounded_t(px(14.))
                .opacity(top_shadow)
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(menu_bg.opacity(0.94).hsla(), 0.),
                    linear_color_stop(TRANSPARENT.hsla(), 1.),
                )),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.))
                .w_full()
                .h(px(28.))
                .rounded_b(px(14.))
                .opacity(bottom_shadow)
                .bg(linear_gradient(
                    0.,
                    linear_color_stop(menu_bg.opacity(0.94).hsla(), 0.),
                    linear_color_stop(TRANSPARENT.hsla(), 1.),
                )),
        )
        .child(measure);
    deferred(anchored().position(point(px(left), px(top))).child(menu))
        .with_priority(100)
        .into_any_element()
}
