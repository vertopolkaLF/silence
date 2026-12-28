# GPUI overlay

The microphone indicator, volume OSD and mixer share one GPUI Windows renderer
in the tray process. Settings run in a separate process. Audio, hotkeys, the tray,
config persistence and visibility rules keep their Win32 message loop.

## Dependency choice

`gpui` remains on pinned Zed revision
`a84689073d296dfd39987bc7dd478e43ef76d83a`. The small Windows backend is
vendored in `vendor/gpui_windows` from that same revision, with the
`small-overlay` feature enabled. It defers unused render/font resources and
reduces driver-thread overhead. GPUI core is not vendored.
See [the background memory measurements](research/background-memory.md),
[the earlier memory investigation](research/gpui-memory.md) and
[the backend notes](../vendor/gpui_windows/README.md).

Keep GPUI's `windows-manifest` feature enabled. Its resource selects Common
Controls v6, required by GPUI's statically imported `TaskDialogIndirect`.
Without this manifest the executable can build successfully but Windows loads
the legacy `comctl32.dll` and aborts before `main` with `0xC0000139`.

## Ownership

- `src/gpui_overlay/runtime.rs` owns the command queue, GPUI application,
  graphics connection and per-window shutdown deadlines.
- `src/gpui_overlay/mod.rs` owns the microphone view, embedded SVG assets,
  DirectWrite text measurement, appearance and frame-driven transitions.
- `src/gpui_overlay/motion.rs` retargets from the current interpolated value.
  Repeated state updates do not restart an animation.
- `src/native_overlay.rs` and `src/volume_osd.rs` own native placement, window
  policy and input handling. They share the monitor snapshot in
  `src/gpui_overlay/displays.rs`.
- `src/gpui_overlay/images.rs` tracks image usage across mixer and OSD frames.
  After the last visible layer releases a cover or icon, the view removes its
  decoder entry and drops the corresponding GPU atlas tile.

The tray keeps the latest microphone state. The first visible request starts
GPUI on a dedicated thread. Settings updates, media changes and hides do not
create a window. A hidden window remains available for 15 seconds after its
last hide. A new show cancels that window's deadline. A permanently visible
indicator can stay up while the other windows retire independently.

After the last window retires, GPUI switches to headless mode. This releases
the DirectX devices and stops the vsync worker. One message pump and DirectWrite
collection survive so GPUI can reuse its pooled text wrappers. The command
queue remains connected through teardown, reconnect and startup retries.
The app waits for a display request without polling. Popup requests carry
generation numbers so a delayed close cannot hide a newly opened mixer.

The GPU surface follows the animated card and its theme's shadow gutter while
keeping the percentage anchor stable.
Native surface/show operations are posted to the GPUI thread so they do not
re-enter its renderer during a frame.

Every native surface is made topmost on attachment and again when shown. While
visible, a one-second Win32 timer reasserts `HWND_TOPMOST` without changing
geometry, taking focus, or requesting a GPUI frame. This repairs z-order drift
even when the overlay's bounds are unchanged or another topmost window covers
it. Hiding or destroying the surface stops the timer; recreated surfaces start
their own timer when shown.

The native window explicitly uses `WS_POPUP`, removes caption/frame styles,
and disables DWM non-client decoration. `WM_NCCALCSIZE` leaves the entire
surface to GPUI. Pass-through mode uses `WS_EX_LAYERED | WS_EX_TRANSPARENT`
with native alpha 255 so clicks reach other applications; GPUI still owns
visual opacity. Button mode and position editing remove those input flags
immediately to retain their existing actions and dragging.

Overlay actions return to the existing background message loop through
`WM_OVERLAY_ACTION`. The renderer does not perform audio operations on its
own thread. The forced mute-failure warning continues to use the same visibility
path and embedded Solar warning icon.

## Bundled fonts

TTF bytes remain embedded in the EXE with `include_bytes!`, but GPUI registers
only the font required by a live text layer. Icon-only themes register no bundled
fonts. Each embedded family registers at most once per GPUI application.
Cute Sticker's outlining font database is
transient, its artwork cache holds at most two variants, and it is cleared when
no sticker layer remains. Preset themes no longer inspect installed font families:

| Overlay | Bundled family |
| --- | --- |
| Custom default, Windows, mute-failure warning | Inter |
| Material You | Google Sans |
| Cute | Nunito |
| Cute Sticker | Nunito (outlined SVG lettering) |
| Neon | Orbitron |
| Brutalism | Archivo Black |

