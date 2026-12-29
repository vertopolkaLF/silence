//! Sidebar tabs and the tab-switch state machine (ported from `gui/tabs.rs`).
//! A switch slides the outgoing and incoming panels for 300ms; clicks during
//! a slide queue only the latest destination.
use gpui::ScrollHandle;
use std::time::{Duration, Instant};

pub(crate) const TAB_TRANSITION_DURATION: Duration = Duration::from_millis(300);
pub(crate) const TAB_TRANSITION_HANDOFF_DELAY: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SettingsSection {
    pub id: &'static str,
    pub label: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum SettingsTab {
    Hotkeys,
    General,
    Devices,
    MicMuting,
    Sounds,
    Overlay,
    TrayIcon,
    About,
    VolumeWheel,
    DualOutput,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabSlideDirection {
    /// The incoming panel enters from the right.
    Left,
    /// The incoming panel enters from the left.
    Right,
}

#[derive(Clone, Copy)]
pub(crate) struct TabTransition {
    pub id: u64,
    pub from: SettingsTab,
    pub to: SettingsTab,
    pub direction: TabSlideDirection,
    pub started_at: Instant,
}

impl SettingsTab {
    /// Visual order. Drives the content slide direction.
    pub const ALL: &'static [Self] = &[
        Self::Hotkeys,
        Self::Devices,
        Self::MicMuting,
        Self::VolumeWheel,
        Self::DualOutput,
        Self::Overlay,
        Self::Sounds,
        Self::TrayIcon,
        Self::General,
        Self::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Devices => "Devices",
            Self::MicMuting => "Microphone",
            Self::Hotkeys => "Hotkeys",
            Self::Sounds => "Sounds",
            Self::Overlay => "Overlay",
            Self::TrayIcon => "Tray icons",
            Self::About => "About",
            Self::VolumeWheel => "Volume",
            Self::DualOutput => "Dual output",
        }
    }

    /// Outline icon (`assets/icons/<name>.svg`).
    pub fn icon(self) -> &'static str {
        match self {
            Self::General => "settings-linear",
            Self::Devices => "headphones-round-sound-linear",
            Self::MicMuting => "microphone-3-linear",
            Self::Hotkeys => "keyboard-linear",
            Self::Sounds => "music-note-2-linear",
            Self::Overlay => "monitor-linear",
            Self::TrayIcon => "widget-linear",
            Self::About => "info-circle-linear",
            Self::VolumeWheel => "volume-loud-linear",
            Self::DualOutput => "boombox-linear",
        }
    }

    /// Filled icon shown while the tab is active.
    pub fn active_icon(self) -> &'static str {
        match self {
            Self::General => "settings-bold",
            Self::Devices => "headphones-round-sound-bold",
            Self::MicMuting => "microphone-3-bold",
            Self::Hotkeys => "keyboard-bold",
            Self::Sounds => "music-note-2-bold",
            Self::Overlay => "monitor-bold",
            Self::TrayIcon => "widget-bold",
            Self::About => "info-circle-bold",
            Self::VolumeWheel => "volume-loud-bold",
            Self::DualOutput => "boombox-bold",
        }
    }

    pub fn sections(self) -> &'static [SettingsSection] {
        macro_rules! s {
            ($id:literal, $label:literal) => {
                SettingsSection {
                    id: $id,
                    label: $label,
                }
            };
        }
        match self {
            Self::General => &[
                s!("general-status", "General"),
                s!("general-import-export", "Import/Export"),
            ],
            Self::Devices => &[s!("devices-overview", "Devices")],
            Self::MicMuting => &[
                s!("muting", "Muting"),
                s!("hold", "Hold to mute"),
                s!("auto", "Auto mute"),
            ],
            Self::Hotkeys => &[s!("hotkeys-overview", "Hotkeys")],
            Self::Sounds => &[
                s!("sounds-overview", "Microphone"),
                s!("sounds-hold", "Hold to mute"),
                s!("sounds-volume", "Volume"),
                s!("sounds-files", "Sound library"),
            ],
            Self::Overlay => &[
                s!("overlay-mic", "Microphone"),
                s!("overlay-volume", "Volume"),
                s!("overlay-music", "Now playing"),
            ],
            Self::TrayIcon => &[s!("tray-mic", "Microphone"), s!("tray-volume", "Volume")],
            Self::About => &[s!("about-overview", "About")],
            Self::VolumeWheel => &[
                s!("volume-wheel", "Scroll wheel"),
                s!("volume-clicks", "Tray icon clicks"),
                s!("volume-popup", "Tray mixer"),
                s!("volume-ducking", "Smart ducking"),
            ],
            Self::DualOutput => &[s!("dual-output", "Dual output")],
        }
    }

    pub fn outline(self) -> &'static [SettingsSection] {
        match self {
            Self::MicMuting | Self::VolumeWheel | Self::Overlay | Self::Sounds | Self::TrayIcon => {
                self.sections()
            }
            _ => &[],
        }
    }

    /// Tabs whose sidebar outline switches sub-pages instead of scrolling one
    /// stacked page.
    pub fn is_subpage_outline(self) -> bool {
        matches!(self, Self::Overlay)
    }

    pub fn first_section_id(self) -> &'static str {
        self.sections()
            .first()
            .map(|section| section.id)
            .unwrap_or("")
    }

    pub fn order(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0)
    }
}

