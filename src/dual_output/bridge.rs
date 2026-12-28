//! Own the media defaults only while Silence is forwarding the pair.
//! Windows communications and capture defaults are never changed.
use super::Route;
use anyhow::{Result, ensure};
use windows::Win32::{
    Media::Audio::{ERole, Endpoints::IAudioEndpointVolume, eConsole, eMultimedia, eRender},
    System::Com::CLSCTX_ALL,
};

const ENDPOINT: &str = "Silence Dual Output";

const VAIO: &str = "VB-Audio Voicemeeter VAIO";
const VM_INPUT: &str = "Voicemeeter Input";

pub(crate) fn is_vaio_input(name: &str, system: &str) -> bool {
    name.eq_ignore_ascii_case(VM_INPUT) && system.eq_ignore_ascii_case(VAIO)
}

pub(crate) fn is_bridge(device: &crate::AudioDevice) -> bool {
    device.system_name == ENDPOINT || is_vaio_input(&device.name, &device.system_name)
}

pub(crate) fn is_speaker(device: &crate::AudioDevice) -> bool {
    !is_bridge(device)
        && !device
            .system_name
            .to_ascii_lowercase()
            .contains("voicemeeter")
}

pub(crate) fn preferred(devices: &[crate::AudioDevice]) -> Option<&crate::AudioDevice> {
    devices
        .iter()
        .filter(|d| is_bridge(d))
        .min_by_key(|d| (!d.is_default, d.system_name != ENDPOINT))
}

// Only the VAIO driver is required. An active Voicemeeter mixer could
// additionally route Windows audio to A1/A2 outside our delay controls.
pub(super) fn mixer_running() -> bool {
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
            if let Some(name) = crate::process_entry_image_name(&entry)
                && matches!(
                    name.to_ascii_lowercase().as_str(),
                    "voicemeeter.exe"
                        | "voicemeeter_x64.exe"
                        | "voicemeeterpro.exe"
                        | "voicemeeterpro_x64.exe"
                        | "voicemeeter8.exe"
                        | "voicemeeter8x64.exe"
                        | "voicemeeter8_x64.exe"
                )
            {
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

pub(super) fn check(config: &super::Config) -> Result<bool> {
    let devices = crate::render_devices()?;
    let bus = devices
        .iter()
        .find(|d| d.id == config.source && is_bridge(d))
        .ok_or_else(|| anyhow::anyhow!("Virtual playback device unavailable"))?;
    ensure!(
        config
            .speakers
            .iter()
            .all(|s| devices.iter().any(|d| d.id == s.id && is_speaker(d))),
        "Select two available speakers"
    );
    Ok(is_vaio_input(&bus.name, &bus.system_name))
}

pub(super) struct Bridge {
    pub id: String,
    previous: Vec<(ERole, String)>,
    volume: IAudioEndpointVolume,
    original: (f32, bool),
    assigned: (f32, bool),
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
        let assigned = unsafe {
            (
                current.GetMasterVolumeLevelScalar()?,
                current.GetMute()?.as_bool(),
            )
        };
        let mut this = Self {
            id: id.clone(),
            previous: vec![],
            volume,
            original,
            assigned,
        };
        // A dormant software endpoint often has its volume left at 100%.
        // Carry over the listener's level before sending any audio to it.
        unsafe {
            this.volume
                .SetMasterVolumeLevelScalar(assigned.0, std::ptr::null())?;
            this.volume.SetMute(assigned.1, std::ptr::null())?;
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
        unsafe {
            if self
                .volume
                .GetMasterVolumeLevelScalar()
                .is_ok_and(|v| (v - self.assigned.0).abs() < 0.001)
            {
                let _ = self
                    .volume
                    .SetMasterVolumeLevelScalar(self.original.0, std::ptr::null());
            }
            if self
                .volume
                .GetMute()
                .is_ok_and(|v| v.as_bool() == self.assigned.1)
            {
                let _ = self.volume.SetMute(self.original.1, std::ptr::null());
            }
        }
    }
}
