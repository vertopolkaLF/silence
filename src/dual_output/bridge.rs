//! Own the media defaults only while Silence is forwarding the pair.
//! Windows communications and capture defaults are never changed.
use super::Route;
use anyhow::{Result, ensure};
use windows::Win32::{
    Media::Audio::{ERole, Endpoints::IAudioEndpointVolume, eConsole, eMultimedia, eRender},
    System::Com::CLSCTX_ALL,
};

const VAIO: &str = "VB-Audio Voicemeeter VAIO";
const VM_INPUT: &str = "Voicemeeter Input";

pub(crate) fn is_vaio_input(name: &str, system: &str) -> bool {
    name.eq_ignore_ascii_case(VM_INPUT) && system.eq_ignore_ascii_case(VAIO)
}

pub(crate) fn is_bridge(device: &crate::AudioDevice) -> bool {
    is_vaio_input(&device.name, &device.system_name)
}

pub(crate) fn is_speaker(device: &crate::AudioDevice) -> bool {
    device.system_name != "Silence Dual Output"
        && !device
            .system_name
            .to_ascii_lowercase()
            .contains("voicemeeter")
}

pub(crate) fn preferred(devices: &[crate::AudioDevice]) -> Option<&crate::AudioDevice> {
    devices
        .iter()
        .filter(|d| is_bridge(d))
        .min_by_key(|d| !d.is_default)
}

// Only the VAIO driver is required. An active Voicemeeter mixer could
// additionally route Windows audio to A1/A2 outside our delay controls.
mod mixer;
pub(super) fn mixer_running() -> bool {
    mixer::basic_scan().unwrap_or_else(snapshot_mixer_running)
}

fn snapshot_mixer_running() -> bool {
    use windows::Win32::{Foundation::CloseHandle, System::Diagnostics::ToolHelp::*};
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return true;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = Process32FirstW(snapshot, &mut entry).is_ok();
        while found {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            if mixer::matches_name(&entry.szExeFile[..len]) {
                break;
            }
            found = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

fn default_id(role: ERole) -> Result<String> {
    unsafe {
        let device = crate::audio_device_enumerator()?.GetDefaultAudioEndpoint(eRender, role)?;
        crate::endpoint_device_id(&device)
    }
}

pub(super) fn available(config: &super::Config, devices: &[crate::AudioDevice]) -> [bool; 2] {
    config.speakers.each_ref().map(|speaker| {
        devices
            .iter()
            .any(|d| d.id.eq_ignore_ascii_case(&speaker.id) && is_speaker(d))
    })
}

pub(super) fn check(config: &super::Config) -> Result<[bool; 2]> {
    let devices = crate::render_devices()?;
    ensure!(
        devices
            .iter()
            .any(|d| d.id == config.source && is_bridge(d)),
        "Virtual playback device unavailable"
    );
    let available = available(config, &devices);
    ensure!(available.contains(&true), "No available speakers");
    Ok(available)
}

pub(super) struct Bridge {
    pub id: String,
    previous: Vec<(ERole, String)>,
}

// Windows remembers the virtual endpoint's volume and mute separately
// from the physical speaker presets. Never promote a preset to master.
fn handoff(bus: (f32, bool), outgoing: (f32, bool)) -> (f32, bool) {
    (bus.0.min(outgoing.0), bus.1 || outgoing.1)
}

impl Bridge {
    pub fn connect(route: &Route, previous: Option<Self>) -> Result<Option<Self>> {
        let id = &route.config.source;
        let console = default_id(eConsole)?;
        if console == *id {
            return Ok(previous);
        }
        ensure!(
            route.config.contains(&console),
            "Output changed during setup"
        );
        drop(previous);
        let media = default_id(eMultimedia)?;
        ensure!(
            route.config.contains(&media) || media == *id,
            "Media playback uses another output"
        );
        let volume: IAudioEndpointVolume =
            unsafe { super::wasapi::render_device(id)?.Activate(CLSCTX_ALL, None)? };
        let original = unsafe {
            (
                volume.GetMasterVolumeLevelScalar()?,
                volume.GetMute()?.as_bool(),
            )
        };
        let current = crate::output_volume()?;
        let outgoing = unsafe {
            (
                current.GetMasterVolumeLevelScalar()?,
                current.GetMute()?.as_bool(),
            )
        };
        let mut this = Self {
            id: id.clone(),
            previous: vec![],
        };
        let (level, muted) = handoff(original, outgoing);
        unsafe {
            if muted != original.1 {
                volume.SetMute(muted, std::ptr::null())?;
            }
            if level != original.0 {
                volume.SetMasterVolumeLevelScalar(level, std::ptr::null())?;
            }
        }
        ensure!(
            default_id(eConsole)? == console,
            "Output changed during setup"
        );
        for (role, old) in [(eMultimedia, media), (eConsole, console)] {
            if old != *id {
                // Setting one role may already have moved the other.
                let actual = default_id(role)?;
                ensure!(actual == old || actual == *id, "Windows output changed");
                this.previous.push((role, old));
                if actual != *id {
                    crate::audio_devices::set_default_roles(id, &[role])?;
                }
            }
        }
        ensure!(
            default_id(eConsole)? == *id && default_id(eMultimedia)? == *id,
            "Windows did not switch outputs"
        );
        Ok(Some(this))
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        for (role, old) in self.previous.drain(..).rev() {
            // A manual switch to headphones always wins.
            if default_id(role).as_ref().ok() == Some(&self.id) {
                let _ = crate::audio_devices::set_default_roles(&old, &[role]);
            }
        }
        // Leave the virtual endpoint at the listener's most recent setting.
    }
}

#[test]
fn handoff_cannot_raise_the_master_or_clear_mute() {
    assert_eq!(handoff((0.44, false), (1., false)), (0.44, false));
    assert_eq!(handoff((0.44, true), (1., false)), (0.44, true));
    assert_eq!(handoff((1., false), (0.35, true)), (0.35, true));
    assert_eq!(handoff((0., false), (1., false)), (0., false));
}
