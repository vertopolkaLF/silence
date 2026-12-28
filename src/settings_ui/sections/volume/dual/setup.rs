//! Detect the main VAIO endpoint even if the Devices page hides disabled
//! devices. Only explicit user actions enable an endpoint or install software.
use super::*;
use crate::audio_devices::{self, DeviceState};
use crate::settings_ui::assets::icon;
use std::{os::windows::process::CommandExt, path::PathBuf, process::Command};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, RegCloseKey,
    RegOpenKeyExW,
};
use windows::core::w;

const WEBSITE: &str = "https://voicemeeter.com/";
const INSTALL: &[&str] = &[
    "install",
    "--id",
    "VB-Audio.Voicemeeter",
    "--exact",
    "--source",
    "winget",
    "--no-upgrade",
    "--disable-interactivity",
];

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) enum Access {
    #[default]
    Checking,
    Ready,
    Disabled,
    Missing,
    Manual,
    Restart,
    Unavailable,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Action {
    Check,
    Enable,
    Install,
}

#[derive(Default)]
pub(super) struct Setup {
    pub access: Access,
    pub busy: Option<Action>,
    pub error: Option<&'static str>,
}

fn registered() -> bool {
    // An installer already present without its audio endpoint usually needs
    // a reboot. Avoid running setup again (it can offer to remove the driver).
    [KEY_WOW64_32KEY,KEY_WOW64_64KEY].into_iter().any(|view| unsafe {
        let mut key = HKEY::default();
        let status = RegOpenKeyExW(HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VB:Voicemeeter {17359A74-1236-5467}"),
            0,KEY_READ | view,&mut key);
        if status.is_ok() {
            let _ = RegCloseKey(key);
            true
        } else { false }
    })
}

fn winget() -> Option<PathBuf> {
    // Never invoke a per-user alias with an elevated settings token.
    if crate::current_process_is_elevated() {
        return None;
    }
    let file =
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\winget.exe");
    (file.is_absolute() && file.symlink_metadata().is_ok()).then_some(file)
}

fn classify(input: Option<DeviceState>, installed: bool, automatic: bool) -> Access {
    match input {
        Some(DeviceState::Active) => Access::Ready,
        Some(DeviceState::Disabled) => Access::Disabled,
        Some(_) => Access::Unavailable,
        None if installed => Access::Restart,
        None if automatic => Access::Missing,
        None => Access::Manual,
    }
}

type SetupResult = Result<Access, &'static str>;

fn inspect(action: Action) -> SetupResult {
    let _com =
        crate::ComApartment::join_mta().map_err(|_| "Could not connect to Windows audio.")?;
    let devices = audio_devices::list_devices(false, true, true)
        .map_err(|_| "Could not check your audio devices.")?;
    let input = devices
        .iter()
        .find(|d| dual_output::is_vaio_input(&d.name, &d.system_name));
    let manager = winget();
    let installed = input.is_none()
        && (registered()
            || devices
                .iter()
                .any(|d| d.system_name.to_ascii_lowercase().contains("voicemeeter")));
    let access = classify(input.map(|d| d.state), installed, manager.is_some());
    match (action, access) {
        (Action::Enable, Access::Disabled) => {
            let id = &input.ok_or("Voicemeeter Input is unavailable.")?.id;
            audio_devices::set_device_enabled(id, true).map_err(
                |_| "Windows could not enable Voicemeeter Input. Check your sound settings.",
            )?;
            for _ in 0..15 {
                std::thread::sleep(Duration::from_millis(100));
                if crate::render_devices()
                    .is_ok_and(|ds| ds.iter().any(|d| &d.id == id && dual_output::is_bridge(d)))
                {
                    return Ok(Access::Ready);
                }
            }
            Err("Windows has not enabled the input yet. Check again.")
        }
        (Action::Install, Access::Missing) => {
            let status =
                Command::new(manager.ok_or("WinGet is unavailable. Use the VB-Audio website.")?)
                    .args(INSTALL)
                    .creation_flags(0x08000000) // CREATE_NO_WINDOW
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .map_err(|_| "Could not open WinGet. Use the VB-Audio website.")?;
            let after = inspect(Action::Check)?;
            if after != Access::Missing {
                return Ok(after);
            }
            if status.success() || status.code() == Some(3010) {
                Ok(Access::Restart)
            } else {
                Err("Installation did not finish. Retry or use the VB-Audio website.")
            }
        }
        _ => Ok(access),
    }
}

pub(super) fn start(app: &mut SettingsApp, action: Action, cx: &mut Context<SettingsApp>) {
    let setup = &mut app.sections.volume.dual.setup;
    if setup.busy.is_some() {
        return;
    }
    setup.busy = Some(action);
    setup.error = None;
    cx.notify();
    cx.spawn(async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { inspect(action) })
            .await;
        let _ = this.update(cx, |app, cx| {
            let setup = &mut app.sections.volume.dual.setup;
            setup.busy = None;
            match result {
                Ok(access) => setup.access = access,
                Err(error) => {
                    if setup.access == Access::Checking {
                        setup.access = Access::Unavailable;
                    }
                    setup.error = Some(error);
                }
            }
            app.refresh_devices(cx);
            if result == Ok(Access::Ready) && action != Action::Check {
                super::connect_bus(app, cx);
            }
            cx.notify();
        });
    })
    .detach();
}

