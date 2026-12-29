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

### Tray mixer

Choose **Volume > Tray mixer > Layout** for compact rows, labeled sliders or vertical channels. In the vertical layout, the main output stays visible while you page through up to four apps at a time. Drag a slider, scroll over it or click its icon to mute. Click the device name to switch outputs.

Each slider lights up in the system accent color as audio plays. The brighter region follows the louder channel, while the handle stays at your chosen volume. Meters run only while the mixer is open.

### Smart ducking

In **Volume > Smart ducking**, enable **Lower volume during speech**. By default, when someone speaks in Discord, silence! reduces the active app's volume by 60%, waits half a second after speech stops and fades back in over 450 ms. Choose a specific game under **Turn down** to keep the rule active when switching windows. You can change the source, amount, hold time and fade duration.

Speech detection runs locally on audio from the selected app. It does not use your mic or save recordings. Any speech in that app can trigger the rule, including video playback. If Windows cannot capture the app separately, sustained audio in its sessions triggers ducking instead. In the mixer, the brighter fill shows the reduced level while the handle stays at your chosen volume on devices with channel controls.

### Dual output

Open **Dual output** in the sidebar. Select two speakers and turn on the switch. Silence uses the primary **Voicemeeter Input** virtual playback device. Leave the Voicemeeter mixer closed to avoid duplicate playback. Silence handles both speakers while running in the tray.

If the input is disabled, click **Enable input**. If Voicemeeter is missing, choose **Install Voicemeeter** to request Standard through WinGet or use the **VB-Audio** link to install it manually. Windows may ask for administrator approval. Restart Windows after installing the driver. Silence never reboots the PC automatically.

[Voicemeeter](https://voicemeeter.com/) is donationware by VB-Audio. You can [support the project or purchase a license](https://vb-audio.com/Services/licensing.htm). Professional use is subject to VB-Audio's licensing terms.

With **Dual output** on, select the pair by its speaker names in the tray or mixer, for example **Speakers + Big Sound**. Windows still calls the virtual device **Voicemeeter Input**.

**Hide individual speakers** keeps the two separate outputs out of the tray, mixer and output cycling even when you switch to headphones. If either speaker is a favorite, cycling includes the pair. The individual speakers remain available in **Devices** and **Dual output**.

To turn the pair on or off, right-click the volume tray icon and choose **Dual output**. If the volume icon is hidden, use the microphone icon instead.

Silence starts both physical outputs before routing Windows media playback through the virtual device. Normal shutdown or disabling the pair restores the previous output. Switching to unrelated headphones pauses playback on the pair. Apps pinned to a specific device bypass the Windows default. The Windows master volume and mute control both streams together. The **Volume** slider on each speaker sets its Windows volume directly, defaulting to 100%. Changes on the device also update Silence. The app restores the previous physical volumes when the pair stops or releases a speaker. It leaves device mute states unchanged.

Pause playback, place the microphone where you sit and press **Calibrate**. Silence waits up to four seconds for the virtual input and both speakers to go quiet. A short sound restarts the quiet interval. Each pass plays four quiet sweeps with the physical endpoint levels temporarily at 100%. The app restores the levels unless you adjusted them during the pass. It checks a proposed delay with a second measurement and keeps it only if timing improves. Audio is analyzed locally.

**Play clicks** sends four clicks through the live Windows mix. Move **Extra delay** left to delay A or right to delay B. The same virtual device remains selected in both directions. For a stereo pair and a bass speaker, choose **Mids and highs** on A and **Bass only** with **Mono** on B. Start with the 120 Hz crossover.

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

| Volume | Hotkeys |
| --- | --- |
| ![Taskbar volume controls and tray click actions](website/screenshots/volumewheel.png) | ![Global shortcuts for mute, mic monitoring, volume and playback](website/screenshots/hotkeys.png) |

| Overlay | Microphone |
| --- | --- |
| ![Microphone overlay preview with the Opal theme](website/screenshots/overlay.png) | ![Automatic mute after eight seconds without speech](website/screenshots/micmuting.png) |

| Action picker | Sounds |
| --- | --- |
| ![Searchable hotkey actions grouped by category](website/screenshots/picker.png) | ![Mute, unmute and hold sound effects](website/screenshots/sounds.png) |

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
