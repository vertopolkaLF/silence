const WM_TRAY: u32 = WM_APP + 1;
const WM_TOGGLE_MUTE: u32 = WM_APP + 2;
const WM_OVERLAY_POSITIONING: u32 = WM_APP + 3;
const WM_MUTE: u32 = WM_APP + 4;
const WM_UNMUTE: u32 = WM_APP + 5;
const WM_OPEN_SETTINGS: u32 = WM_APP + 6;
const WM_UPDATE_NOW: u32 = WM_APP + 7;
const WM_EXIT_ALL: u32 = WM_APP + 8;
const WM_WHATS_NEW: u32 = WM_APP + 9;
const WM_AUDIO_MUTE_STATE_CHANGED: u32 = WM_APP + 10;
const WM_AUDIO_ENDPOINT_CHANGED: u32 = WM_APP + 11;
const WM_MUTE_FAILED: u32 = WM_APP + 12;
const WM_OVERLAY_ACTION: u32 = WM_APP + 13;
/// `config.json` was saved by another silence! process; reload it now.
const WM_CONFIG_CHANGED: u32 = WM_APP + 14;
/// Default console render endpoint volume or mute changed.
/// `wparam`: `(generation & 0x3FFF_FFFF) << 2`, bit 0 = muted, bit 1 = own change.
/// `lparam`: master volume as `f32` bits (`0.0..=1.0`).
const WM_OUTPUT_VOLUME_CHANGED: u32 = WM_APP + 15;
/// Default console render device changed, or the render endpoint must be rebound.
const WM_OUTPUT_DEVICE_CHANGED: u32 = WM_APP + 16;
/// Wheel hit the configured zone. `wparam` carries the signed 16-bit delta.
const WM_VOLUME_WHEEL: u32 = WM_APP + 17;
/// Intercepted volume key-down. `wparam` is `VK_VOLUME_UP`, `VK_VOLUME_DOWN`, or `VK_VOLUME_MUTE`.
const WM_VOLUME_MEDIA_KEY: u32 = WM_APP + 18;
const ID_TRAY: u32 = 1;
/// Mouse messages for the output-volume icon. `lparam` is the raw mouse
/// message, same as `WM_TRAY` (the mic icon does not use `NOTIFYICON_VERSION_4`).
const WM_VOLUME_TRAY: u32 = WM_APP + 19;
/// From the volume popup: `wparam` 0 = set `lparam` percent, 1 = step by
/// `lparam` notches, 2 = toggle mute.
const WM_VOLUME_POPUP: u32 = WM_APP + 21;
/// The volume OSD was dragged; read `volume_osd::take_moved_position`.
pub(crate) const WM_VOLUME_OSD_MOVED: u32 = WM_APP + 22;
/// Settings "Move OSD" toggle: `wparam` 1 = on, 0 = off.
const WM_VOLUME_OSD_POSITIONING: u32 = WM_APP + 23;
/// A lock key or Shift went down or up; the lock states may have changed.
/// `wparam` is the virtual-key code, `lparam` 1 = down, 0 = up.
const WM_LOCK_KEY: u32 = WM_APP + 24;
/// The input hook thread queued hotkey actions in `HOOK_ACTIONS`.
const WM_HOOK_ACTIONS: u32 = WM_APP + 25;
/// Thread message to the input hook thread: unhook and install again.
const WM_REINSTALL_HOOKS: u32 = WM_APP + 26;
/// The audio worker read a new "microphone in use" state; `wparam` 1 = in use.
const WM_MIC_IN_USE: u32 = WM_APP + 27;
/// Focus the settings window and navigate directly to the Devices tab.
const WM_OPEN_DEVICES: u32 = WM_APP + 28;
/// The audio endpoint watched by the open settings properties page changed volume or mute.
const WM_DEVICE_PROPERTIES_CHANGED: u32 = WM_APP + 29;
const WM_DUAL_OUTPUT: u32 = WM_APP + 30;
const WM_OUTPUT_NAMES_CHANGED: u32 = WM_APP + 31;
const WM_TRAY_SELECTION: u32 = WM_APP + 32;
/// Second notify icon for output volume. The microphone icon keeps [`ID_TRAY`].
const ID_VOLUME_TRAY: u32 = 2;
const ID_STATE_TIMER: usize = 10;
const ID_OVERLAY_HIDE_TIMER: usize = 11;
const ID_OVERLAY_DRAG_TIMER: usize = 12;
const ID_TRAY_CLICK_TIMER: usize = 13;
const ID_TRAY_ADD_RETRY_TIMER: usize = 14;
const ID_MUTE_FAILURE_TIMER: usize = 15;
/// Rebuilds wheel hit rects. Runs only while the volume module is on and the zone is not Off.
const ID_WHEEL_REFRESH_TIMER: usize = 16;
/// Reinstalls a dropped low-level hook. Runs for the whole tray session.
const ID_HOOK_HEALTH_TIMER: usize = 17;
/// Fires once about 150 ms after the last own volume change in a burst.
const ID_VOLUME_SOUND_TIMER: usize = 18;
const ID_VOLUME_TRAY_CLICK_TIMER: usize = 19;
const ID_VOLUME_TRAY_ADD_RETRY_TIMER: usize = 20;
/// Reads the lock-key states shortly after a lock key or Shift moved.
const ID_LOCK_KEY_TIMER: usize = 21;
/// Restores Windows' native OSD window after a Bluetooth/external volume burst.
pub(crate) const ID_NATIVE_OSD_RESTORE_TIMER: usize = 22;
/// One-shot retry to locate Explorer's native OSD window if it was created lazily.
pub(crate) const ID_NATIVE_OSD_RETRY_TIMER: usize = 23;
/// Shows silence!'s OSD if an external/BT volume button hit 0% or 100% without changing level.
const ID_EXTERNAL_VOLUME_LIMIT_TIMER: usize = 24;
/// The key has been processed by then, so the toggle state is final.
const LOCK_KEY_SETTLE_MS: u32 = 40;
/// Longer than Windows' native OSD display timeout so restoring never flashes it.
pub(crate) const NATIVE_OSD_RESTORE_DELAY_MS: u32 = 3_500;
pub(crate) const NATIVE_OSD_RETRY_DELAY_MS: u32 = 40;
const EXTERNAL_VOLUME_LIMIT_DELAY_MS: u32 = 80;
const ID_MENU_TOGGLE: usize = 1001;
const ID_MENU_SETTINGS: usize = 1002;
const ID_MENU_EXIT: usize = 1003;
const ID_MENU_TITLE: usize = 1004;
const ID_MENU_INSTALL_UPDATE: usize = 1005;
const ID_MENU_DEVICES: usize = 1006;
const ID_MENU_INPUT_DEVICE_BASE: usize = 2000;
const ID_MENU_OUTPUT_DEVICE_BASE: usize = 3000;
const ID_MENU_MIC_APP_BASE: usize = 4000;
const ID_MENU_VOLUME_TITLE: usize = 5100;
const ID_MENU_VOLUME_MUTE: usize = 5101;
const ID_MENU_VOLUME_MIXER: usize = 5102;
const ID_MENU_VOLUME_SOUND: usize = 5103;
const ID_MENU_VOLUME_SETTINGS: usize = 5104;
const ID_MENU_VOLUME_EXIT: usize = 5105;
const ID_MENU_VOLUME_DEVICES: usize = 5106;
const ID_MENU_DUAL_OUTPUT: usize = 5107;
const MENU_POS_DEFAULT_OUTPUT: u32 = 2;
const MENU_POS_DEFAULT_INPUT: u32 = 3;
const SETTINGS_WINDOW_TITLE: &str = "silence!";
const APP_USER_MODEL_ID: &str = "Silence.SilenceV2";
const APP_PROTOCOL: &str = "silence";
const ARG_POST_INSTALL: &str = "--post-install";
/// New instance asks the running tray to exit, waits for its mutex, then
/// becomes the only instance. Used to hand over between elevated and normal.
const ARG_REPLACE: &str = "--replace";
/// Task Scheduler folder and name for the highest-privileges logon task.
const ELEVATED_TASK_NAME: &str = r"\silence!\silence-elevated";
const MAIN_INSTANCE_MUTEX: PCWSTR = w!("SilenceV2BackgroundApp");
const SETTINGS_INSTANCE_MUTEX: PCWSTR = w!("SilenceV2SettingsWindow");
const DWMWA_MICA_EFFECT: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(1029);
const TRAY_DOUBLE_CLICK_DELAY_MS: u32 = 500;
/// One tick after a burst of own volume changes (a wheel spin is a single tick).
const VOLUME_SOUND_DEBOUNCE_MS: u32 = 150;
const TRAY_ADD_RETRY_MS: u32 = 2_000;
const MIC_IN_USE_REFRESH_MS: u64 = 1_500;
const GILRS_ACTIVE_POLL_MS: u64 = 16;
const GAMEPAD_INACTIVE_POLL_MS: u64 = 1_000;
const XINPUT_CONNECTED_POLL_MS: u64 = 16;
const XINPUT_IDLE_POLL_MS: u64 = 1_000;
const ICON_RESOURCE_VERSION: u32 = 0x0003_0000;
const STARTUP_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_RUN_VALUE: &str = "silence!";
const XINPUT_TRIGGER_PRESS_THRESHOLD: u8 = 160;
const XINPUT_TRIGGER_RELEASE_THRESHOLD: u8 = 96;
const MAX_GAMEPAD_COMBO_INPUTS: usize = 2;