fn illustration(cx: &App) -> Div {
    let p = style::palette(cx);
    let speaker = || {
        div()
            .size(px(56.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(16.))
            .bg(p.accent_soft.hsla())
            .child(
                svg()
                    .path(icon("speaker-minimalistic-linear"))
                    .size(px(32.))
                    .text_color(p.accent_text.hsla()),
            )
    };
    let line = || {
        div()
            .h(px(1.))
            .w(px(28.))
            .bg(p.accent_text.opacity(0.35).hsla())
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(speaker())
        .child(line())
        .child(
            svg()
                .path(icon("soundwave-semibold"))
                .size(px(28.))
                .text_color(p.accent_text.hsla()),
        )
        .child(line())
        .child(speaker())
}

pub(super) fn panel(app: &SettingsApp, window: &mut Window, cx: &mut Context<SettingsApp>) -> Div {
    let setup = &app.sections.volume.dual.setup;
    let (title, desc, action, label, glyph) = match setup.access {
        Access::Checking | Access::Ready => (
            "Checking your audio devices",
            "Looking for the virtual input.",
            Action::Check,
            "Check again",
            "refresh-linear",
        ),
        Access::Disabled => (
            "Enable Voicemeeter Input",
            "The driver is installed, but Windows has turned off its playback device. Enable it to connect both speakers.",
            Action::Enable,
            "Enable input",
            "volume-loud-linear",
        ),
        Access::Restart => (
            "Finish setting up Voicemeeter",
            "Restart Windows to load the audio driver, then return here. Leave the Voicemeeter mixer closed.",
            Action::Check,
            "Check again",
            "refresh-linear",
        ),
        Access::Unavailable => (
            "Voicemeeter Input is unavailable",
            "Check your Windows audio devices, then try again.",
            Action::Check,
            "Check again",
            "refresh-linear",
        ),
        Access::Missing => (
            "Play on two speakers at once",
            "Install Voicemeeter Standard through WinGet to control both speakers in Silence. Approve the Windows prompt, then restart your PC.",
            Action::Install,
            "Install Voicemeeter",
            "download-minimalistic-bold",
        ),
        Access::Manual => (
            "Play on two speakers at once",
            "Install Voicemeeter Standard from VB-Audio, then restart Windows. Silence only needs its driver. Leave the mixer closed.",
            Action::Check,
            "Check again",
            "refresh-linear",
        ),
    };
    let busy = setup.busy.or_else(|| {
        matches!(setup.access, Access::Checking | Access::Ready).then_some(Action::Check)
    });
    let label = match busy {
        Some(Action::Enable) => "Enabling...",
        Some(Action::Install) => "Installing...",
        Some(Action::Check) => "Checking...",
        None => label,
    };
    let manual = setup.access == Access::Manual;
    let primary = controls::button(
        "dual-setup-action",
        if manual {
            ButtonKind::Tonal
        } else {
            ButtonKind::Primary
        },
        Some(glyph),
        Some(label.into()),
        busy.is_some(),
        window,
        cx,
        move |app, _, _, cx| start(app, action, cx),
    );
    let site = controls::button(
        "dual-setup-site",
        if manual {
            ButtonKind::Primary
        } else {
            ButtonKind::Tonal
        },
        Some("square-arrow-right-up-linear"),
        Some("VB-Audio".into()),
        false,
        window,
        cx,
        |_, _, _, _| {
            let _ = crate::open_external(WEBSITE);
        },
    );
    let show_site = matches!(
        setup.access,
        Access::Missing | Access::Manual | Access::Restart | Access::Unavailable
    ) || setup.error.is_some();
    let mut actions = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(primary);
    if show_site {
        actions = actions.child(site);
    }
    let p = style::palette(cx);
    div()
        .flex()
        .flex_col()
        .items_center()
        .rounded(px(16.))
        .bg(p.surface_2.hsla())
        .px(px(28.))
        .py(px(30.))
        .gap(px(12.))
        .child(illustration(cx).mb(px(6.)))
        .child(style::h2(title).text_center())
        .child(style::desc(desc, cx).max_w(px(410.)).text_center())
        .when_some(setup.error, |el, err| {
            el.child(
                style::desc(err, cx)
                    .text_color(p.accent_text.hsla())
                    .text_center(),
            )
        })
        .child(actions.mt(px(6.)))
        .when(show_site, |el| {
            el.child(
                style::desc(
                    "Voicemeeter is donationware by VB-Audio. Support it at voicemeeter.com.",
                    cx,
                )
                .text_center()
                .text_size(px(12.)),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::{Access, Action, DeviceState, INSTALL, classify, inspect};
    #[test]
    fn disabled_or_installed_never_offers_reinstallation() {
        for winget in [false, true] {
            assert_eq!(
                classify(Some(DeviceState::Active), true, winget),
                Access::Ready
            );
            assert_eq!(
                classify(Some(DeviceState::Disabled), false, winget),
                Access::Disabled
            );
            assert_eq!(classify(None, true, winget), Access::Restart);
            assert_eq!(
                classify(Some(DeviceState::Unplugged), true, winget),
                Access::Unavailable
            );
        }
        assert_eq!(classify(None, false, true), Access::Missing);
        assert_eq!(classify(None, false, false), Access::Manual);
    }

    #[test]
    fn install_is_scoped_to_standard_and_does_not_reboot_or_upgrade() {
        assert!(
            INSTALL
                .windows(3)
                .any(|w| w == ["--id", "VB-Audio.Voicemeeter", "--exact"])
        );
        assert!(INSTALL.contains(&"--no-upgrade"));
        assert!(!INSTALL.contains(&"--allow-reboot"));
    }

    #[test]
    #[ignore = "read-only check on a PC with Voicemeeter Input enabled"]
    fn detects_existing_driver() {
        assert_eq!(inspect(Action::Check), Ok(Access::Ready));
        assert!(super::registered(), "Voicemeeter uninstall entry missing");
    }
}
