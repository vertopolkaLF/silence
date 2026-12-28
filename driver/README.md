# Silence Dual Output

This Windows 11 x64 driver is a render-only WaveRT endpoint for the Rust mixer. It uses the Windows audio engine's shared-mode loopback. The driver has a single stereo playback endpoint at 48 kHz. It does not expose a microphone, write streams to disk, or require a second audio application.

## Development build

Use 64-bit PowerShell with Git, Visual Studio C++ tools, and Windows SDK 10.0.26100.0. Run `./driver/build.ps1` from the repository root. It downloads a pinned WDK NuGet package and the pinned Microsoft sample into the ignored target directory. It applies the patch to a new archive of that revision, compiles the render path only, runs InfVerif and Inf2Cat and produces `target/silence-driver/SilenceAudio-unsigned.cab`. The CAB includes the INF, SYS, CAT and PDB. It is for driver development and submission. No installation takes place.

The patch adapts [Microsoft Simple Audio Sample](https://github.com/microsoft/Windows-driver-samples/tree/bc620750290b6bd463a8168ade5e54255ab9cac7/audio/simpleaudiosample). The sample and its patch are distributed under [MS-PL](MS-PL.txt). The changes remove the capture endpoint, sample generator, file-writing code and registry switches for those features, and assign new names and identifiers.

## Release packaging

The driver still needs [Microsoft driver signing](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/driver-signing) and validation on Windows. Passing the build checks alone does not establish that a driver can be loaded. No test certificates or boot policy changes are used by the installer.

For a release with the driver, point the build environment variable `SILENCE_SIGNED_DRIVER` to the directory containing the returned SilenceAudio.inf, SilenceAudio.sys and SilenceAudio.cat. The project build checks the catalog signature and kernel policy for both files with SignTool before including them in the x64 installer. The setup helper requests administrative access through Windows to stage the package and register the root device. Uninstall removes the device instance. Windows retains the staged driver package. The portable archive and other architectures do not include it.

## Validation before distribution

- Install, upgrade, and uninstall on an isolated Windows 11 x64 machine with normal driver signing enforcement. Verify one playback endpoint and no new capture endpoints. Check that a clean install does not steal the current output.
- Select two speakers, enable the pair, and check both speaker orders. Test master volume, mute, filters, and a switch away to headphones. Disable the pair and verify restoration of the console and multimedia defaults. Check that communications devices remain unchanged.
- With the signed driver present, run the ignored `silent_pair_clock` test with `SILENCE_TEST_OUTPUTS` set to three comma-separated device name fragments, Silence Dual Output first. It runs with gain zero and never changes Windows defaults.
- Use a physical microphone to verify the four sweeps, delay sign, rejection of missing peaks and level restoration on completion, cancellation and device loss. Test sleep, wake, driver restart and abrupt process termination separately.