pub(crate) struct Nav {
    pub active_tab: SettingsTab,
    pub displayed_tab: SettingsTab,
    pub active_section: &'static str,
    pub outline_open: bool,
    pub pending_section: Option<&'static str>,
    pub selected_section: Option<&'static str>,
    pub transition: Option<TabTransition>,
    pub transition_id: u64,
    pub pending_tab: Option<SettingsTab>,
    /// Earliest moment a queued tab may start after a finished slide.
    pub handoff_at: Option<Instant>,
    /// Scroll position of the panel being shown; a fresh panel starts at the top.
    pub scroll: ScrollHandle,
    /// Scroll handle kept for the outgoing panel during a slide.
    pub outgoing_scroll: ScrollHandle,
    /// Animated scroll in progress (section jump or mouse wheel).
    pub smooth_scroll: Option<SmoothScroll>,
}

/// Scroll offset animating from `from` to `to` (content pixels, positive down).
#[derive(Clone, Copy)]
pub(crate) struct SmoothScroll {
    pub from: f32,
    pub to: f32,
    pub started: Instant,
    pub duration_ms: f32,
    pub easing: crate::settings_ui::anim::Easing,
}

impl SmoothScroll {
    pub fn value(&self) -> f32 {
        let t = self.progress();
        self.from + (self.to - self.from) * self.easing.apply(t)
    }

    pub fn progress(&self) -> f32 {
        (self.started.elapsed().as_secs_f32() * 1000. / self.duration_ms).min(1.)
    }
}

impl Nav {
    pub fn new(tab: SettingsTab) -> Self {
        Self {
            active_tab: tab,
            displayed_tab: tab,
            active_section: tab.first_section_id(),
            outline_open: true,
            pending_section: None,
            selected_section: None,
            transition: None,
            transition_id: 0,
            pending_tab: None,
            handoff_at: None,
            scroll: ScrollHandle::new(),
            outgoing_scroll: ScrollHandle::new(),
            smooth_scroll: None,
        }
    }

    /// Sidebar click / programmatic navigation.
    pub fn select(&mut self, next: SettingsTab) {
        self.pending_section = None;
        self.outline_open = true;
        if let Some(current) = self.transition {
            // Clicking the in-flight destination also cancels an older request.
            self.pending_tab = (current.to != next).then_some(next);
            return;
        }
        if self.active_tab == next {
            return;
        }
        self.start(next);
    }

    pub fn select_section(&mut self, tab: SettingsTab, id: &'static str) {
        self.select(tab);
        self.pending_section = Some(id);
    }

    fn start(&mut self, next: SettingsTab) {
        let previous = self.displayed_tab;
        self.active_tab = next;
        self.active_section = next.first_section_id();
        self.selected_section = None;
        self.pending_tab = None;
        self.handoff_at = None;
        self.smooth_scroll = None;
        if previous == next {
            self.transition = None;
            return;
        }
        let direction = if next.order() > previous.order() {
            TabSlideDirection::Left
        } else {
            TabSlideDirection::Right
        };
        self.transition_id = self.transition_id.wrapping_add(1);
        self.outgoing_scroll = std::mem::replace(&mut self.scroll, ScrollHandle::new());
        self.transition = Some(TabTransition {
            id: self.transition_id,
            from: previous,
            to: next,
            direction,
            started_at: Instant::now(),
        });
    }

    /// Advances the state machine; returns true while anything is animating.
    pub fn tick(&mut self) -> bool {
        if let Some(current) = self.transition {
            if current.started_at.elapsed() < TAB_TRANSITION_DURATION {
                return true;
            }
            self.displayed_tab = current.to;
            self.transition = None;
            match self.pending_tab {
                Some(next) if next != current.to => {
                    self.handoff_at = Some(Instant::now() + TAB_TRANSITION_HANDOFF_DELAY);
                    return true;
                }
                _ => self.pending_tab = None,
            }
        }
        if let Some(at) = self.handoff_at {
            if Instant::now() < at {
                return true;
            }
            self.handoff_at = None;
            if let Some(next) = self.pending_tab.take() {
                if next != self.displayed_tab {
                    self.start(next);
                    return true;
                }
            }
        }
        false
    }

    /// Slide progress in 0..=1 for the current transition.
    pub fn progress(&self) -> Option<(TabTransition, f32)> {
        self.transition.map(|transition| {
            let t = transition.started_at.elapsed().as_secs_f32()
                / TAB_TRANSITION_DURATION.as_secs_f32();
            (transition, t.min(1.))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::SettingsTab;

    #[test]
    fn dual_output_is_next_to_volume_and_has_its_own_page() {
        let tab = SettingsTab::DualOutput;
        assert_eq!(SettingsTab::ALL[SettingsTab::VolumeWheel.order() + 1], tab);
        assert!(SettingsTab::VolumeWheel.sections().iter().all(|s| s.label != tab.label()));
        assert_eq!(tab.first_section_id(), "dual-output");
        assert!(tab.outline().is_empty());
    }
}
