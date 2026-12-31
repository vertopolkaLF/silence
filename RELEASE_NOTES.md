# silence! v3.1.2

## Volume control in fullscreen

Watching a movie and the explosions are louder than the dialogue again? Move the pointer to where the taskbar normally sits and scroll.

Open **Volume > Scroll wheel**, set **Scroll zone** to **Whole taskbar**, and turn on **Allow scrolling in fullscreen**.

The wheel adjusts system volume there, even if an app button sits underneath. Outside the selected zone, the fullscreen app keeps the wheel. The option is off by default, so scrolling to switch weapons still switches weapons.

Thanks to @mudnug for the suggestion in [#126](https://github.com/vertopolkaLF/silence/issues/126).

## Downloads

Most Windows PCs use **x64**. Pick **setup.exe** to install or **portable.zip** to run without installing. ARM64 and 32-bit x86 builds are also available.

[Full changelog](https://github.com/vertopolkaLF/silence/compare/v3.1.1...v3.1.2)

# silence! v3.1.1

The quietest person in Discord always seems to start talking just as something explodes in the game. Now the game can turn itself down for a second.

## Smart ducking

Open **Volume > Smart ducking** and turn on **Lower volume during speech**. By default, silence! listens for speech in Discord, lowers the active app by 60%, then fades it back up after the conversation pauses. Pick a specific game under **Turn down** if you want to keep that rule when you switch windows.

Detection runs locally on the source app's audio. It doesn't use your microphone or save recordings. If Windows can't capture that app separately, sustained sound from it can also trigger ducking.

## A vertical mixer and an interactive overlay

- Choose **Vertical** under **Volume > Tray mixer > Layout**. The main output stays visible while you page through apps. The sliders light up as audio plays. The meters run only while the mixer is open.
- Turn on **Interactive overlay** to click the track to play or pause, click the speaker to mute, or scroll and drag to adjust volume. Right-click to dismiss it.

## 41 performance improvements

Settings now opens without waiting for the list of audio apps. Large hotkey lists and sound libraries take less work to update, and the mixer skips rows outside the visible area once animations settle.

In a test with 100 seconds of synthetic stereo audio, the speech detection pipeline took **71 ms instead of 525 ms** to process the same input. Peak memory in a separate large cover art test fell from **97 to 52 MiB**. Results depend on your hardware and workload.

Dual output also resynchronizes the speakers after an audio buffer underrun.

## Downloads

Most Windows PCs use **x64**. Pick **setup.exe** to install or **portable.zip** to run without installing. ARM64 and 32-bit x86 builds are also available.

[Full changelog](https://github.com/vertopolkaLF/silence/compare/v3.1.0...v3.1.1)

# silence! v3.1.0

I bought new speakers. The old ones still had better bass.

So now I use both.

## Two outputs, one volume control

Open **Dual output** in the sidebar, pick two playback devices and turn it on. Set the balance once. The Windows volume keys, the scroll wheel and your silence! shortcuts now turn both up or down together.

You can play the full mix on both devices. Or try **Mids and highs** on your stereo speakers and **Bass only** with **Mono** on the other one. Start at 120 Hz and adjust to taste.

## Get rid of the echo

Pause playback, put your mic where you sit and click **Calibrate**. silence! plays short sweeps, measures the difference and checks the correction with a second pass. It keeps the change only if the timing improves. The audio stays on your PC.

Calibration temporarily sets both speaker volumes to 100% for the quiet test sounds. Keep other audio paused until it finishes. For manual adjustment, use **Play clicks** and move **Extra delay** toward the speaker you want to delay.

## What you need

Dual output uses the **Voicemeeter Input** driver from [VB-Audio](https://voicemeeter.com/). If it's missing, you can install Voicemeeter Standard from the Dual output page and restart Windows. If the input is disabled, click **Enable input**.

**Keep the Voicemeeter mixer closed.** silence! handles both outputs from the tray. If an app only plays through one speaker, check that it uses the Windows default output.

## Also in this release

- The overlay loads its graphics resources on first use and releases them after the last overlay closes.
- Dual output skips unnecessary processing during silence and keeps both speaker clocks running between tracks.

## Downloads

Most Windows PCs use **x64**. Choose **setup.exe** for the installer or **portable.zip** to run without installing silence!. ARM64 and 32-bit x86 builds are also available.

# silence! v3.0.0

I didn’t realize how much I used Volume² until I uninstalled it.

I’d used it for years and loved it. Then an update came along and it started using more resources in the background than I was happy with, at least on my PC. I got rid of it. I missed the volume controls almost immediately.

I already had a little app sitting in the tray that could mute my mic. How hard could it be to add volume control?

Anyway, **silence! 3.0** now has a full volume mixer, media controls and animated overlays for both the mic and whatever’s playing.

## Scroll over an app on the taskbar

If a game is drowning out my friends on Discord, I scroll down a couple of notches over the game’s taskbar icon. The game gets quieter. Discord stays exactly where it was.

I didn’t expect to use this so much. I spent all this time building a mixer and then gave myself a way to almost never open it.

When I do open it, I can adjust individual apps and switch from speakers to headphones right there. For my setup, that covers what I used Volume² and EarTrumpet for. The mixer feels snappier to me, I like how it looks, and on my PC I’ve seen silence! use less RAM than EarTrumpet.

Thanks to [Veri7ion’s suggestion](https://github.com/vertopolkaLF/silence/issues/81), this also works with apps routed to other outputs, including virtual audio cables.

## One for the couch

You’ve picked up the controller, put your headphones on, sat back down… and the game is still coming out of the speakers.

Now I just press a combo on the controller to switch outputs. You can also bind volume, mic switching, playback, track skipping and hold-to-dim to a gamepad, keyboard or mouse.

## I’m using Neon now

There are **21 overlay themes**. My favorite thing about the new theme system is the color picker. I liked Neon well enough before, but once I could pick my own colors, I stopped switching themes. It looks damn good.

You can style the mic and volume overlays separately. I especially like how the cover art, title and artist slide into view when the track changes. Try skipping a few songs with the volume overlay up.

## And then there’s Bluetooth

My headphones would say “connected” and I’d sit there waiting another five or ten seconds for sound. Sometimes I’d join a call and everything would suddenly sound like a phone call from 1998. I’d disable Hands-Free in Windows, reconnect a couple of times or reboot, and there it was again. Lovely.

Under **Devices**, open **Advanced** and turn on **Keep Bluetooth headphones in high quality**. On supported headsets, silence! disables the Hands-Free audio devices and checks again on reconnect.

**You’ll need a separate mic for calls.** The headset’s own Hands-Free mic is disabled too. Turn the option off and silence! restores the devices it disabled. Anything you’d already disabled yourself stays that way.

## Still here for the mute button?

You can leave the volume module off. You can also run just the volume controls if you’ve already got your mic sorted.

- **Hold to listen to mic** lets you hear yourself in your headphones until you release the key.
- **Auto-mute after silence** can mute all mics after 1–120 seconds without speech, even while you’re typing. It’s off by default. Detection runs locally on your default Windows mic. Unless you change the setting, it only runs while another app is using that mic.
- **Devices** now gives you quick access to balance, enhancements and spatial audio where your hardware supports them.

## Thank you

I kept 3.0 in beta for a while because I wanted to get it right.

Thanks to everyone who installed a beta and came back to check a fix. Special thanks to [mxkrunalpatel](https://github.com/mxkrunalpatel) for speech-based auto-mute and the Bluetooth mute fixes, and to [Oddity-Official](https://github.com/Oddity-Official) for helping track down a crash that stopped the app from starting at all.

I’m really proud of this one. I hope you enjoy it.

## Getting 3.0

Already on **2.5.1 or a 3.0 beta or RC**? Use the in-app updater to go straight to stable. Your v3 settings stay in place. On a first upgrade from v2, silence! backs up your old config.

If you’re coming from Volume², the setup screens can import supported settings when silence! detects it.

For a fresh install, grab the **x64 setup.exe** on most Windows PCs. There are also ARM64 and x86 builds, plus a **portable.zip** for each architecture.

[Full changelog](https://github.com/vertopolkaLF/silence/compare/v2.5.1...v3.0.0)

P.S. silence! is free and open source. If you’d like to support my work, [I’m on Boosty](https://vertopolkalf.ru/donate). Thanks!

--

# silence! v2.3.0 - mic in use, finally visible

### New stuff

- Added overlay visibility mode for showing overlay only while an app is using the microphone
- Added tray icon mic-in-use indicator with a tiny theme color badge
- Added tray menu submenu that lists apps currently using the microphone
- Clicking an app in that tray submenu now tries to bring that app to the front

### Tray icon

- Mic-in-use badge is enabled by default
- Badge works with logo, mic status, and color dot tray icon styles
- Badge uses a contrast color when the tray mic icon is set to system color

--

# silence! v2.1.0 - volume control and more overlay options

### New stuff

- Added volume control hotkeys
- New hotkey action picker since it now contains a lot of things :D
- Updated hotkeys list UI

### Overlay customization

- Added custom overlay labels
- Added font selector for overlay

### Fixes

- Reduced gamepad polling when it is not needed

--

# silence! v2.0.2 - yeah, i forgot something

- Restored feature to select display for overlay

--

# silence! v2.0.1 - bug fixing already

- Fixed sounds not playing on Windows 10
- Disabled Mica background on Windows 10
- Extended allowed keys list for hotkeys
- Recorded numpad keys now work even with numpad off
- Probably fixed system color fallback

--

# silence! v2.0.0 - Now in Rust!

Hey there! First of all - thx for still using silence! it means a lot especially for my first "real" app

Today I am finally ready to make a v2.0 release which I have been working for awhile. It's v2 for a reason, because it's now written in Rust which means:

- App's size is now only 20MB. (vs old 200-300MB)
- RAM usage in background is <10MB

Thanks to this reddit comment that haunted me for a while

> Your program is an astonishing 100+ MB. That's bigger than the Audacity audio editing program as a full install!

Why it was the way it was?

- I chose WinUI because I was too lazy to do actual UI work in C# and .NET bullshit and it came with bunch of WindowsSDK shit that bloated app's size. And now it's Rust and Dioxus for UI

yes, dioxus is webview, but: it's not loaded during normal work. Only when you open settings (aka actively using app).

To the new features!

- More **flexible hotkeys system** that allows you to create basically infinite amount of hotkeys
- Switching between **audio devices** with hotkeys or directly from tray menu
- **Gamepad support** that works even with Playstation controllers and even wheels

https://silencemute.fun/ (yay, also new website)
