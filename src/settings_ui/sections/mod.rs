//! One module per sidebar tab. Each `render` returns one block per entry in
//! `SettingsTab::sections()`, in order: the content area uses the blocks'
//! positions for sub-section tracking and smooth scrolling.
use super::{
    SettingsApp,
    modules::{self, ModuleId},
    shell::nav::SettingsTab,
};
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div};
pub(crate) mod about;
mod app_target;
pub(crate) mod auto_mute;
pub(crate) mod devices;
pub(crate) mod devices_properties;
pub(crate) mod form;
pub(crate) mod general;
pub(crate) mod hold_to_mute;
pub(crate) mod hotkeys;
pub(crate) mod overlay;
pub(crate) mod sounds;
pub(crate) mod themes;
pub(crate) mod tray_icon;
pub(crate) mod volume;

/// Per-section UI state that must survive re-renders and tab switches.
#[derive(Default)]
pub(crate) struct Sections {
    pub general: general::State,
    pub devices: devices::State,
    pub sounds: sounds::State,
    pub themes: themes::State,
    pub overlay: overlay::State,
    pub hold_to_mute: hold_to_mute::State,
    pub tray_icon: tray_icon::State,
    pub auto_mute: auto_mute::State,
    pub about: about::State,
    pub hotkeys: hotkeys::State,
    pub volume: volume::State,
}

pub(crate) fn render(
    app: &mut SettingsApp,
    tab: SettingsTab,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    use ModuleId::{Microphone, Volume};
    use SettingsTab::*;
    match tab {
        General => general::render(app, window, cx),
        Devices => devices::render(app, window, cx),
        Sounds => sounds::render(app, window, cx),
        About => about::render(app, window, cx),
        Hotkeys => hotkeys::render(app, window, cx),
        VolumeWheel => {
            let blocks = volume::wheel::render(app, window, cx);
            with_off_banner(app, Volume, blocks, window, cx)
        }
        DualOutput => {
            let blocks = vec![volume::dual::render(app, window, cx)];
            with_off_banner(app, Volume, blocks, window, cx)
        }
        MicMuting => {
            let mut blocks = vec![hold_to_mute::muting(app, window, cx)];
            blocks.extend(hold_to_mute::render(app, window, cx));
            blocks.extend(auto_mute::render(app, window, cx));
            with_off_banner(app, Microphone, blocks, window, cx)
        }
        Overlay => overlay::render(app, window, cx),
        TrayIcon => {
            let mic = tray_icon::render(app, window, cx);
            let volume = volume::tray_icon::render(app, window, cx);
            vec![
                group(with_off_banner(app, Microphone, mic, window, cx)),
                group(with_off_banner(app, Volume, volume, window, cx)),
            ]
        }
    }
}

// One measured child per sidebar anchor, regardless of the number of cards.
fn group(blocks: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .children(blocks)
        .into_any_element()
}

/// Keeps the "module is turned off" notice inside the first section block so
/// scroll-spy still sees one child per `SettingsTab::sections()` entry.
fn with_off_banner(
    app: &mut SettingsApp,
    module: ModuleId,
    blocks: Vec<AnyElement>,
    window: &mut Window,
    cx: &mut Context<SettingsApp>,
) -> Vec<AnyElement> {
    let Some(banner) = modules::off_banner(app, module, window, cx) else {
        return blocks;
    };
    let mut blocks = blocks.into_iter();
    let Some(first) = blocks.next() else {
        return vec![banner];
    };
    let mut wrapped = Vec::with_capacity(1 + blocks.len());
    wrapped.push(
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(banner)
            .child(first)
            .into_any_element(),
    );
    wrapped.extend(blocks);
    wrapped
}
