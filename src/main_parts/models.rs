#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Shortcut {
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
    vk: u32,
    #[serde(default)]
    mouse_buttons: Vec<u32>,
}

impl Default for Shortcut {
    fn default() -> Self {
        Self {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk: b'M' as u32,
            mouse_buttons: Vec::new(),
        }
    }
}

impl Shortcut {
    fn is_empty(&self) -> bool {
        self.vk == 0
            && self.mouse_buttons.is_empty()
            && !(self.ctrl || self.alt || self.shift || self.win)
    }

    fn normalized(mut self) -> Self {
        self.mouse_buttons
            .retain(|button| is_supported_mouse_button(*button));
        self.mouse_buttons
            .sort_by_key(|button| mouse_button_sort_key(*button));
        self.mouse_buttons.dedup();
        if !self.mouse_buttons.is_empty() {
            self.vk = 0;
        }
        self
    }

    fn is_pressed(
        &self,
        vk: u32,
        ignore_modifiers: bool,
        modifiers: &ModifierState,
        mouse_buttons_down: &HashSet<u32>,
    ) -> bool {
        if !self.mouse_buttons.is_empty() {
            if !self
                .mouse_buttons
                .iter()
                .all(|button| mouse_buttons_down.contains(button))
            {
                return false;
            }
            let has_modifier = self.ctrl || self.alt || self.shift || self.win;
            let event_is_mouse_button = self.mouse_buttons.contains(&vk);
            let event_is_required_modifier = has_modifier && is_modifier(vk);
            if !event_is_mouse_button && !event_is_required_modifier {
                return false;
            }
            if ignore_modifiers {
                return true;
            }
            return self.ctrl == modifiers.ctrl
                && self.alt == modifiers.alt
                && self.shift == modifiers.shift
                && self.win == modifiers.win;
        }

        if self.vk == 0 {
            // Empty/legacy bindings are inert. Modifier-only bindings must be
            // triggered by a modifier event, never by an unrelated mouse click.
            if !(self.ctrl || self.alt || self.shift || self.win) || !is_modifier(vk) {
                return false;
            }
            if ignore_modifiers {
                return (!self.ctrl || modifiers.ctrl)
                    && (!self.alt || modifiers.alt)
                    && (!self.shift || modifiers.shift)
                    && (!self.win || modifiers.win);
            }
            return self.ctrl == modifiers.ctrl
                && self.alt == modifiers.alt
                && self.shift == modifiers.shift
                && self.win == modifiers.win;
        }

        if ignore_modifiers {
            return self.vk == vk;
        }

        self.vk == vk
            && self.ctrl == modifiers.ctrl
            && self.alt == modifiers.alt
            && self.shift == modifiers.shift
            && self.win == modifiers.win
    }

    fn display(&self) -> String {
        let parts = self.parts();
        if parts.is_empty() {
            return "None".to_string();
        }
        parts.join(" + ")
    }

    pub fn parts(&self) -> Vec<String> {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.win {
            parts.push("Win".to_string());
        }
        for button in &self.mouse_buttons {
            let button = *button;
            parts.push(mouse_button_name(button).to_string());
        }
        if self.vk != 0 {
            parts.push(vk_name(self.vk));
        }
        parts
    }
}

#[cfg(test)]
mod hotkey_action_tests {
    use super::*;

    #[test]
    fn all_actions_round_trip_ids_and_keep_invariants() {
        let mut ids = HashSet::new();
        for &action in HotkeyAction::ALL {
            let id = action.id();
            assert!(ids.insert(id), "duplicate action id {id}");
            assert_eq!(HotkeyAction::from_id(id), action);
            if action.needs_second_target() {
                assert!(action.needs_target());
            }
            if action.uses_app_target() {
                assert!(action.needs_target());
                assert!(!action.uses_volume_target());
            }
            if action.uses_volume_second_target() {
                assert!(action.uses_app_target());
                assert!(action.needs_second_target());
                assert!(!action.needs_second_device_target());
            }
            if action.needs_second_device_target() {
                assert!(action.needs_second_target());
            }
            if action.uses_mic_only_target() {
                assert!(action.needs_target());
            }
        }
        assert_eq!(HotkeyAction::ALL.len(), 36);
        assert_eq!(
            HotkeyAction::ALL.iter().filter(|a| a.is_mute()).count(),
            6,
            "is_mute must only match the 6 mic mute actions for indicator auto-selection"
        );
        assert_eq!(
            HotkeyAction::ALL.iter().filter(|a| a.is_hold()).count(),
            6
        );
    }
}

#[cfg(test)]
mod shortcut_matching_tests {
    use super::*;

    fn empty_shortcut() -> Shortcut {
        Shortcut {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            vk: 0,
            mouse_buttons: Vec::new(),
        }
    }

    #[test]
    fn empty_binding_never_matches_input() {
        let shortcut = empty_shortcut();
        for ignore_modifiers in [false, true] {
            for mask in 0..16 {
                let modifiers = ModifierState {
                    ctrl: mask & 1 != 0,
                    alt: mask & 2 != 0,
                    shift: mask & 4 != 0,
                    win: mask & 8 != 0,
                };
                for vk in [
                    VK_LBUTTON,
                    VK_RBUTTON,
                    VK_CONTROL,
                    VK_SHIFT,
                    b'M' as u32,
                    0x7E,
                ] {
                    assert!(!shortcut.is_pressed(
                        vk,
                        ignore_modifiers,
                        &modifiers,
                        &HashSet::new()
                    ));
                }
            }
        }
    }

    #[test]
    fn modifier_only_binding_does_not_fire_on_mouse_clicks() {
        let shortcut = Shortcut {
            ctrl: true,
            ..empty_shortcut()
        };
        let modifiers = ModifierState {
            ctrl: true,
            ..Default::default()
        };
        for ignore_modifiers in [false, true] {
            assert!(shortcut.is_pressed(VK_CONTROL, ignore_modifiers, &modifiers, &HashSet::new()));
            for vk in [VK_LBUTTON, VK_RBUTTON, b'M' as u32] {
                assert!(!shortcut.is_pressed(vk, ignore_modifiers, &modifiers, &HashSet::new()));
            }
        }
    }

    #[test]
    fn mouse_combo_requires_its_buttons_and_modifiers() {
        let shortcut = Shortcut {
            ctrl: true,
            mouse_buttons: vec![VK_LBUTTON, VK_RBUTTON],
            ..empty_shortcut()
        };
        let modifiers = ModifierState {
            ctrl: true,
            ..Default::default()
        };
        let held = HashSet::from([VK_LBUTTON, VK_RBUTTON]);
        assert!(shortcut.is_pressed(VK_RBUTTON, false, &modifiers, &held));
        assert!(shortcut.is_pressed(VK_CONTROL, false, &modifiers, &held));
        assert!(!shortcut.is_pressed(VK_LBUTTON, false, &modifiers, &HashSet::from([VK_LBUTTON])));
        assert!(!shortcut.is_pressed(VK_RBUTTON, false, &ModifierState::default(), &held));
        assert!(shortcut.is_pressed(VK_RBUTTON, true, &ModifierState::default(), &held));
        assert!(!shortcut.is_pressed(b'M' as u32, true, &modifiers, &held));
    }