The Custom picker includes these families and loads their local font assets in
settings for previews. User-selected system fonts depend on the user's machine
and are not redistributed. Existing saved
custom font selections are preserved.

Font files and their upstream OFL notices are in `assets/fonts/overlay`.
The notices are also embedded in the settings document's font stylesheet.
See that directory's README for download provenance.

## Additional presets

The theme picker also includes eight presets, each with a distinct material detail:

| Theme | Appearance | Bundled family |
| --- | --- | --- |
| Terminal | Upward-moving phosphor scan lines and a blinking underscore | Orbitron |
| Blueprint | Drafting grid with square registration marks | Orbitron |
| Cassette | Cream tape label, bare microphone and screw rings | Google Sans |
| Arcade | Violet cabinet with pixel trim and an offset shadow | Orbitron |
| Paper | Ruled paper, red margin and ink colors | Nunito |
| Frosted | Translucent ice-blue surface with glass highlights | Google Sans |
| Porcelain | Ceramic pill, medallion and double blue rim | Nunito |
| Radar | Green instrument panel with expanding, fading signal rings | Orbitron |

`details.rs` clips line and ring geometry to the actual rounded card contour
before GPU tessellation, then paints these details behind the content and crossfades them with
existing state layers. Radar runs three staggered expanding rings on a stable
2.4-second clock. Terminal scrolls its scan lines upward at five logical pixels
per second, wrapping seamlessly every four pixels. Its underscore cursor sits
immediately after the shaped label and blinks every 500 ms; its measured width
is always reserved, so blinking does not move the text or resize the overlay. Both use a stable clock
and request animation frames only while visible or fading.
Icon-only content uses an explicitly sized centered row, retaining themed icon
containers where their fill provides contrast (such as Brutalism).
Cassette and Radar use bare microphone icons. All presets retain custom labels, content selection,
placement and scale, with separate live/muted palettes. Mute-failure warnings
retain the themed foreground for contrast and always display their warning
icon and failure label. No additional fonts or icon downloads are required.

## Theme icons

The microphone icon picker is available for every theme, including Cute Sticker.
Selecting a theme always resets the icon pair to that theme's default; subsequent
icon selections update immediately and persist until another theme selection.
Font and background customization remain specific to Custom. Failure feedback
continues to force the warning icon independently of the selected microphone pair.

## Corner radius and Neon motion

Painted card themes expose a 0?32 px corner-radius slider. Overrides are saved
per theme; themes with no override retain their original geometry. Windows
acrylic and Cute Sticker retain their existing forms and do not show this slider.
Legacy Custom radius settings remain the fallback when no override is saved.
Porcelain's inner rim follows its outer radius.

Neon's halo breathes over a four-second cycle, from 65% to 100% of its original
alpha, with its color, blur and gutter unchanged. Only this slow pulse uses a
125 ms timer. Moving details such as the radar use 33 ms. Entrance and exit
animations still request a frame on every vsync.

## Cute Sticker

`src/gpui_overlay/sticker.rs` composes the selected Iconify mic artwork with
stacked, tilted lettering and sparkles. Separate paper and ink SVG masks give
the artwork a white die-cut contour. Text is converted to paths with the bundled
Nunito font; custom labels are XML-escaped and preserved. Default labels become
`silence!` while muted and `on air!` while live. Content mode and scaling keep
their existing reactive controls.

The sticker lands in 560 ms and peels away in 440 ms, with perspective compression,
rotation, a lifted paper corner, and a separating shadow. It remains opaque
until lifted. Interrupted transitions retarget from their current value, even
when the new direction has a different duration. Transparent gutters reserve
space for the lift and shadow; long labels also reserve vertical tilt space.

## Verification

Dependency resolution/download, manifest metadata, Rust formatting/parser checks,
and standalone animation tests have been checked without building the app.
These checks do not establish that the full application compiles or that the
native overlay renders correctly on a device.

The existing `dx serve` session is the place to verify runtime behavior:

- Toggle mute quickly during fades; width and opacity should reverse smoothly.
- Change appearance, labels, fonts, scale, and opacity while visible.
- Exercise all visibility modes and the forced mute-failure warning.
- Check click-through against another application, all six action bindings,
  double clicks, and dragging without a trailing click action.
- Move between monitors with different DPI and test placement at 0/50/100%.
- Confirm the overlay never takes focus or adds a taskbar entry.
