# Background memory on Windows

Measured on 2026-12-28 with the Windows x64 release profile, starting at revision
`8a75f13`. One MiB is 1,048,576 bytes. The primary metric is the private working
set, the physical memory resident for this process alone. The total working set
also includes shared DLL and mapped pages. Private bytes measure committed
memory and can include pages that are no longer resident.

## Results

Each cell gives the median of three runs. Each run contributes the median of
its last three seconds in the indicated idle phase. These are matched scenarios
on one machine, with the same settings, timings and release profile.

| Idle phase | Private MiB before | Private MiB after | Total MiB before | Total MiB after | Commit MiB before | Commit MiB after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Before first display | 20.11 | 4.96 | 74.40 | 32.05 | 118.28 | 7.05 |
| After the mixer closed | 24.73 | 7.20 | 88.28 | 47.66 | 101.32 | 12.69 |
| After the second series | 24.70 | 7.30 | 88.26 | 47.78 | 101.33 | 12.79 |

After the second series the median thread count went from 48 to 19, and the
handle count went from 861 to 413. Median peak working set across the full
scenario went from 108.46 to 73.22 MiB. Private working set fell by 70.4%
after the second series. Total working set, including shared pages, fell by
45.9%. Creating the graphics resources on demand delays the first frame.

| Event | Before, ms | After, ms |
| --- | ---: | ---: |
| First microphone display | 16.9 | 68.2 |
| First volume OSD | 26.6 | 38.8 |
| Second volume event, window retained | 0.6 | 0.5 |
| First mixer placement | 22.1 | 11.0 |
| Volume after the idle timeout | 0.4 | 42.3 |
| Microphone with the volume renderer active | 1.8 | 25.4 |

The microphone and volume timers stop on the first view render with a ready
surface and nonzero animated opacity. The mixer timer stops when Windows has
positioned the window. Neither measurement includes display scanout.

### Scope of the comparison

The test process ran on a new Win32 desktop, with a scratch profile and the
same sanitized settings for each build. It exercised read-only device queries,
the audio workers, notifications, media and taskbar workers, gamepad
initialization, tray icon rendering and the actual GPUI windows. The probe
used the Neon microphone at 125%, the Material You volume OSD and the mixer.
It sent synthetic mute and volume events without changing any endpoint.
It did not install input hooks, add real notification icons, take foreground
focus or run the updater. Automatic music popups were disabled for repeatability.
The control used the original eager initialization. Synthetic events and
timestamps were injected into temporary source copies for both builds.

The first sequence showed the microphone, two volume changes and the mixer.
The second showed the volume and microphone after a 25.5-second pause. Two
trials had 8.6 seconds of initial idle and 25.4 seconds after the second
sequence. The longer trial used 68 and 81 seconds. Samples came from
`PROCESS_MEMORY_COUNTERS_EX2` at approximately 0.1-second intervals. Other
applications and the OS scheduler introduce noise, especially for short CPU
measurements. The running development process was observed separately. Its
numbers were never used as the release baseline.

Across the final 61 seconds of the long trial the measured CPU time was
0.67% of a logical processor before and 0.56% after. In the short trials the
direction varied. These samples do not establish a general CPU improvement.

## Reproduce the overlay check

From the repository root on Windows, with Python 3 and the Rust MSVC
toolchain installed, run the following command in PowerShell.

```
python scripts/measure-background.py > samples.csv
```

The script builds the release test binary, then starts only the ignored
`background_bench::overlays` test on a private Win32 desktop. The Rust side checks the
desktop name, current directory and both profile directories before creating
any windows. There is no desktop switch. The launcher owns a process handle
and can only tear down its own child. It does not run the regular tray startup,
audio services, mixer, hotkeys or settings. The test runs for about a minute
after compilation. It verifies both visible native windows, hides them, waits
25 seconds and repeats.

For a control on the original revision, copy this script and
`src/background_bench.rs` to a separate source copy. Include its test-only module
from main.rs and enable the marked prewarm call in the test. Both sides then
measure the same isolated two-window workload.

| Two-window test | Before, private MiB | After, private MiB | Before, total MiB | After, total MiB |
| --- | ---: | ---: | ---: | ---: |
| Before first display | 17.63 | 2.03 | 63.85 | 14.53 |
| After closing both | 18.82 | 3.84 | 65.89 | 31.88 |
| After opening and closing again | 18.66 | 3.88 | 65.74 | 31.93 |

CSV memory counters are in bytes. `CPU_seconds` is cumulative user plus kernel
time. Divide the change by wall time and multiply by 100 for percent of one
logical processor. `visible_ms` measures HWND visibility by polling every 15 ms.
It is a separate metric from the render timestamps above. Discard startup and
the 15-second grace period before comparing the ends of idle phases.

## Additional checks

- An accelerated test replaced the 15-second deadline with 1.25 seconds.
  All 22 microphone displays, 22 volume displays and 22 mixer placements were
  recorded. The settled private working set was 7.82 MiB after the last cycle.
  An earlier run during other builds captured 64 of 66 displays. The external
  sampler also had an 8.8-second gap in that run. The repeated test ran alone.
- A separate media stress case cycled 160 synthetic covers and 100 app icons.
  After the last hide the control retained 47.57 MiB of private working
  set and the optimized build retained 7.58 MiB. All 260 decoded images left
  the cache. No more than three remained live between frames. The workload
  ran with synthetic titles and artwork, without controlling media playback.
- One thousand tray icon create/release cycles left the process counts at two
  USER objects and nine GDI objects, unchanged from the start of that test.
- Faults injected into disposable builds covered missed window creation,
  reconnect failures, cancellation of stale device recovery and failure of
  a hardware swap chain. No system display reset was performed.
- With the Neon indicator on screen, one comparison measured 20.59 and
  10.91 MiB private. WARP can use more CPU while the halo is pulsing.
  In the cover stress test the active phase used about 10.5% of one logical
  processor versus 8.2% in the original. Switching from WARP to hardware
  can briefly pause a frame. Idle results do not describe a permanently
  visible overlay.