    #[test]
    fn keyboard_binding_keeps_exact_and_ignored_modifier_behavior() {
        let shortcut = Shortcut {
            vk: 0x7E,
            ..empty_shortcut()
        }; // F15
        let modifiers = ModifierState {
            shift: true,
            ..Default::default()
        };
        assert!(shortcut.is_pressed(0x7E, false, &ModifierState::default(), &HashSet::new()));
        assert!(!shortcut.is_pressed(0x7E, false, &modifiers, &HashSet::new()));
        assert!(shortcut.is_pressed(0x7E, true, &modifiers, &HashSet::new()));
        assert!(!shortcut.is_pressed(VK_LBUTTON, true, &modifiers, &HashSet::new()));
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum GamepadButton {
    South,
    East,
    North,
    West,
    C,
    Z,
    LeftTrigger,
    LeftTrigger2,
    RightTrigger,
    RightTrigger2,
    Select,
    Start,
    Mode,
    LeftThumb,
    RightThumb,
    DPadUp,
    DPadDown,
    DPadLeft,
    DPadRight,
}

impl GamepadButton {
    fn from_gilrs(button: Button) -> Option<Self> {
        Some(match button {
            Button::South => Self::South,
            Button::East => Self::East,
            Button::North => Self::North,
            Button::West => Self::West,
            Button::C => Self::C,
            Button::Z => Self::Z,
            Button::LeftTrigger => Self::LeftTrigger,
            Button::LeftTrigger2 => Self::LeftTrigger2,
            Button::RightTrigger => Self::RightTrigger,
            Button::RightTrigger2 => Self::RightTrigger2,
            Button::Select => Self::Select,
            Button::Start => Self::Start,
            Button::Mode => Self::Mode,
            Button::LeftThumb => Self::LeftThumb,
            Button::RightThumb => Self::RightThumb,
            Button::DPadUp => Self::DPadUp,
            Button::DPadDown => Self::DPadDown,
            Button::DPadLeft => Self::DPadLeft,
            Button::DPadRight => Self::DPadRight,
            Button::Unknown => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::South => "South",
            Self::East => "East",
            Self::North => "North",
            Self::West => "West",
            Self::C => "C",
            Self::Z => "Z",
            Self::LeftTrigger => "LB",
            Self::LeftTrigger2 => "LT",
            Self::RightTrigger => "RB",
            Self::RightTrigger2 => "RT",
            Self::Select => "Select",
            Self::Start => "Start",
            Self::Mode => "Mode",
            Self::LeftThumb => "Left Stick",
            Self::RightThumb => "Right Stick",
            Self::DPadUp => "D-Pad Up",
            Self::DPadDown => "D-Pad Down",
            Self::DPadLeft => "D-Pad Left",
            Self::DPadRight => "D-Pad Right",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum GamepadAxis {
    LeftStickX,
    LeftStickY,
    LeftZ,
    RightStickX,
    RightStickY,
    RightZ,
    DPadX,
    DPadY,
}

impl GamepadAxis {
    fn label(self) -> &'static str {
        match self {
            Self::LeftStickX => "Left Stick",
            Self::LeftStickY => "Left Stick",
            Self::LeftZ => "Left Trigger",
            Self::RightStickX => "Right Stick",
            Self::RightStickY => "Right Stick",
            Self::RightZ => "Right Trigger",
            Self::DPadX => "D-Pad",
            Self::DPadY => "D-Pad",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum GamepadAxisDirection {
    Positive,
    Negative,
}

impl GamepadAxisDirection {}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind")]
pub enum GamepadInput {
    Button {
        button: GamepadButton,
    },
    Axis {
        axis: GamepadAxis,
        direction: GamepadAxisDirection,
    },
}

impl GamepadInput {
    pub fn label(self) -> String {
        match self {
            Self::Button { button } => button.label().to_string(),
            Self::Axis { axis, direction } => {
                let suffix = match (axis, direction) {
                    (
                        GamepadAxis::LeftStickX | GamepadAxis::RightStickX | GamepadAxis::DPadX,
                        GamepadAxisDirection::Positive,
                    ) => "Right",
                    (
                        GamepadAxis::LeftStickX | GamepadAxis::RightStickX | GamepadAxis::DPadX,
                        GamepadAxisDirection::Negative,
                    ) => "Left",
                    (
                        GamepadAxis::LeftStickY | GamepadAxis::RightStickY | GamepadAxis::DPadY,
                        GamepadAxisDirection::Positive,
                    ) => "Up",
                    (
                        GamepadAxis::LeftStickY | GamepadAxis::RightStickY | GamepadAxis::DPadY,
                        GamepadAxisDirection::Negative,
                    ) => "Down",
                    (_, GamepadAxisDirection::Positive) => "+",
                    (_, GamepadAxisDirection::Negative) => "-",
                };
                format!("{} {suffix}", axis.label())
            }
        }
    }

    pub fn icon_id(self) -> Option<&'static str> {
        let Self::Button { button } = self else {
            return None;
        };
        match button {
            GamepadButton::South => Some("xbox_button_a"),
            GamepadButton::East => Some("xbox_button_b"),
            GamepadButton::North => Some("xbox_button_y"),
            GamepadButton::West => Some("xbox_button_x"),
            GamepadButton::LeftTrigger => Some("xbox_lb"),
            GamepadButton::LeftTrigger2 => Some("xbox_lt"),
            GamepadButton::RightTrigger => Some("xbox_rb"),
            GamepadButton::RightTrigger2 => Some("xbox_rt"),
            GamepadButton::Select => Some("xbox_button_view"),
            GamepadButton::Start => Some("xbox_button_menu"),
            GamepadButton::LeftThumb => Some("xbox_ls"),
            GamepadButton::RightThumb => Some("xbox_rs"),
            GamepadButton::DPadUp => Some("xbox_dpad_up_outline"),
            GamepadButton::DPadDown => Some("xbox_dpad_down_outline"),
            GamepadButton::DPadLeft => Some("xbox_dpad_left_outline"),
            GamepadButton::DPadRight => Some("xbox_dpad_right_outline"),
            GamepadButton::Mode => Some("xbox_button_share"),
            GamepadButton::C | GamepadButton::Z => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct GamepadShortcut {
    #[serde(default)]
    pub inputs: Vec<GamepadInput>,
}

impl GamepadShortcut {
    pub fn parts(&self) -> Vec<String> {
        self.inputs.iter().map(|input| input.label()).collect()
    }

    fn normalized(mut self) -> Option<Self> {
        self.inputs
            .retain(|input| matches!(input, GamepadInput::Button { .. }));
        self.inputs.dedup();
        self.inputs.truncate(MAX_GAMEPAD_COMBO_INPUTS);
        if self.inputs.is_empty() {
            None
        } else {
            Some(self)
        }
    }
}

/// Which product module a hotkey belongs to. Module switches gate these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyModule {
    Microphone,
    Volume,
    /// Always available. Not tied to the microphone or volume module.
    System,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleMute,
    Mute,
    Unmute,
    HoldToToggle,
    HoldToMute,
    HoldToUnmute,
    ToggleDeafen,
    HoldToDeafen,
    ToggleMicListen,
    HoldToMicListen,
    ToggleOverlayVisibility,
    SetDefaultInputDevice,
    SetDefaultOutputDevice,
    ToggleDefaultInputDevice,
    ToggleDefaultOutputDevice,
    SetVolume,
    IncreaseVolume,
    DecreaseVolume,
    ToggleOutputMute,
    ToggleOutputDuck,
    HoldToDuckOutput,
    OpenVolumePopup,
    ToggleAppMute,
    IncreaseAppVolume,
    DecreaseAppVolume,
    SetAppVolume,
    MuteAllExceptActiveApp,
    UnmuteAllApps,
    MediaPlayPause,
    MediaNextTrack,
    MediaPreviousTrack,
    ShowNowPlaying,
    NextOutputDevice,
    PreviousOutputDevice,
    OpenSettings,
    OpenDevices,
}

impl HotkeyAction {
    pub const ALL: &'static [Self] = &[
        Self::ToggleMute,
        Self::Mute,
        Self::Unmute,
        Self::HoldToToggle,
        Self::HoldToMute,
        Self::HoldToUnmute,
        Self::ToggleDeafen,
        Self::HoldToDeafen,
        Self::ToggleMicListen,
        Self::HoldToMicListen,
        Self::ToggleOverlayVisibility,
        Self::SetDefaultOutputDevice,
        Self::ToggleDefaultOutputDevice,
        Self::SetDefaultInputDevice,
        Self::ToggleDefaultInputDevice,
        Self::SetVolume,
        Self::IncreaseVolume,
        Self::DecreaseVolume,
        Self::ToggleOutputMute,
        Self::ToggleOutputDuck,
        Self::HoldToDuckOutput,
        Self::OpenVolumePopup,
        Self::ToggleAppMute,
        Self::IncreaseAppVolume,
        Self::DecreaseAppVolume,
        Self::SetAppVolume,
        Self::MuteAllExceptActiveApp,
        Self::UnmuteAllApps,
        Self::MediaPlayPause,
        Self::MediaNextTrack,
        Self::MediaPreviousTrack,
        Self::ShowNowPlaying,
        Self::NextOutputDevice,
        Self::PreviousOutputDevice,
        Self::OpenSettings,
        Self::OpenDevices,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ToggleMute => "Toggle mic state",
            Self::Mute => "Mute microphone",
            Self::Unmute => "Unmute microphone",
            Self::HoldToToggle => "Hold to toggle state",
            Self::HoldToMute => "Hold to mute",
            Self::HoldToUnmute => "Hold to unmute",
            Self::ToggleDeafen => "Toggle deafen",
            Self::HoldToDeafen => "Hold to deafen",
            Self::ToggleMicListen => "Toggle listen to mic",
            Self::HoldToMicListen => "Hold to listen to mic",
            Self::ToggleOverlayVisibility => "Toggle mic overlay",
            Self::SetDefaultInputDevice => "Set input device",
            Self::SetDefaultOutputDevice => "Set output device",
            Self::ToggleDefaultInputDevice => "Toggle input device",
            Self::ToggleDefaultOutputDevice => "Toggle output device",
            Self::SetVolume => "Set volume",
            Self::IncreaseVolume => "Increase volume",
            Self::DecreaseVolume => "Decrease volume",
            Self::ToggleOutputMute => "Toggle output mute",
            Self::ToggleOutputDuck => "Toggle dim output",
            Self::HoldToDuckOutput => "Hold to dim output",
            Self::OpenVolumePopup => "Open volume popup",
            Self::ToggleAppMute => "Toggle app mute",
            Self::IncreaseAppVolume => "Increase app volume",
            Self::DecreaseAppVolume => "Decrease app volume",
            Self::SetAppVolume => "Set app volume",
            Self::MuteAllExceptActiveApp => "Mute all except active app",
            Self::UnmuteAllApps => "Unmute all apps",
            Self::MediaPlayPause => "Play / Pause",
            Self::MediaNextTrack => "Next track",
            Self::MediaPreviousTrack => "Previous track",
            Self::ShowNowPlaying => "Show now playing",
            Self::NextOutputDevice => "Next output device",
            Self::PreviousOutputDevice => "Previous output device",
            Self::OpenSettings => "Open settings",
            Self::OpenDevices => "Open sound devices",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::ToggleMute => "ToggleMute",
            Self::Mute => "Mute",
            Self::Unmute => "Unmute",
            Self::HoldToToggle => "HoldToToggle",
            Self::HoldToMute => "HoldToMute",
            Self::HoldToUnmute => "HoldToUnmute",
            Self::ToggleDeafen => "ToggleDeafen",
            Self::HoldToDeafen => "HoldToDeafen",
            Self::ToggleMicListen => "ToggleMicListen",
            Self::HoldToMicListen => "HoldToMicListen",
            Self::ToggleOverlayVisibility => "ToggleOverlayVisibility",
            Self::SetDefaultInputDevice => "SetDefaultInputDevice",
            Self::SetDefaultOutputDevice => "SetDefaultOutputDevice",
            Self::ToggleDefaultInputDevice => "ToggleDefaultInputDevice",
            Self::ToggleDefaultOutputDevice => "ToggleDefaultOutputDevice",
            Self::SetVolume => "SetVolume",
            Self::IncreaseVolume => "IncreaseVolume",
            Self::DecreaseVolume => "DecreaseVolume",
            Self::ToggleOutputMute => "ToggleOutputMute",
            Self::ToggleOutputDuck => "ToggleOutputDuck",
            Self::HoldToDuckOutput => "HoldToDuckOutput",
            Self::OpenVolumePopup => "OpenVolumePopup",
            Self::ToggleAppMute => "ToggleAppMute",
            Self::IncreaseAppVolume => "IncreaseAppVolume",
            Self::DecreaseAppVolume => "DecreaseAppVolume",
            Self::SetAppVolume => "SetAppVolume",
            Self::MuteAllExceptActiveApp => "MuteAllExceptActiveApp",
            Self::UnmuteAllApps => "UnmuteAllApps",
            Self::MediaPlayPause => "MediaPlayPause",
            Self::MediaNextTrack => "MediaNextTrack",
            Self::MediaPreviousTrack => "MediaPreviousTrack",
            Self::ShowNowPlaying => "ShowNowPlaying",
            Self::NextOutputDevice => "NextOutputDevice",
            Self::PreviousOutputDevice => "PreviousOutputDevice",
            Self::OpenSettings => "OpenSettings",
            Self::OpenDevices => "OpenDevices",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id {
            "Mute" => Self::Mute,
            "Unmute" => Self::Unmute,
            "HoldToToggle" => Self::HoldToToggle,
            "HoldToMute" => Self::HoldToMute,
            "HoldToUnmute" => Self::HoldToUnmute,
            "ToggleDeafen" => Self::ToggleDeafen,
            "HoldToDeafen" => Self::HoldToDeafen,
            "ToggleMicListen" => Self::ToggleMicListen,
            "HoldToMicListen" => Self::HoldToMicListen,
            "ToggleOverlayVisibility" => Self::ToggleOverlayVisibility,
            "SetDefaultInputDevice" => Self::SetDefaultInputDevice,
            "SetDefaultOutputDevice" => Self::SetDefaultOutputDevice,
            "ToggleDefaultInputDevice" => Self::ToggleDefaultInputDevice,
            "ToggleDefaultOutputDevice" => Self::ToggleDefaultOutputDevice,
            "SetVolume" => Self::SetVolume,
            "IncreaseVolume" => Self::IncreaseVolume,
            "DecreaseVolume" => Self::DecreaseVolume,
            "ToggleOutputMute" => Self::ToggleOutputMute,
            "ToggleOutputDuck" => Self::ToggleOutputDuck,
            "HoldToDuckOutput" => Self::HoldToDuckOutput,
            "OpenVolumePopup" => Self::OpenVolumePopup,
            "ToggleAppMute" => Self::ToggleAppMute,
            "IncreaseAppVolume" => Self::IncreaseAppVolume,
            "DecreaseAppVolume" => Self::DecreaseAppVolume,
            "SetAppVolume" => Self::SetAppVolume,
            "MuteAllExceptActiveApp" => Self::MuteAllExceptActiveApp,
            "UnmuteAllApps" => Self::UnmuteAllApps,
            "MediaPlayPause" => Self::MediaPlayPause,
            "MediaNextTrack" => Self::MediaNextTrack,
            "MediaPreviousTrack" => Self::MediaPreviousTrack,
            "ShowNowPlaying" => Self::ShowNowPlaying,
            "NextOutputDevice" => Self::NextOutputDevice,
            "PreviousOutputDevice" => Self::PreviousOutputDevice,
            "OpenSettings" => Self::OpenSettings,
            "OpenDevices" => Self::OpenDevices,
            _ => Self::ToggleMute,
        }
    }

    pub fn needs_target(self) -> bool {
        matches!(
            self,
            Self::ToggleMute
                | Self::Mute
                | Self::Unmute
                | Self::HoldToToggle
                | Self::HoldToMute
                | Self::HoldToUnmute
                | Self::ToggleMicListen
                | Self::HoldToMicListen
                | Self::SetDefaultInputDevice
                | Self::SetDefaultOutputDevice
                | Self::ToggleDefaultInputDevice
                | Self::ToggleDefaultOutputDevice
                | Self::SetVolume
                | Self::IncreaseVolume
                | Self::DecreaseVolume
                | Self::ToggleOutputDuck
                | Self::HoldToDuckOutput
                | Self::ToggleAppMute
                | Self::IncreaseAppVolume
                | Self::DecreaseAppVolume
                | Self::SetAppVolume
        )
    }

    pub fn requires_explicit_target(self) -> bool {
        matches!(
            self,
            Self::SetDefaultInputDevice
                | Self::SetDefaultOutputDevice
                | Self::ToggleDefaultInputDevice
                | Self::ToggleDefaultOutputDevice
        )
    }

    pub fn needs_second_target(self) -> bool {
        matches!(
            self,
            Self::ToggleDefaultInputDevice
                | Self::ToggleDefaultOutputDevice
                | Self::IncreaseAppVolume
                | Self::DecreaseAppVolume
                | Self::SetAppVolume
        )
    }

    pub fn needs_second_device_target(self) -> bool {
        matches!(
            self,
            Self::ToggleDefaultInputDevice | Self::ToggleDefaultOutputDevice
        )
    }

    pub fn uses_app_target(self) -> bool {
        matches!(
            self,
            Self::ToggleAppMute
                | Self::IncreaseAppVolume
                | Self::DecreaseAppVolume
                | Self::SetAppVolume
        )
    }

    pub fn uses_volume_target(self) -> bool {
        matches!(
            self,
            Self::SetVolume
                | Self::IncreaseVolume
                | Self::DecreaseVolume
                | Self::ToggleOutputDuck
                | Self::HoldToDuckOutput
        )
    }

    pub fn uses_volume_second_target(self) -> bool {
        matches!(
            self,
            Self::IncreaseAppVolume | Self::DecreaseAppVolume | Self::SetAppVolume
        )
    }

    pub fn uses_mic_only_target(self) -> bool {
        matches!(self, Self::ToggleMicListen | Self::HoldToMicListen)
    }

    pub fn is_mute(self) -> bool {
        matches!(
            self,
            Self::ToggleMute
                | Self::Mute
                | Self::Unmute
                | Self::HoldToToggle
                | Self::HoldToMute
                | Self::HoldToUnmute
        )
    }

    pub fn is_hold(self) -> bool {
        matches!(
            self,
            Self::HoldToToggle
                | Self::HoldToMute
                | Self::HoldToUnmute
                | Self::HoldToDeafen
                | Self::HoldToMicListen
                | Self::HoldToDuckOutput
        )
    }

    pub fn module(self) -> HotkeyModule {
        match self {
            Self::ToggleMute
            | Self::Mute
            | Self::Unmute
            | Self::HoldToToggle
            | Self::HoldToMute
            | Self::HoldToUnmute
            | Self::ToggleMicListen
            | Self::HoldToMicListen
            | Self::ToggleOverlayVisibility
            | Self::SetDefaultInputDevice
            | Self::ToggleDefaultInputDevice => HotkeyModule::Microphone,
            Self::SetDefaultOutputDevice
            | Self::ToggleDefaultOutputDevice
            | Self::SetVolume
            | Self::IncreaseVolume
            | Self::DecreaseVolume
            | Self::ToggleOutputMute
            | Self::ToggleOutputDuck
            | Self::HoldToDuckOutput
            | Self::OpenVolumePopup
            | Self::ToggleAppMute
            | Self::IncreaseAppVolume
            | Self::DecreaseAppVolume
            | Self::SetAppVolume
            | Self::MuteAllExceptActiveApp
            | Self::UnmuteAllApps
            | Self::NextOutputDevice
            | Self::PreviousOutputDevice => HotkeyModule::Volume,
            Self::OpenSettings
            | Self::OpenDevices
            | Self::ToggleDeafen
            | Self::HoldToDeafen
            | Self::MediaPlayPause
            | Self::MediaNextTrack
            | Self::MediaPreviousTrack
            | Self::ShowNowPlaying => HotkeyModule::System,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HotkeyBinding {
    #[serde(default = "default_hotkey_id")]
    pub id: String,
    #[serde(default)]
    pub action: HotkeyAction,
    #[serde(default)]
    pub shortcut: Shortcut,
    #[serde(default)]
    pub gamepad: Option<GamepadShortcut>,
    #[serde(default)]
    pub ignore_modifiers: bool,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_2_name: Option<String>,
}

impl Default for HotkeyAction {
    fn default() -> Self {
        Self::ToggleMute
    }
}

impl HotkeyBinding {
    fn is_bound(&self) -> bool {
        self.gamepad.is_some() || !self.shortcut.is_empty()
    }

    fn same_action_and_input(&self, other: &Self) -> bool {
        self.id == other.id
            && self.action == other.action
            && self.shortcut == other.shortcut
            && self.gamepad == other.gamepad
            && self.ignore_modifiers == other.ignore_modifiers
            && self.target == other.target
            && self.target_2 == other.target_2
    }
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self {
            id: default_hotkey_id(),
            action: HotkeyAction::ToggleMute,
            shortcut: Shortcut::default(),
            gamepad: None,
            ignore_modifiers: false,
            target: None,
            target_name: None,
            target_2: None,
            target_2_name: None,
        }
    }
}

fn default_hotkey_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("hotkey-{nanos}")
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Config {
    #[serde(default)]
    welcome_completed: bool,
    #[serde(default)]
    shortcut: Shortcut,
    #[serde(default)]
    hotkeys: Vec<HotkeyBinding>,
    #[serde(default)]
    hotkeys_paused: bool,
    /// The last welcome screen lets the user try the hotkey before the flow
    /// is marked complete. Cleared by `complete_welcome`.
    #[serde(default)]
    welcome_hotkey_trial: bool,
    #[serde(default)]
    startup: StartupSettings,
    #[serde(default)]
    sound_settings: SoundSettings,
    #[serde(default)]
    hold_to_mute: HoldToMuteSettings,
    #[serde(default)]
    auto_mute: AutoMuteSettings,
    #[serde(default)]
    overlay: OverlayConfig,
    #[serde(default)]
    tray_icon: TrayIconConfig,
    #[serde(default)]
    advanced: AdvancedSettings,
    #[serde(default)]
    modules: ModulesConfig,
    #[serde(default)]
    volume: VolumeConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            welcome_completed: false,
            shortcut: Shortcut::default(),
            hotkeys: vec![HotkeyBinding::default()],
            hotkeys_paused: false,
            welcome_hotkey_trial: false,
            startup: StartupSettings::default(),
            sound_settings: SoundSettings::default(),
            hold_to_mute: HoldToMuteSettings::default(),
            auto_mute: AutoMuteSettings::default(),
            overlay: OverlayConfig::default(),
            tray_icon: TrayIconConfig::default(),
            advanced: AdvancedSettings::default(),
            modules: ModulesConfig::default(),
            volume: VolumeConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct StartupSettings {
    #[serde(default = "default_launch_on_startup")]
    pub launch_on_startup: bool,
    /// Start elevated so low-level hooks still run while an administrator
    /// window is focused. When launch-on-startup is also on, autostart is a
    /// highest-privileges scheduled task instead of the HKCU Run key.
    #[serde(default)]
    pub run_as_administrator: bool,
}

impl Default for StartupSettings {
    fn default() -> Self {
        Self {
            launch_on_startup: default_launch_on_startup(),
            run_as_administrator: false,
        }
    }
}

fn default_launch_on_startup() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AdvancedSettings {
    #[serde(default)]
    pub disable_tray_double_click_settings: bool,
    #[serde(default)]
    pub disable_auto_updates: bool,
    #[serde(default)]
    pub set_mic_volume_to_zero_on_mute: bool,
    #[serde(default)]
    pub block_bluetooth_handsfree: bool,
    #[serde(default)]
    pub ungroup_tray_devices: bool,
    #[serde(default = "default_audio_device_name_display")]
    pub audio_device_name_display: String,
    #[serde(default = "default_enable_mica")]
    pub enable_mica: bool,
    #[serde(default = "default_indicator_device")]
    pub indicator_device: String,
    #[serde(default = "default_show_disabled_devices")]
    pub show_disabled_devices: bool,
    #[serde(default)]
    pub show_disconnected_devices: bool,
    #[serde(default)]
    pub separate_communication_device: bool,
    #[serde(default = "default_tray_devices_target")]
    pub tray_devices_target: String,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            disable_tray_double_click_settings: false,
            disable_auto_updates: false,
            set_mic_volume_to_zero_on_mute: false,
            block_bluetooth_handsfree: false,
            ungroup_tray_devices: false,
            audio_device_name_display: default_audio_device_name_display(),
            enable_mica: default_enable_mica(),
            indicator_device: default_indicator_device(),
            show_disabled_devices: default_show_disabled_devices(),
            show_disconnected_devices: false,
            separate_communication_device: false,
            tray_devices_target: default_tray_devices_target(),
        }
    }
}

pub const TRAY_DEVICES_TARGET_APP: &str = "app";
pub const TRAY_DEVICES_TARGET_WINDOWS: &str = "windows";

fn default_tray_devices_target() -> String {
    TRAY_DEVICES_TARGET_APP.to_string()
}

fn default_show_disabled_devices() -> bool {
    true
}

fn default_audio_device_name_display() -> String {
    AUDIO_DEVICE_NAME_PRETTY.to_string()
}

fn default_indicator_device() -> String {
    INDICATOR_DEVICE_AUTO.to_string()
}

fn default_enable_mica() -> bool {
    settings_mica_available()
}

pub(crate) fn settings_mica_available() -> bool {
    windows_build_number()
        .map(|build| build >= 22_000)
        .unwrap_or(false)
}

pub(crate) fn effective_settings_mica_enabled(config: &Config) -> bool {
    config.advanced.enable_mica && settings_mica_available()
}

fn windows_build_number() -> Option<u32> {
    let mut data = [0_u16; 32];
    let mut data_size = (data.len() * size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr() as *mut c_void),
            Some(&mut data_size),
        )
    };
    if status != ERROR_SUCCESS || data_size < size_of::<u16>() as u32 {
        return None;
    }

    let len = data
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(data.len());
    String::from_utf16_lossy(&data[..len]).parse().ok()
}

struct AppState {
    hwnd: HWND,
    hook: HHOOK,
    mouse_hook: HHOOK,
    shortcut: Shortcut,
    hotkeys: Vec<HotkeyBinding>,
    hotkeys_paused: bool,
    sound_settings: SoundSettings,
    hold_to_mute: HoldToMuteSettings,
    auto_mute: AutoMuteSettings,
    overlay: OverlayConfig,
    tray_icon: TrayIconConfig,
    advanced: AdvancedSettings,
    modules: ModulesConfig,
    volume: VolumeConfig,
    output_volume: OutputVolumeState,
    /// False until the first render-endpoint read. Device-change events start after that.
    output_volume_seeded: bool,
    welcome_completed: bool,
    welcome_hotkey_trial: bool,
    modifiers: ModifierState,
    muted: Option<bool>,
    mute_failure: Option<MuteFailureNotice>,
    overlay_visible_until: Option<Instant>,
    shortcut_down: bool,
    hotkeys_down: HashSet<String>,
    keyboard_holds_released: HashSet<String>,
    mouse_buttons_down: HashSet<u32>,
    gamepad_inputs_down: HashSet<GamepadInput>,
    gamepad_hotkeys_down: HashSet<String>,
    active_hold_hotkeys: Vec<ActiveHoldHotkey>,
    deafen_restore: Option<DeafenRestore>,
    active_deafen_holds: Vec<ActiveDeafenHold>,
    ducked_output: Option<DuckedOutput>,
    active_output_duck_holds: Vec<ActiveOutputDuckHold>,
    active_mic_listen_holds: Vec<ActiveMicListenHold>,
    pending_hold_remutes: HashMap<String, MuteRetry>,
    last_auto_mute_attempt: Option<(String, InputActivity)>,
    auto_muted_endpoint: Option<String>,
    voice_live_since_ms: Option<u64>,
    speech_mute_retry: Option<MuteRetry>,
    config_modified: Option<SystemTime>,
    mic_in_use: bool,
    available_update: Option<updater::UpdateInfo>,
}

struct AudioNotificationRegistration {
    hwnd: HWND,
    enumerator: IMMDeviceEnumerator,
    endpoint_callback: IMMNotificationClient,
    volume_callback: IAudioEndpointVolumeCallback,
    volume: Option<IAudioEndpointVolume>,
    device_id: Option<String>,
    render_volume_callback: Option<IAudioEndpointVolumeCallback>,
    render_volume: Option<IAudioEndpointVolume>,
    render_device_id: Option<String>,
    render_device_name: Option<String>,
    render_form_factor: audio_devices::EndpointFormFactorKind,
    render_generation: u64,
    properties_volume: Option<(String, IAudioEndpointVolume)>,
    properties_callback: IAudioEndpointVolumeCallback,
}

impl AudioNotificationRegistration {
    fn new(hwnd: HWND) -> Result<Self> {
        let enumerator = audio_device_enumerator()?;
        let endpoint_callback: IMMNotificationClient =
            windows_core::ComObject::new(AudioDeviceNotificationSink { hwnd }).into_interface();
        let volume_callback: IAudioEndpointVolumeCallback =
            windows_core::ComObject::new(AudioEndpointVolumeSink {
                hwnd,
                message: WM_AUDIO_MUTE_STATE_CHANGED,
            })
            .into_interface();
        unsafe {
            enumerator
                .RegisterEndpointNotificationCallback(&endpoint_callback)
                .context("register audio endpoint notification callback")?;
        }

        Ok(Self {
            hwnd,
            enumerator,
            endpoint_callback,
            volume_callback,
            volume: None,
            device_id: None,
            render_volume_callback: None,
            render_volume: None,
            render_device_id: None,
            render_device_name: None,
            render_form_factor: audio_devices::EndpointFormFactorKind::Other,
            render_generation: 0,
            properties_volume: None,
            properties_callback: windows_core::ComObject::new(AudioEndpointVolumeSink {
                hwnd,
                message: WM_DEVICE_PROPERTIES_CHANGED,
            })
            .into_interface(),
        })
    }

    fn rebind_indicator_capture_volume(&mut self) -> Result<()> {
        let indicator_id = current_indicator_device_id();
        let device = match unsafe { capture_device(&self.enumerator, indicator_id.as_deref()) } {
            Ok(device) => device,
            Err(err) => {
                self.unregister_volume_callback();
                return Err(err);
            }
        };
        let device_id = unsafe { endpoint_device_id(&device)? };
        if self.device_id.as_deref() == Some(device_id.as_str())
            && self
                .volume
                .as_ref()
                .is_some_and(|volume| unsafe { volume.GetMute() }.is_ok())
        {
            return Ok(());
        }

        let volume: IAudioEndpointVolume = unsafe {
            device
                .Activate(CLSCTX_ALL, None)
                .context("activate endpoint volume for mute notifications")?
        };
        unsafe {
            volume
                .RegisterControlChangeNotify(&self.volume_callback)
                .context("register endpoint mute notification callback")?;
        }

        if let Some(previous_volume) = self.volume.replace(volume) {
            unsafe {
                if let Err(err) =
                    previous_volume.UnregisterControlChangeNotify(&self.volume_callback)
                {
                    eprintln!("failed to unregister stale endpoint mute callback: {err:?}");
                }
            }
        }

        self.device_id = Some(device_id);
        Ok(())
    }

    fn shutdown(mut self) {
        self.clear_properties_volume();
        self.unregister_render_volume_callback();
        self.unregister_volume_callback();
        self.unregister_endpoint_callback();
    }

    fn clear_properties_volume(&mut self) {
        if let Some((_, volume)) = self.properties_volume.take() {
            unsafe {
                let _ = volume.UnregisterControlChangeNotify(&self.properties_callback);
            }
        }
    }

    fn watch_properties_volume(&mut self, id: Option<&str>) -> Result<()> {
        if self.properties_volume.as_ref().map(|(id, _)| id.as_str()) == id {
            return Ok(());
        }
        self.clear_properties_volume();
        if let Some(id) = id {
            let wide_id = wide(id);
            let volume: IAudioEndpointVolume = unsafe {
                let device = self.enumerator.GetDevice(PCWSTR(wide_id.as_ptr()))?;
                device.Activate(CLSCTX_ALL, None)?
            };
            unsafe {
                volume.RegisterControlChangeNotify(&self.properties_callback)?;
            }
            self.properties_volume = Some((id.to_owned(), volume));
        }
        Ok(())
    }

    fn unregister_volume_callback(&mut self) {
        if let Some(volume) = self.volume.take() {
            unsafe {
                if let Err(err) = volume.UnregisterControlChangeNotify(&self.volume_callback) {
                    eprintln!("failed to unregister endpoint mute callback: {err:?}");
                }
            }
        }
        self.device_id = None;
    }

    fn unregister_endpoint_callback(&self) {
        unsafe {
            if let Err(err) = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.endpoint_callback)
            {
                eprintln!("failed to unregister audio endpoint notification callback: {err:?}");
            }
        }
    }
}

#[windows_core::implement(IAudioEndpointVolumeCallback)]
struct AudioEndpointVolumeSink {
    hwnd: HWND,
    message: u32,
}

impl windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback_Impl
    for AudioEndpointVolumeSink_Impl
{
    fn OnNotify(&self, _pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        post_audio_window_message(self.hwnd, self.message);
        Ok(())
    }
}

#[windows_core::implement(IMMNotificationClient)]
struct AudioDeviceNotificationSink {
    hwnd: HWND,
}

impl AudioDeviceNotificationSink_Impl {
    fn post_rebind(&self) {
        post_audio_window_message(self.hwnd, WM_AUDIO_ENDPOINT_CHANGED);
    }
}

impl windows::Win32::Media::Audio::IMMNotificationClient_Impl for AudioDeviceNotificationSink_Impl {
    fn OnDeviceStateChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _dwnewstate: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        self.post_rebind();
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        self.post_rebind();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        self.post_rebind();
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eCapture {
            self.post_rebind();
        } else if flow == eRender && role == eConsole {
            // One shot per switch: SetDefaultEndpoint updates all three roles,
            // and only the console role matches the endpoint we watch.
            post_audio_window_message(self.hwnd, WM_OUTPUT_DEVICE_CHANGED);
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        key: &windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY,
    ) -> windows::core::Result<()> {
        if *key == PKEY_Device_DeviceDesc || *key == PKEY_Device_FriendlyName
            || *key == PKEY_DEVICE_INTERFACE_FRIENDLY_NAME
        {
            post_audio_window_message(self.hwnd, WM_OUTPUT_NAMES_CHANGED);
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct ActiveHoldHotkey {
    id: String,
    endpoints: Vec<(String, bool)>,
}

#[derive(Clone, Debug)]
struct DeafenRestore {
    mic_endpoint: Option<String>,
    mic_was_muted: bool,
    output_was_muted: bool,
}

#[derive(Clone, Debug)]
struct ActiveDeafenHold {
    id: String,
    mic_endpoint: Option<(String, bool)>,
    output_was_muted: Option<bool>,
}

#[derive(Clone, Debug)]
struct DuckedOutput {
    device_id: String,
    previous_level: f32,
    target_level: f32,
}

#[derive(Clone, Debug)]
struct ActiveOutputDuckHold {
    id: String,
    device_id: String,
    previous_level: f32,
}

#[derive(Clone, Debug)]
struct ActiveMicListenHold {
    id: String,
    endpoint_id: String,
    previous_enabled: bool,
    listen_target: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotificationAction {
    ToggleMute,
    Mute,
    Unmute,
    OpenSettings,
    UpdateNow,
    ViewUpdate,
    WhatsNew,
    ExitAll,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct LastUpdateNotification {
    version: String,
    release_url: String,
    #[serde(default)]
    shown: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ModifierState {
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct OverlayConfig {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub theme_fonts: std::collections::BTreeMap<String, String>,
    #[serde(default = "default_overlay_enabled")]
    pub enabled: bool,
    #[serde(default = "default_overlay_visibility")]
    pub visibility: String,
    #[serde(default = "default_overlay_display")]
    pub display: String,
    #[serde(default = "default_overlay_position_x")]
    pub position_x: f64,
    #[serde(default = "default_overlay_position_y")]
    pub position_y: f64,
    #[serde(default = "default_overlay_duration_secs")]
    pub duration_secs: f64,
    #[serde(default = "default_overlay_scale")]
    pub scale: u32,
    #[serde(default = "default_overlay_theme")]
    pub theme: String,
    #[serde(default)]
    pub show_text: bool,
    #[serde(default = "default_overlay_muted_label")]
    pub muted_label: String,
    #[serde(default = "default_overlay_unmuted_label")]
    pub unmuted_label: String,
    #[serde(default = "default_overlay_variant")]
    pub variant: String,
    #[serde(default = "crate::overlay_icons::default_overlay_icon_pair")]
    pub icon_pair: String,
    /// Per-theme overrides; absent entries retain the theme's original geometry.
    #[serde(default)]
    pub corner_radii: std::collections::BTreeMap<String, u8>,
    /// Optional RGB overrides per theme, in normal and muted order.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub theme_colors: std::collections::BTreeMap<String, [Option<u32>; 2]>,
    /// Turns see-through while the pointer is over it (pass-through mode only).
    #[serde(default = "default_true")]
    pub fade_on_hover: bool,
    #[serde(default = "default_overlay_behaviour")]
    pub behaviour: String,
    #[serde(default = "default_overlay_single_click")]
    pub single_click: OverlayActionBinding,
    #[serde(default)]
    pub double_click: OverlayActionBinding,
    #[serde(default)]
    pub middle_click: OverlayActionBinding,
    #[serde(default)]
    pub right_click: OverlayActionBinding,
    #[serde(default)]
    pub wheel_up: OverlayActionBinding,
    #[serde(default)]
    pub wheel_down: OverlayActionBinding,
    #[serde(default, skip_serializing)]
    pub single_click_action: Option<HotkeyAction>,
    #[serde(default, skip_serializing)]
    pub double_click_action: Option<HotkeyAction>,
    #[serde(default, skip_serializing)]
    pub middle_click_action: Option<HotkeyAction>,
    #[serde(default, skip_serializing)]
    pub right_click_action: Option<HotkeyAction>,
    #[serde(default, skip_serializing)]
    pub wheel_up_action: Option<HotkeyAction>,
    #[serde(default, skip_serializing)]
    pub wheel_down_action: Option<HotkeyAction>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct OverlayActionBinding {
    #[serde(default)]
    pub action: Option<HotkeyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_2: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayDisplay {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub primary: bool,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enabled: default_overlay_enabled(),
            visibility: default_overlay_visibility(),
            display: default_overlay_display(),
            position_x: default_overlay_position_x(),
            position_y: default_overlay_position_y(),
            duration_secs: default_overlay_duration_secs(),
            scale: default_overlay_scale(),
            theme: default_overlay_theme(),
            show_text: false,
            muted_label: default_overlay_muted_label(),
            unmuted_label: default_overlay_unmuted_label(),
            variant: default_overlay_variant(),
            icon_pair: crate::overlay_icons::default_overlay_icon_pair(),
            corner_radii: std::collections::BTreeMap::new(),
            theme_fonts: Default::default(),
            theme_colors: Default::default(),
            fade_on_hover: true,
            behaviour: default_overlay_behaviour(),
            single_click: default_overlay_single_click(),
            double_click: OverlayActionBinding::default(),
            middle_click: OverlayActionBinding::default(),
            right_click: OverlayActionBinding::default(),
            wheel_up: OverlayActionBinding::default(),
            wheel_down: OverlayActionBinding::default(),
            single_click_action: None,
            double_click_action: None,
            middle_click_action: None,
            right_click_action: None,
            wheel_up_action: None,
            wheel_down_action: None,
        }
    }
}

fn default_overlay_enabled() -> bool {
    true
}

fn default_overlay_visibility() -> String {
    "WhenMuted".to_string()
}

fn default_overlay_display() -> String {
    OVERLAY_DISPLAY_PRIMARY.to_string()
}

fn default_overlay_position_x() -> f64 {
    50.0
}

fn default_overlay_position_y() -> f64 {
    80.0
}

fn default_overlay_duration_secs() -> f64 {
    2.0
}

fn default_overlay_scale() -> u32 {
    100
}

fn default_overlay_theme() -> String {
    crate::gpui_overlay::theme::DEFAULT_THEME.to_string()
}

fn default_overlay_muted_label() -> String {
    "Microphone muted".to_string()
}

fn default_overlay_unmuted_label() -> String {
    "Microphone on".to_string()
}

fn default_overlay_variant() -> String {
    "MicIcon".to_string()
}

fn default_overlay_behaviour() -> String {
    "PassThrough".to_string()
}

fn default_overlay_single_click() -> OverlayActionBinding {
    OverlayActionBinding {
        action: Some(HotkeyAction::ToggleMute),
        target: None,
        target_2: None,
    }
}

pub fn overlay_displays() -> Vec<OverlayDisplay> {
    let mut monitors = Vec::<MonitorSnapshot>::new();
    let mut friendly_names = display_config_target_names();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(collect_monitor_snapshot),
            LPARAM(&mut monitors as *mut _ as isize),
        );
    }

    if monitors.is_empty() {
        return vec![OverlayDisplay {
            id: OVERLAY_DISPLAY_PRIMARY.to_string(),
            label: "Primary display".to_string(),
            detail: "Windows primary monitor".to_string(),
            primary: true,
        }];
    }

    monitors
        .into_iter()
        .enumerate()
        .map(|(index, monitor)| {
            let display_number = index + 1;
            let fallback_label = if monitor.primary {
                format!("Display {display_number} (primary)")
            } else {
                format!("Display {display_number}")
            };
            let friendly_name = friendly_names.pop_front().filter(|name| !name.is_empty());
            let label = match (friendly_name, monitor.primary) {
                (Some(name), true) => format!("{name} – Display {display_number} (primary)"),
                (Some(name), false) => format!("{name} – Display {display_number}"),
                (None, _) => fallback_label,
            };
            let width = monitor.rect.right - monitor.rect.left;
            let height = monitor.rect.bottom - monitor.rect.top;
            OverlayDisplay {
                id: if monitor.primary {
                    OVERLAY_DISPLAY_PRIMARY.to_string()
                } else {
                    monitor.device_name
                },
                label,
                detail: format!("{width} x {height}"),
                primary: monitor.primary,
            }
        })
        .collect()
}

#[derive(Clone)]
struct MonitorSnapshot {
    rect: RECT,
    device_name: String,
    primary: bool,
}

unsafe extern "system" fn collect_monitor_snapshot(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorSnapshot>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        monitors.push(MonitorSnapshot {
            rect: info.rcMonitor,
            device_name: format!("Monitor{}", monitors.len() + 1),
            primary: (info.dwFlags & 1) != 0,
        });
    }
    true.into()
}

fn display_config_target_names() -> VecDeque<String> {
    let mut path_count = 0;
    let mut mode_count = 0;
    let flags = QDC_ONLY_ACTIVE_PATHS;

    let status = unsafe { GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count) };
    if status != ERROR_SUCCESS || path_count == 0 {
        return VecDeque::new();
    }

    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
    let status = unsafe {
        QueryDisplayConfig(
            flags,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return VecDeque::new();
    }

    paths.truncate(path_count as usize);
    paths
        .iter()
        .filter_map(|path| display_config_target_name(path))
        .collect()
}

fn display_config_target_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    let mut target_name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    target_name.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
        adapterId: path.targetInfo.adapterId,
        id: path.targetInfo.id,
    };

    let status = unsafe {
        DisplayConfigGetDeviceInfo(&mut target_name.header as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER)
    };
    if status != 0 {
        return None;
    }

    let name = wide_slice_to_string(&target_name.monitorFriendlyDeviceName);
    if name.is_empty() { None } else { Some(name) }
}

fn wide_slice_to_string(value: &[u16]) -> String {
    let len = value
        .iter()
        .position(|item| *item == 0)
        .unwrap_or(value.len());
    String::from_utf16_lossy(&value[..len]).trim().to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TrayIconConfig {
    #[serde(default = "default_tray_icon_variant")]
    pub variant: String,
    #[serde(default = "crate::overlay_icons::default_overlay_icon_pair")]
    pub icon_pair: String,
    #[serde(default = "default_tray_icon_status_style")]
    pub status_style: String,
    #[serde(default = "default_tray_icon_show_mic_in_use")]
    pub show_mic_in_use: bool,
    #[serde(default)]
    pub mic_in_use_ignored_apps: Vec<String>,
    #[serde(default)]
    pub hide_mic_in_use_ignored_apps: bool,
}

impl Default for TrayIconConfig {
    fn default() -> Self {
        Self {
            variant: default_tray_icon_variant(),
            icon_pair: crate::overlay_icons::default_overlay_icon_pair(),
            status_style: default_tray_icon_status_style(),
            show_mic_in_use: default_tray_icon_show_mic_in_use(),
            mic_in_use_ignored_apps: Vec::new(),
            hide_mic_in_use_ignored_apps: false,
        }
    }
}

fn default_tray_icon_variant() -> String {
    "StatusMic".to_string()
}

fn default_tray_icon_status_style() -> String {
    "Colored".to_string()
}

fn default_tray_icon_show_mic_in_use() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SoundSettings {
    #[serde(default = "default_sounds_enabled")]
    pub enabled: bool,
    #[serde(default = "default_sound_volume")]
    pub volume: u8,
    #[serde(default = "default_sound_theme")]
    pub mute_theme: String,
    #[serde(default = "default_sound_theme")]
    pub unmute_theme: String,
    #[serde(default)]
    pub custom_sounds: Vec<CustomSound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_mute_sound: Option<CustomSound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_unmute_sound: Option<CustomSound>,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            enabled: default_sounds_enabled(),
            volume: default_sound_volume(),
            mute_theme: default_sound_theme(),
            unmute_theme: default_sound_theme(),
            custom_sounds: Vec::new(),
            custom_mute_sound: None,
            custom_unmute_sound: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CustomSound {
    #[serde(default = "default_custom_sound_id")]
    pub id: String,
    pub path: PathBuf,
    pub original_file_name: String,
}

fn default_custom_sound_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("custom-{nanos}")
}

fn default_sounds_enabled() -> bool {
    true
}

fn default_sound_volume() -> u8 {
    20
}

fn default_sound_theme() -> String {
    "8bit".to_string()
}

fn default_volume_sound_settings() -> SoundSettings {
    SoundSettings {
        enabled: false,
        mute_theme: "soft".to_string(),
        unmute_theme: "soft".to_string(),
        ..SoundSettings::default()
    }
}

fn default_module_microphone() -> bool {
    true
}

fn default_module_volume() -> bool {
    false
}

fn default_volume_wheel_step() -> u8 {
    2
}

fn default_volume_click_left() -> VolumeClickAction {
    VolumeClickAction::Popup
}

fn default_volume_click_double() -> VolumeClickAction {
    VolumeClickAction::OpenMixer
}

fn default_volume_click_middle() -> VolumeClickAction {
    VolumeClickAction::ToggleMute
}

fn default_volume_tray_enabled() -> bool {
    true
}

fn default_ring_clockwise() -> bool {
    true
}

fn default_volume_tray_color() -> String {
    "#5CA8FF".to_string()
}

fn default_volume_osd_enabled() -> bool {
    true
}

fn default_volume_osd_theme() -> String {
    default_overlay_theme()
}

fn default_volume_osd_display() -> String {
    VOLUME_OSD_DISPLAY_CURSOR.to_string()
}

fn default_volume_osd_position_x() -> f32 {
    50.0
}

fn default_volume_osd_position_y() -> f32 {
    92.0
}

fn default_volume_osd_duration_ms() -> u32 {
    1_500
}

fn default_volume_osd_show_on_device_change() -> bool {
    true
}

/// Existing installs omit this object: microphone stays on, volume stays off.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModulesConfig {
    #[serde(default = "default_module_microphone")]
    pub microphone: bool,
    #[serde(default = "default_module_volume")]
    pub volume: bool,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self {
            microphone: default_module_microphone(),
            volume: default_module_volume(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum WheelZone {
    Off,
    #[default]
    TrayIcon,
    NotificationArea,
    Taskbar,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VolumeWheelConfig {
    #[serde(default)]
    pub zone: WheelZone,
    #[serde(default = "default_volume_wheel_step")]
    pub step_percent: u8,
    /// The wheel over an app's taskbar button changes that app's volume.
    #[serde(default = "default_true")]
    pub app_buttons: bool,
    /// Only the output volume can be adjusted over a covered taskbar.
    #[serde(default)]
    pub allow_fullscreen: bool,
}

impl Default for VolumeWheelConfig {
    fn default() -> Self {
        Self {
            zone: WheelZone::default(),
            step_percent: default_volume_wheel_step(),
            app_buttons: true,
            allow_fullscreen: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum VolumeClickAction {
    #[default]
    None,
    Popup,
    ToggleMute,
    OpenMixer,
    OpenSoundSettings,
    NextOutputDevice,
    OpenSettings,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VolumeClicksConfig {
    #[serde(default = "default_volume_click_left")]
    pub left: VolumeClickAction,
    #[serde(default = "default_volume_click_double")]
    pub double: VolumeClickAction,
    #[serde(default = "default_volume_click_middle")]
    pub middle: VolumeClickAction,
}

impl Default for VolumeClicksConfig {
    fn default() -> Self {
        Self {
            left: default_volume_click_left(),
            double: default_volume_click_double(),
            middle: default_volume_click_middle(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum VolumeTraySkin {
    #[default]
    Rings,
    Digits,
    Bar,
    Speaker,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
/// Same choices as the microphone icon's color.
pub enum TrayColorMode {
    /// Green level, red when muted (like the mic status colors).
    #[serde(alias = "Custom")]
    Colored,
    /// Taskbar ink only.
    Monochrome,
    /// Windows accent (WinUI accent fill).
    #[default]
    #[serde(alias = "Accent")]
    SystemColor,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VolumeTrayIconConfig {
    #[serde(default = "default_volume_tray_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub skin: VolumeTraySkin,
    #[serde(default)]
    pub color: TrayColorMode,
    #[serde(default = "default_volume_tray_color")]
    pub custom_color: String,
    /// Rings skin: where the arc starts.
    #[serde(default)]
    pub ring_start: RingStart,
    /// Rings skin: the arc grows clockwise.
    #[serde(default = "default_ring_clockwise")]
    pub ring_clockwise: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum RingStart {
    #[default]
    Top,
    Bottom,
}

impl Default for VolumeTrayIconConfig {
    fn default() -> Self {
        Self {
            enabled: default_volume_tray_enabled(),
            skin: VolumeTraySkin::default(),
            color: TrayColorMode::default(),
            custom_color: default_volume_tray_color(),
            ring_start: RingStart::default(),
            ring_clockwise: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum VolumeOsdVisibility {
    #[default]
    OnChange,
    OnChangeAndWhileMuted,
}

/// Only overrides are persisted. Each role otherwise keeps the theme's typography.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct OverlayFonts {
    pub main: Option<String>,
    pub secondary: Option<String>,
}

/// Popup shown when the output volume changes. `display` uses the same ids as
/// [`OverlayConfig::display`], plus [`VOLUME_OSD_DISPLAY_CURSOR`].
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct VolumeOsdConfig {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub theme_fonts: std::collections::BTreeMap<String, OverlayFonts>,
    /// Also takes the keyboard volume keys, so the Windows flyout never shows
    /// next to this OSD.
    #[serde(default = "default_volume_osd_enabled")]
    pub enabled: bool,
    #[serde(default = "default_volume_osd_theme")]
    pub theme: String,
    #[serde(default = "default_volume_osd_display")]
    pub display: String,
    #[serde(default = "default_volume_osd_position_x")]
    pub position_x: f32,
    #[serde(default = "default_volume_osd_position_y")]
    pub position_y: f32,
    #[serde(default = "default_volume_osd_duration_ms")]
    pub duration_ms: u32,
    #[serde(default)]
    pub visibility: VolumeOsdVisibility,
    #[serde(default = "default_volume_osd_show_on_device_change")]
    pub show_on_device_change: bool,
    /// Caps, Num and Scroll Lock toggles show in the OSD.
    #[serde(default = "default_true")]
    pub show_on_lock_keys: bool,
    /// Size scale in percent, like the mic overlay's.
    #[serde(default = "default_volume_osd_scale")]
    pub scale: u32,
    /// Per-theme corner radius overrides, like `OverlayConfig::corner_radii`.
    #[serde(default)]
    pub corner_radii: std::collections::BTreeMap<String, u8>,
    /// Optional RGB overrides per theme, in normal and muted order.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub theme_colors: std::collections::BTreeMap<String, [Option<u32>; 2]>,
    /// Turns see-through while the pointer is over it.
    #[serde(default = "default_true")]
    pub fade_on_hover: bool,
    /// Volume and track controls take precedence over fading while enabled.
    #[serde(default)]
    pub interactive: bool,
}

fn default_volume_osd_scale() -> u32 {
    100
}

impl Default for VolumeOsdConfig {
    fn default() -> Self {
        Self {
            enabled: default_volume_osd_enabled(),
            theme: default_volume_osd_theme(),
            display: default_volume_osd_display(),
            position_x: default_volume_osd_position_x(),
            position_y: default_volume_osd_position_y(),
            duration_ms: default_volume_osd_duration_ms(),
            visibility: VolumeOsdVisibility::default(),
            show_on_device_change: default_volume_osd_show_on_device_change(),
            show_on_lock_keys: true,
            scale: default_volume_osd_scale(),
            corner_radii: Default::default(),
            theme_fonts: Default::default(),
            theme_colors: Default::default(),
            fade_on_hover: true,
            interactive: false,
        }
    }
}

/// The music widget: the playing track in the volume OSD's look.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct MusicConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// A play/pause (or stop) media key shows the track and its new state.
    #[serde(default = "default_true")]
    pub on_play_pause: bool,
    /// A next/previous media key shows the track it switched to.
    #[serde(default = "default_true")]
    pub on_skip: bool,
    /// The playlist moving on by itself shows the next song.
    #[serde(default = "default_true")]
    pub up_next: bool,
    /// The volume OSD shows the playing track above its meter.
    #[serde(default = "default_true")]
    pub on_volume_change: bool,
    #[serde(default = "default_music_duration_ms")]
    pub duration_ms: u32,
}

fn default_true() -> bool {
    true
}

fn default_music_duration_ms() -> u32 {
    3_000
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            on_play_pause: true,
            on_skip: true,
            up_next: true,
            on_volume_change: true,
            duration_ms: default_music_duration_ms(),
        }
    }
}

/// Output-volume settings. `sound` matches [`SoundSettings`] so the sounds UI
/// can bind the same controls; `enabled` defaults to false when the object is absent.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct VolumeConfig {
    #[serde(default)]
    pub ducking: volume_sessions::ducking::Config,
    #[serde(default)]
    pub dual: dual_output::Config,
    // A switcher preference, independent of the audio route and calibration key.
    #[serde(default = "default_true")]
    pub hide_dual_speakers: bool,
    #[serde(default)]
    pub wheel: VolumeWheelConfig,
    #[serde(default)]
    pub clicks: VolumeClicksConfig,
    #[serde(default)]
    pub tray_icon: VolumeTrayIconConfig,
    #[serde(default)]
    pub osd: VolumeOsdConfig,
    #[serde(default)]
    pub music: MusicConfig,
    #[serde(default = "default_volume_sound_settings")]
    pub sound: SoundSettings,
    #[serde(default)]
    pub popup: VolumePopupConfig,
    /// Endpoint ids. Empty means cycle every active render device.
    #[serde(default)]
    pub favorite_output_devices: Vec<String>,
}

impl Default for VolumeConfig {
    fn default() -> Self {
        Self {
            ducking: Default::default(),
            dual: Default::default(),
            hide_dual_speakers: true,
            wheel: VolumeWheelConfig::default(),
            clicks: VolumeClicksConfig::default(),
            tray_icon: VolumeTrayIconConfig::default(),
            osd: VolumeOsdConfig::default(),
            music: MusicConfig::default(),
            sound: default_volume_sound_settings(),
            popup: VolumePopupConfig::default(),
            favorite_output_devices: Vec::new(),
        }
    }
}

/// Appearance and orientation are independent in the tray mixer.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum VolumePopupStyle {
    #[default]
    Fluent,
    Mini,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum VolumePopupLayout {
    // Both old row layouts were horizontal. Keep the file readable by older builds.
    #[default]
    #[serde(rename = "Labeled", alias = "Compact", alias = "Horizontal")]
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct VolumePopupConfig {
    pub style: VolumePopupStyle,
    pub layout: VolumePopupLayout,
    /// Show the device name and output switcher.
    pub device_header: bool,
    /// Place output after the apps (bottom or right).
    pub device_at_bottom: bool,
}

impl Default for VolumePopupConfig {
    fn default() -> Self {
        Self {
            style: VolumePopupStyle::default(),
            layout: VolumePopupLayout::default(),
            device_header: true,
            device_at_bottom: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HoldToMuteSettings {
    #[serde(default = "default_hold_to_mute_play_sounds")]
    pub play_sounds: bool,
    #[serde(default = "default_hold_to_mute_show_overlay")]
    pub show_overlay: bool,
    #[serde(default)]
    pub volume_override: Option<u8>,
    #[serde(default)]
    pub mute_theme_override: Option<String>,
    #[serde(default)]
    pub unmute_theme_override: Option<String>,
}

impl Default for HoldToMuteSettings {
    fn default() -> Self {
        Self {
            play_sounds: default_hold_to_mute_play_sounds(),
            show_overlay: default_hold_to_mute_show_overlay(),
            volume_override: None,
            mute_theme_override: None,
            unmute_theme_override: None,
        }
    }
}

fn default_hold_to_mute_play_sounds() -> bool {
    true
}

fn default_hold_to_mute_show_overlay() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AutoMuteSettings {
    #[serde(default)]
    pub mute_on_startup: bool,
    #[serde(default)]
    pub after_inactivity_enabled: bool,
    #[serde(default = "default_auto_mute_after_inactivity_minutes")]
    pub after_inactivity_minutes: u16,
    #[serde(default)]
    pub after_silence_enabled: bool,
    #[serde(default = "default_silence_seconds")]
    pub after_silence_seconds: u16,
    #[serde(default = "default_true")]
    pub speech_only_when_in_use: bool,
    #[serde(default)]
    pub unmute_on_activity: bool,
    #[serde(default = "default_auto_mute_play_sounds")]
    pub play_sounds: bool,
}

impl Default for AutoMuteSettings {
    fn default() -> Self {
        Self {
            mute_on_startup: false,
            after_inactivity_enabled: false,
            after_inactivity_minutes: default_auto_mute_after_inactivity_minutes(),
            after_silence_enabled: false,
            after_silence_seconds: default_silence_seconds(),
            speech_only_when_in_use: true,
            unmute_on_activity: false,
            play_sounds: default_auto_mute_play_sounds(),
        }
    }
}

fn default_silence_seconds() -> u16 {
    5
}

fn default_auto_mute_after_inactivity_minutes() -> u16 {
    5
}

fn default_auto_mute_play_sounds() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundTheme {
    pub id: &'static str,
    pub label: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicDevice {
    pub id: String,
    pub name: String,
    pub system_name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub system_name: String,
    pub is_default: bool,
    pub form_factor: audio_devices::EndpointFormFactorKind,
}

impl MicDevice {
    pub fn display_name(&self, mode: &str) -> String {
        display_audio_device_name(&self.name, &self.system_name, mode)
    }
}

impl AudioDevice {
    pub fn display_name(&self, mode: &str) -> String {
        display_audio_device_name(&self.name, &self.system_name, mode)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WindowsAccent {
    accent: (u8, u8, u8),
}

const FALLBACK_WINDOWS_ACCENT: (u8, u8, u8) = (250, 121, 48);

impl Default for WindowsAccent {
    fn default() -> Self {
        Self {
            accent: FALLBACK_WINDOWS_ACCENT,
        }
    }
}

impl WindowsAccent {
    pub fn load() -> Self {
        let fallback = Self::default();
        Self {
            accent: read_windows_accent_dword()
                .map(windows_accent_to_rgb)
                .filter(|accent| *accent != (0, 0, 0))
                .unwrap_or(fallback.accent),
        }
    }

    /// WinUI `AccentFillColorDefault`: `SystemAccentColorLight2` on dark
    /// surfaces, `SystemAccentColorDark1` on light ones. Windows precomputes
    /// these shades in `Explorer\Accent\AccentPalette`; fall back to the base
    /// accent when the palette is missing.
    pub fn fill(self, light_surface: bool) -> (u8, u8, u8) {
        read_accent_palette()
            .map(|palette| palette[if light_surface { 4 } else { 1 }])
            .unwrap_or(self.accent)
    }

    pub fn css_vars(self) -> String {
        let (r, g, b) = self.accent;
        format!(":root {{ --windows-accent: rgb({r}, {g}, {b}); }}")
    }
}

fn read_windows_accent_dword() -> Option<u32> {
    read_registry_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"),
        w!("AccentColorMenu"),
    )
    .or_else(|| read_registry_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor")))
    .or_else(|| {
        read_registry_dword(
            w!(r"Software\Microsoft\Windows\DWM"),
            w!("ColorizationColor"),
        )
    })
}

fn read_registry_dword(subkey: PCWSTR, value_name: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut data_size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value_name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut _ as *mut c_void),
            Some(&mut data_size),
        )
    };
    if status == ERROR_SUCCESS {
        Some(data)
    } else {
        None
    }
}

/// `AccentPalette`: Light3, Light2, Light1, Accent, Dark1, Dark2, Dark3, then
/// one unused entry; RGBA bytes each.
fn read_accent_palette() -> Option<[(u8, u8, u8); 7]> {
    let mut data = [0u8; 32];
    let mut data_size = data.len() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr() as *mut c_void),
            Some(&mut data_size),
        )
    };
    if status != ERROR_SUCCESS || data_size < 28 {
        return None;
    }
    let mut palette = [(0u8, 0u8, 0u8); 7];
    for (index, color) in palette.iter_mut().enumerate() {
        let i = index * 4;
        *color = (data[i], data[i + 1], data[i + 2]);
    }
    Some(palette)
}

fn windows_accent_to_rgb(value: u32) -> (u8, u8, u8) {
    (
        (value & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        ((value >> 16) & 0xff) as u8,
    )
}

fn windows_uses_light_system_theme() -> bool {
    read_registry_dword(
        w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
        w!("SystemUsesLightTheme"),
    )
    .unwrap_or(0)
        != 0
}

fn state_accent(muted: bool) -> (u8, u8, u8) {
    if muted { (220, 53, 69) } else { (40, 167, 69) }
}

impl Default for AppState {
    fn default() -> Self {
        let config = load_config().unwrap_or_default();
        Self {
            hwnd: HWND(null_mut()),
            hook: HHOOK(null_mut()),
            mouse_hook: HHOOK(null_mut()),
            shortcut: config.shortcut.clone(),
            hotkeys: config.hotkeys,
            hotkeys_paused: config.hotkeys_paused,
            sound_settings: config.sound_settings,
            hold_to_mute: config.hold_to_mute,
            auto_mute: config.auto_mute,
            overlay: config.overlay,
            tray_icon: config.tray_icon,
            advanced: config.advanced,
            modules: config.modules,
            volume: config.volume,
            output_volume: OutputVolumeState::default(),
            output_volume_seeded: false,
            welcome_completed: config.welcome_completed,
            welcome_hotkey_trial: config.welcome_hotkey_trial,
            modifiers: ModifierState::default(),
            muted: None,
            mute_failure: None,
            overlay_visible_until: None,
            shortcut_down: false,
            hotkeys_down: HashSet::new(),
            keyboard_holds_released: HashSet::new(),
            mouse_buttons_down: HashSet::new(),
            gamepad_inputs_down: HashSet::new(),
            gamepad_hotkeys_down: HashSet::new(),
            active_hold_hotkeys: Vec::new(),
            deafen_restore: None,
            active_deafen_holds: Vec::new(),
            ducked_output: None,
            active_output_duck_holds: Vec::new(),
            active_mic_listen_holds: Vec::new(),
            pending_hold_remutes: HashMap::new(),
            last_auto_mute_attempt: None,
            auto_muted_endpoint: None,
            voice_live_since_ms: None,
            speech_mute_retry: None,
            config_modified: config_modified_time(),
            mic_in_use: false,
            available_update: None,
        }
    }
}

unsafe impl Send for AppState {}
