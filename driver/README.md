# Silence Dual Output driver prototype

Archived development project. Silence now uses Voicemeeter Input for dual output. The release installer no longer builds, installs or removes this prototype.

This Windows 11 x64 driver is a render-only WaveRT endpoint for the Rust mixer. It uses the Windows audio engine's shared-mode loopback. The driver has a single stereo playback endpoint at 48 kHz. It does not expose a microphone, write streams to disk, or require a second audio application.

## Development build

Use 64-bit PowerShell with Git, Visual Studio C++ tools, and Windows SDK 10.0.26100.0. Run `./driver/build.ps1` from the repository root. It downloads a pinned WDK NuGet package and the pinned Microsoft sample into the ignored target directory. It applies the patch to a new archive of that revision, compiles the render path only, runs InfVerif and Inf2Cat and produces `target/silence-driver/SilenceAudio-unsigned.cab`. The CAB includes the INF, SYS, CAT and PDB. It is for driver development and submission. No installation takes place.

The patch adapts [Microsoft Simple Audio Sample](https://github.com/microsoft/Windows-driver-samples/tree/bc620750290b6bd463a8168ade5e54255ab9cac7/audio/simpleaudiosample). The sample and its patch are distributed under [MS-PL](MS-PL.txt). The changes remove the capture endpoint, sample generator, file-writing code and registry switches for those features, and assign new names and identifiers.

## Status

This experimental package still requires Microsoft driver signing and Windows validation. The current audio engine accepts only the primary VB-Audio Voicemeeter VAIO playback endpoint. See the [Dual output instructions](../README.md#dual-output) for the supported setup.
