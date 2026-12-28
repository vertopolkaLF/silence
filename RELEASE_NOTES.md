# silence! v3.0.0

Ever turned down the entire PC because your browser was too loud? You can now scroll over the browser's taskbar button to turn down just that app. Your call in Discord stays at the same volume.

## Volume and media

- Pick microphone controls, volume controls, or both. Each module has its own tray controls.
- Scroll the taskbar to adjust system volume, or hover over an app button to change just that app. The mixer also works with apps routed to a different output device.
- See the track, artist and cover art in the volume overlay. Switch outputs, skip a track or bring up Now Playing with a hotkey.
- Set shortcuts to mute an app, lower output volume while you hold a key, or mute everything except the active app.

## Microphone

- Hold a key to hear your own mic through your headphones. Release it to stop monitoring.
- Optionally mute all mics after 1–120 seconds without speech. Detection runs locally on the Windows default input. By default it only runs while another app is using that input.
- Improved mute handling for slow devices and Bluetooth headsets. You can also keep supported headsets out of hands-free mode.

## Make it yours

- Browse overlay themes and font pairs with live previews. Adjust colors, size and position for mic and volume separately.
- Find actions in the searchable hotkey picker, combine several actions on one shortcut and undo accidental removals.
- The device panel now includes balance, enhancements and spatial audio where supported.

## Updating

Use the in-app updater from 2.5.1 or any 3.0 beta or RC. Both paths take you straight to stable. Your current v3 settings stay in place. On a first upgrade from v2, silence! backs up the v2 configuration.

For a new install, pick the **setup.exe** for your Windows architecture (usually **x64**). The **portable.zip** works without installation. Both are available for x64, ARM64 and x86.

Thanks to everyone who tested the betas and release candidates, especially those who helped track down Bluetooth issues and the Windows startup crash.

[Full changelog](https://github.com/vertopolkaLF/silence/compare/v2.5.1...v3.0.0)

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
