#![windows_subsystem = "windows"]

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    ffi::c_void,
    fs,
    io::Cursor,
    mem::size_of,
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    sync::{
        Mutex, RwLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result};
use gilrs::{Button, EventType, GilrsBuilder};
use once_cell::sync::Lazy;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Source, buffer::SamplesBuffer};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Devices::{
            Display::{
                DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
                DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_TARGET_DEVICE_NAME,
                DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
                QueryDisplayConfig,
            },
            FunctionDiscovery::{PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName},
        },
        Foundation::{
            BOOL, CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_NOT_FOUND,
            ERROR_SUCCESS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
        },
        Graphics::{
            Dwm::{
                DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
                DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors,
                GetMonitorInfoW, HBITMAP, HDC, HMONITOR,
                MONITORINFO, SelectObject,
            },
        },
        Media::Audio::{
            AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDIO_VOLUME_NOTIFICATION_DATA,
            AudioSessionStateActive,
            DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole,
            Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback},
            IAudioCaptureClient, IAudioClient, WAVEFORMATEX,
            IAudioSessionControl, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
            IMMDeviceEnumerator, IMMNotificationClient, MMDeviceEnumerator, eCapture,
            eCommunications, eConsole, eRender,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, STGM_READ, STGM_READWRITE, StructuredStorage::PropVariantChangeType,
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            LibraryLoader::GetModuleHandleW,
            Registry::{
                HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
                RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
            },
            SystemInformation::GetTickCount64,
            Threading::{
                CreateMutexW, GetCurrentThread, GetCurrentThreadId, OpenProcess, SetThreadPriority,
                THREAD_PRIORITY_HIGHEST, PROCESS_NAME_FORMAT,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
            Variant::VT_LPWSTR,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            Input::{
                KeyboardAndMouse::{GetAsyncKeyState, GetDoubleClickTime, GetLastInputInfo, LASTINPUTINFO},
                XboxController::{
                    XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
                    XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
                    XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER,
                    XINPUT_GAMEPAD_LEFT_THUMB, XINPUT_GAMEPAD_RIGHT_SHOULDER,
                    XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START, XINPUT_GAMEPAD_X,
                    XINPUT_GAMEPAD_Y, XINPUT_STATE, XInputGetState,
                },
            },
            Shell::{
                ExtractIconExW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CallNextHookEx, CallWindowProcW, CreateIcon, CreateIconFromResourceEx,
                CreatePopupMenu, CreateWindowExW, DI_NORMAL, DefWindowProcW, DestroyIcon,
                DestroyMenu, DestroyWindow, DispatchMessageW, DrawIconEx, EnumWindows, FindWindowW,
                GWL_WNDPROC, GetCursorPos, GetMessageW, GetWindowThreadProcessId,
                HHOOK, HICON,
                HMENU, IDC_ARROW, IDI_APPLICATION, IsIconic, IsWindowVisible, KBDLLHOOKSTRUCT,
                KillTimer, LR_DEFAULTSIZE, LoadCursorW, LoadIconW, MENU_ITEM_FLAGS, MSG,
                MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostMessageW, PostQuitMessage,
                PostThreadMessageW, RegisterClassW, RegisterWindowMessageW, SC_KEYMENU, SW_RESTORE,
                SW_SHOW, SendMessageW, SetForegroundWindow, SetMenuItemBitmaps, SetTimer,
                SetWindowLongPtrW, SetWindowsHookExW, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
                TPM_RETURNCMD, TrackPopupMenu, TranslateMessage, UnhookWindowsHookEx,
                WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
                WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMCOLORIZATIONCOLORCHANGED,
                WM_DWMCOMPOSITIONCHANGED, WM_ENDSESSION, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WM_KEYDOWN, WM_KEYUP,
                WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
                WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETTINGCHANGE,
                WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_THEMECHANGED, WM_TIMER,
                WM_WINDOWPOSCHANGED, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WNDPROC,
                WS_OVERLAPPED,
            },
        },
    },
    core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, PROPVARIANT, PWSTR, w},
};

mod audio_devices;
#[cfg(test)]
mod background_bench;
mod dual_output;
mod bt_media;
mod gpui_overlay;
mod native_overlay;
pub(crate) mod overlay_icons;
mod media_session;
mod volume_osd;
mod volume_popup;
mod volume_sessions;
mod taskbar_apps;
mod toast;
mod settings_ui;
pub mod updater;
#[path = "main_parts/wheel_volume.rs"]
#[allow(dead_code)] // module-private hit-test helpers; the tray hook uses the public surface
pub mod wheel_volume;
#[allow(dead_code)]
#[path = "main_parts/volume2_import.rs"]
mod volume2_import;

include!("main_parts/constants.rs");
include!("main_parts/models.rs");
include!("main_parts/globals.rs");
include!("main_parts/app_boot.rs");
include!("main_parts/gamepad.rs");
include!("main_parts/tray.rs");
include!("main_parts/volume_tray.rs");
include!("main_parts/hotkeys_mute.rs");
include!("main_parts/updates_overlay.rs");
include!("main_parts/mute_feedback.rs");
include!("main_parts/audio.rs");
include!("main_parts/voice_activity.rs");
include!("main_parts/bt_handsfree.rs");
include!("main_parts/volume.rs");
include!("main_parts/volume_input.rs");
include!("main_parts/runtime_config.rs");
include!("main_parts/input_utils.rs");
include!("main_parts/elevation.rs");
include!("main_parts/background.rs");

#[allow(dead_code)]
pub mod volume_tray_icons {
    include!("main_parts/volume_tray_icons.rs");
}