pub(crate) const HOTKEY_TARGET_ALL_MICROPHONES: &str = "__all_microphones__";
pub(crate) const OVERLAY_DISPLAY_PRIMARY: &str = "Primary";
/// Volume OSD follows the monitor under the cursor.
pub(crate) const VOLUME_OSD_DISPLAY_CURSOR: &str = "cursor";
pub(crate) const AUDIO_DEVICE_NAME_PRETTY: &str = "PrettyName";
pub(crate) const AUDIO_DEVICE_NAME_SYSTEM: &str = "SystemName";
pub(crate) const AUDIO_DEVICE_NAME_BOTH: &str = "Both";
pub(crate) const INDICATOR_DEVICE_AUTO: &str = "Auto";
pub(crate) const INDICATOR_DEVICE_DEFAULT: &str = "Default";

const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_NUMPAD0: u32 = 0x60;
const VK_F1: u32 = 0x70;
const VK_LBUTTON: u32 = 0x01;
const VK_RBUTTON: u32 = 0x02;
const VK_MBUTTON: u32 = 0x04;
const VK_XBUTTON1: u32 = 0x05;
const VK_XBUTTON2: u32 = 0x06;
const XBUTTON1: u32 = 0x0001;
const XBUTTON2: u32 = 0x0002;
const LLKHF_EXTENDED: u32 = 0x01;
const VK_VOLUME_MUTE: u32 = 0xAD;
const VK_VOLUME_DOWN: u32 = 0xAE;
const VK_VOLUME_UP: u32 = 0xAF;
/// `dwExtraInfo` tag for synthetic media key events sent as GSMTC fallback.
pub(crate) const SILENCE_SYNTHETIC_KEY_EXTRA_INFO: usize = 0x5349_4C45;
