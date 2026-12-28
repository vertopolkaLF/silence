<p align="center">
  <img src="assets/app.png" alt="silence! logo" width="128" height="128">
</p>

<h1 align="center">silence!</h1>

<p align="center">
  <b>Free, open-source microphone and volume controls for Windows. Mute your mic across apps, adjust individual apps from the taskbar and control media with global shortcuts.</b>
</p>

<p align="center">
  <a href="https://silencemute.fun/">Website</a>
  |
  <a href="https://github.com/vertopolkaLF/silence/releases">Download</a>
  |
  <a href="https://github.com/vertopolkaLF/silence/issues">Issues</a>
</p>

<p align="center">
  <img src="https://img.shields.io/github/downloads/vertopolkalf/silence/total?style=flat-square" alt="Downloads">
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-blue?style=flat-square" alt="Platform">
  <img src="https://img.shields.io/badge/Rust-2024-orange?style=flat-square" alt="Rust edition">
  <img src="https://img.shields.io/badge/UI-GPUI-green?style=flat-square" alt="UI framework">
</p>

---

## Overview

Choose microphone controls, volume controls, or both. Settings apply immediately and the app runs in the Windows tray.

## What's new in v3

- Scroll over an app on the taskbar to change its volume, or use the tray mixer.
- Use hotkeys for app volume, ducking, media playback and hold-to-listen mic monitoring.
- Show track titles, artists and cover art alongside volume changes.
- Customize microphone and volume overlays with live theme and font previews.
- Mute all microphones after a pause in speech with optional on-device detection.
- Adjust balance, enhancements and spatial audio on supported devices.

[Read the release notes](RELEASE_NOTES.md)

## Features

### Input and mute control

- Multiple hotkeys per action
- Toggle mute, force mute, force unmute
- Hold to mute, hold to unmute, or hold to toggle
- Optional "ignore modifiers" matching for more flexible shortcuts
- Microphone selection with an `All microphones` mode
- Default input and output device switching
- Open Settings from a hotkey

### Feedback and customization

- Visual overlay with mic icon or dot variants
- Overlay visibility modes: always visible, muted only, unmuted only, or after toggle
- Duration control for after-toggle visibility
- Custom overlay icon pairs from multiple icon packs
- Colored, monochrome, and system-color icon styles
- Dark or light overlay background
- Background opacity, content opacity, border, border radius, size scale, and position controls
- Optional text next to the overlay icon
- Tray icon variants: logo, mic status, or color dot
- Built-in sound themes plus custom audio files (`MP3`, `WAV`, `OGG`, `FLAC`)
- Separate hold-action sound overrides for volume, mute sound, and unmute sound

### Everyday quality-of-life

- Start with Windows
- Mute microphone on app launch
- Auto-mute after keyboard, mouse, and gamepad inactivity
- Optional speech-based auto-mute (off by default). After 1–120 seconds without speech, all microphones are muted. Audio is analyzed locally on the Windows default input, by default only while another app uses that input. Turning off the usage restriction keeps analysis running even between calls.
- Optional unmute on activity
- Optional sounds on auto-mute
- Double-click tray icon to open Settings, or disable that delay for faster single-click muting
- Mica background support
- Settings backup and restore
- In-app update flow

## Screenshots

The app follows the user's Windows accent color, so these screenshots intentionally show different colors instead of pretending everyone lives in the same theme box.

| Hotkeys | Devices |
| --- | --- |
| ![Hotkeys page with blue accent](website/screenshots/1.png) | ![Devices page with green accent](website/screenshots/2.png) |

| Sounds | Overlay |
| --- | --- |
| ![Sounds page with blue accent](website/screenshots/3.png) | ![Overlay page with red accent](website/screenshots/4.png) |

| Hold to Mute | Tray Icon |
| --- | --- |
| ![Hold to Mute page with purple accent](website/screenshots/5.png) | ![Tray Icon page with red accent](website/screenshots/6.png) |

| Auto-Mute | General |
| --- | --- |
| ![Auto-Mute page with blue accent](website/screenshots/7.png) | ![General and Import/Export page with green accent](website/screenshots/8.png) |

| About | Tray menu |
| --- | --- |
| ![About and Updates page with blue accent](website/screenshots/9.png) | ![Tray menu](website/screenshots/10.png) |

## Installation

### Download a release

1. Open the [releases page](https://github.com/vertopolkaLF/silence/releases).
2. Pick the package for your architecture:
   - Installer: `silence-<version>-windows-x64-setup.exe`, `silence-<version>-windows-x86-setup.exe`, or `silence-<version>-windows-arm64-setup.exe`
   - Portable: `silence-<version>-windows-x64-portable.zip`, `silence-<version>-windows-x86-portable.zip`, or `silence-<version>-windows-arm64-portable.zip`
3. Install it or extract the portable archive.
4. Launch `silence.exe`.

No MSIX packaging is required.

## Build from source

Requirements:

- Windows 10 or Windows 11
- [Rust](https://www.rust-lang.org/tools/install)
- NSIS if you want to build the installer bundle

Clone and run:

```powershell
git clone https://github.com/vertopolkaLF/silence.git
cd silence
cargo run              # tray app
cargo run -- --settings  # settings window only
```

Build a release app:

```powershell
cargo build --release --target x86_64-pc-windows-msvc
```

Build all release artifacts used by the project:

```powershell
.\build.ps1
```

The packaging script builds `x64`, `x86`, and `arm64` portable archives and NSIS installers into `dist\<version>`.

### GitHub Actions

The **Build Windows app and draft release** workflow builds all six packages on pushes to `main`, `beta` and version tags. Pull requests run the test suite. Packages and `SHA256SUMS.txt` are available as a workflow artifact for 14 days.

To prepare a release, update the version in `Cargo.toml` and `Cargo.lock`, then push a matching tag (for example, `v3.0.0`). Alternatively, run the workflow from the Actions tab with **Create or update a draft release** enabled; it uses the version from `Cargo.toml` and the selected commit. Disable that option for a manual build without a release.

After all packages build successfully, the workflow creates a **draft** GitHub release with generated release notes and attaches the installers, portable archives, and checksums. Publish it manually after reviewing it. Reruns can replace assets in a draft targeting the same commit; published releases and drafts targeting another commit are protected from replacement. The workflow uses the built-in `GITHUB_TOKEN`; no additional release secret is needed.

## Contributing

Bug reports, feature requests, and pull requests are welcome.

## License

This project is open source and available under the [Apache License 2.0](LICENSE).
