//! Physical speaker volume ownership, Windows feedback and calibration.
use super::{Config, wasapi::render_device};
use anyhow::{Result, ensure};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA,
    Endpoints::{IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl},
};
use windows::Win32::{
    Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation},
    System::Com::CLSCTX_ALL,
};
use windows::core::GUID;

// The audio worker owns each endpoint until the pair stops. Use a separate
// context for our writes so calibration and restoration never become presets.
const LEVEL_CONTEXT: GUID = GUID::from_u128(0x13563d7c_ac45_4455_80fa_39572d5829c1);
const UNSET: u8 = u8::MAX;

fn percent(value: f32) -> u8 {
    (value.clamp(0., 1.) * 100.).round() as u8
}

struct Feedback {
    last: AtomicU8,
    pending: AtomicU8,
}

impl Feedback {
    fn new(initial: f32) -> Self {
        Self {
            last: AtomicU8::new(percent(initial)),
            pending: AtomicU8::new(UNSET),
        }
    }

    fn observe(&self, scalar: f32, own: bool) -> bool {
        let value = percent(scalar);
        let previous = self.last.swap(value, Ordering::AcqRel);
        // Mute and balance also generate notifications. Neither changes
        // the speaker preset, including while calibration is at 100%.
        if own || value == previous {
            return false;
        }
        self.pending.store(value, Ordering::Release);
        true
    }
}

#[windows_core::implement(IAudioEndpointVolumeCallback)]
struct VolumeSink {
    feedback: Arc<Feedback>,
    wake: flume::Sender<()>,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeSink_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if let Some(data) = unsafe { data.as_ref() }
            && self
                .feedback
                .observe(data.fMasterVolume, data.guidEventContext == LEVEL_CONTEXT)
        {
            let _ = self.wake.try_send(());
        }
        Ok(())
    }
}

struct DeviceLevel {
    endpoint: IAudioEndpointVolume,
    before: f32,
    requested: u8,
    feedback: Arc<Feedback>,
    callback: IAudioEndpointVolumeCallback,
}

impl DeviceLevel {
    fn open(id: &str, wake: flume::Sender<()>) -> Result<Self> {
        let endpoint: IAudioEndpointVolume =
            unsafe { render_device(id)?.Activate(CLSCTX_ALL, None)? };
        let before = unsafe { endpoint.GetMasterVolumeLevelScalar()? };
        let feedback = Arc::new(Feedback::new(before));
        let callback = windows_core::ComObject::new(VolumeSink {
            feedback: feedback.clone(),
            wake,
        })
        .into_interface();
        unsafe {
            endpoint.RegisterControlChangeNotify(&callback)?;
        }
        Ok(Self {
            endpoint,
            before,
            requested: UNSET,
            feedback,
            callback,
        })
    }

    fn apply(&mut self, requested: u8) -> Result<()> {
        if self.requested == requested {
            return Ok(());
        }
        let scalar = f32::from(requested) / 100.;
        // The feedback path saves the new value in config. Do not send it
        // back to the driver, which may have its own discrete volume steps.
        unsafe {
            let current = self.endpoint.GetMasterVolumeLevelScalar()?;
            if percent(current) != requested
                || (self.requested == UNSET && (current - scalar).abs() > 0.0001)
            {
                self.feedback.pending.store(UNSET, Ordering::Release);
                self.endpoint
                    .SetMasterVolumeLevelScalar(scalar, &LEVEL_CONTEXT)?;
            }
        }
        self.requested = requested;
        Ok(())
    }
}

impl Drop for DeviceLevel {
    fn drop(&mut self) {
        unsafe {
            let _ = self.endpoint.UnregisterControlChangeNotify(&self.callback);
            if self.requested != UNSET
                && let Err(e) = self
                    .endpoint
                    .SetMasterVolumeLevelScalar(self.before, &LEVEL_CONTEXT)
            {
                eprintln!("Failed to restore speaker volume: {e}");
            }
        }
    }
}

pub(super) struct PlaybackLevels {
    devices: [DeviceLevel; 2],
}

impl PlaybackLevels {
    pub fn open(config: &Config) -> Result<Self> {
        let (wake, events) = flume::bounded(1);
        // Snapshot both devices before changing either. Partial startup
        // failure unwinds the successfully applied endpoint as well.
        let mut levels = Self {
            devices: [
                DeviceLevel::open(&config.speakers[0].id, wake.clone())?,
                DeviceLevel::open(&config.speakers[1].id, wake)?,
            ],
        };
        levels.apply(config)?;
        let feedback = levels
            .devices
            .each_ref()
            .map(|device| device.feedback.clone());
        let pair = config.clone();
        std::thread::Builder::new()
            .name("speaker levels".into())
            .spawn(move || {
                // No disk or configuration locks on the WASAPI or callback threads.
                while events.recv().is_ok() {
                    std::thread::sleep(std::time::Duration::from_millis(45));
                    if events.is_disconnected() {
                        break;
                    }
                    let changes = feedback
                        .each_ref()
                        .map(|f| f.pending.swap(UNSET, Ordering::AcqRel));
                    if changes == [UNSET; 2] {
                        continue;
                    }
                    let _ = crate::config_transaction(|config| {
                        let saved = &mut config.volume.dual;
                        ensure!(
                            !events.is_disconnected()
                                && config.modules.volume
                                && saved.enabled
                                && saved.same_devices(&pair),
                            "Pair has changed"
                        );
                        for (speaker, value) in saved.speakers.iter_mut().zip(changes) {
                            if value != UNSET {
                                speaker.level = value;
                            }
                        }
                        Ok(())
                    });
                }
            })?;
        Ok(levels)
    }

    pub fn apply(&mut self, config: &Config) -> Result<()> {
        for (device, speaker) in self.devices.iter_mut().zip(&config.speakers) {
            device.apply(speaker.level)?;
        }
        Ok(())
    }
}

pub(super) const QUIET: f32 = 0.0003;
// Allow all queued samples to reach the speakers, including the largest
// selectable delay (300 ms) and the render/limiter buffers.
pub(super) const DRAIN_FRAMES: usize = 400 * super::dsp::MS;
const QUIET_TIME: Duration = Duration::from_millis(300);
const WAIT_LIMIT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaybackDetected {
    Mix,
    SpeakerA,
    SpeakerB,
}

impl PlaybackDetected {
    fn label(self) -> &'static str {
        match self {
            Self::Mix => "Pause Windows audio. Calibration will start automatically.",
            Self::SpeakerA => "Waiting for speaker A to go quiet.",
            Self::SpeakerB => "Waiting for speaker B to go quiet.",
        }
    }
}

impl std::fmt::Display for PlaybackDetected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = match self {
            Self::Mix => "the Windows mix",
            Self::SpeakerA => "speaker A",
            Self::SpeakerB => "speaker B",
        };
        write!(f, "Detected audio on {source}. Try again when quiet.")
    }
}
impl std::error::Error for PlaybackDetected {}

struct Outputs([IAudioMeterInformation; 2]);

impl Outputs {
    fn open(config: &Config) -> Result<Self> {
        let open = |id: &str| -> Result<IAudioMeterInformation> {
            let device = render_device(id)?;
            unsafe {
                let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
                ensure!(
                    !volume.GetMute()?.as_bool(),
                    "Unmute both speakers before calibrating."
                );
                Ok(device.Activate(CLSCTX_ALL, None)?)
            }
        };
        Ok(Self([
            open(&config.speakers[0].id)?,
            open(&config.speakers[1].id)?,
        ]))
    }

    fn activity(&self) -> Result<Option<PlaybackDetected>> {
        for (meter, output) in self
            .0
            .iter()
            .zip([PlaybackDetected::SpeakerA, PlaybackDetected::SpeakerB])
        {
            if unsafe { meter.GetPeakValue()? } >= QUIET {
                return Ok(Some(output));
            }
        }
        Ok(None)
    }
}

#[derive(Default)]
struct QuietWindow {
    mix_frames: usize,
    outputs_since: Option<Duration>,
}

impl QuietWindow {
    fn update(
        &mut self,
        now: Duration,
        frames: usize,
        peak: f32,
        gap: bool,
        output: Option<PlaybackDetected>,
    ) -> bool {
        if gap || peak >= QUIET {
            self.mix_frames = 0;
        } else {
            self.mix_frames = self.mix_frames.saturating_add(frames);
        }
        if output.is_some() || gap || peak >= QUIET {
            self.outputs_since = None;
        }
        let start = *self.outputs_since.get_or_insert(now);
        output.is_none()
            && self.mix_frames >= DRAIN_FRAMES
            && now.saturating_sub(start) >= QUIET_TIME
    }
}

// VAIO's endpoint peak can decay long after its actual samples go silent.
// Count fresh loopback frames instead. Check both physical endpoints too,
// since apps can play directly to either one without going through VAIO.
pub(super) fn wait_for_quiet(
    config: &Config,
    progress: &flume::Sender<&'static str>,
) -> Result<()> {
    let source = render_device(&config.source)?;
    let volume: IAudioEndpointVolume = unsafe { source.Activate(CLSCTX_ALL, None)? };
    ensure!(
        !unsafe { volume.GetMute()? }.as_bool(),
        "Unmute Windows before calibrating."
    );
    let outputs = Outputs::open(config)?;
    let input = super::wasapi::Capture::open(&source, true)?;
    let mut window = QuietWindow::default();
    let start = Instant::now();
    let mut last_packet = start;
    let mut last_activity = None;
    let mut reported = None;
    loop {
        ensure!(!progress.is_disconnected(), "Calibration cancelled.");
        std::thread::sleep(Duration::from_millis(12));
        let mut peak = 0.0_f32;
        let mut frames = 0;
        let gap = input.drain(|[l, r]| {
            frames += 1;
            peak = peak.max(l.abs()).max(r.abs());
        })?;
        if frames > 0 {
            last_packet = Instant::now();
        }
        ensure!(
            last_packet.elapsed() < Duration::from_millis(250),
            "Windows audio stopped responding. Reconnect both speakers."
        );
        let output = outputs.activity()?;
        let now = start.elapsed();
        if window.update(now, frames, peak, gap, output) && frames > 0 {
            return Ok(());
        }
        if peak >= QUIET {
            last_activity = Some(PlaybackDetected::Mix);
        } else if window.mix_frames >= 100 * super::dsp::MS && output.is_some() {
            last_activity = output;
        }
        if now >= WAIT_LIMIT {
            if let Some(active) = last_activity {
                return Err(active.into());
            }
            anyhow::bail!("Windows audio dropped out. Try again.");
        }
        if now >= Duration::from_millis(500) && reported != last_activity {
            if let Some(active) = last_activity {
                let _ = progress.send(active.label());
            }
            reported = last_activity;
        }
    }
}

struct Level {
    meter: IAudioMeterInformation,
    endpoint: IAudioEndpointVolume,
    before: f32,
    changed: bool,
}

impl Drop for Level {
    fn drop(&mut self) {
        if !self.changed {
            return;
        }
        // A manual adjustment during calibration takes precedence.
        unsafe {
            if self
                .endpoint
                .GetMasterVolumeLevelScalar()
                .is_ok_and(|v| v >= 0.999)
                && let Err(e) = self
                    .endpoint
                    .SetMasterVolumeLevelScalar(self.before, &LEVEL_CONTEXT)
            {
                eprintln!("Could not restore calibration volume: {e}");
            }
        }
    }
}

pub(super) struct TestLevels(Vec<Level>);

impl TestLevels {
    // Monitor both physical outputs for unexpected playback or manual changes.
    pub fn interrupted(&self) -> bool {
        self.0.iter().any(|level| unsafe {
            level.meter.GetPeakValue().map_or(true, |peak| peak > 0.1)
                || level.endpoint.GetMute().map_or(true, |mute| mute.as_bool())
                || level
                    .endpoint
                    .GetMasterVolumeLevelScalar()
                    .map_or(true, |v| v < 0.999)
        })
    }

    pub fn raise(config: &Config) -> Result<Self> {
        if let Some(active) = Outputs::open(config)?.activity()? {
            return Err(active.into());
        }
        let mut held = Self(Vec::new());
        for speaker in &config.speakers {
            let device = render_device(&speaker.id)?;
            unsafe {
                let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
                let meter = device.Activate(CLSCTX_ALL, None)?;
                let before = endpoint.GetMasterVolumeLevelScalar()?;
                let changed = before < 0.999;
                if changed {
                    // A calibration change must not trigger Silence's volume tick.
                    endpoint.SetMasterVolumeLevelScalar(1., &LEVEL_CONTEXT)?;
                }
                held.0.push(Level {
                    meter,
                    endpoint,
                    before,
                    changed,
                });
            }
        }
        Ok(held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_or_short_sound_only_restarts_the_quiet_window() {
        let mut quiet = QuietWindow::default();
        for tick in 0..=80 {
            let peak = if tick == 15 { 0.08 } else { 0. };
            let output = (tick == 31).then_some(PlaybackDetected::SpeakerB);
            assert_eq!(
                quiet.update(Duration::from_millis(tick * 10), 480, peak, false, output),
                tick >= 61
            );
        }
    }

    #[test]
    fn silence_requires_fresh_frames_and_both_speakers_quiet() {
        for blocked in [
            None,
            Some(PlaybackDetected::SpeakerA),
            Some(PlaybackDetected::SpeakerB),
        ] {
            let mut window = QuietWindow::default();
            for tick in 0..500 {
                let peak = if blocked.is_none() { QUIET } else { 0. };
                assert!(!window.update(
                    Duration::from_millis(tick * 10),
                    480,
                    peak,
                    false,
                    blocked
                ));
            }
        }
        let mut quiet = QuietWindow::default();
        assert!(!quiet.update(Duration::ZERO, 0, 0., false, None));
        assert!(!quiet.update(Duration::from_secs(1), 0, 0., false, None));
        assert!(!quiet.update(Duration::from_secs(2), DRAIN_FRAMES, 0., true, None));
        assert!(!quiet.update(
            Duration::from_millis(2300),
            DRAIN_FRAMES - 1,
            0.,
            false,
            None
        ));
        assert!(quiet.update(Duration::from_millis(2400), 1, 0., false, None));
    }

    #[test]
    #[ignore = "read-only preflight on the configured live pair, no mic, tones or volume writes"]
    fn live_quiet_check() -> Result<()> {
        let _com = crate::ComApartment::join_mta()?;
        let pair = crate::load_config()?.volume.dual;
        ensure!(
            super::super::status(&pair) == super::super::Status::Playing,
            "Pair is not active"
        );
        let (tx, rx) = flume::unbounded();
        let start = Instant::now();
        let result = wait_for_quiet(&pair, &tx);
        eprintln!(
            "quiet check {:?}, {:?}, {:?}",
            start.elapsed(),
            rx.try_iter().collect::<Vec<_>>(),
            result
        );
        if let Err(err) = result {
            ensure!(err.is::<PlaybackDetected>(), "{err:#}");
        }
        Ok(())
    }

    #[test]
    fn calibration_and_mute_do_not_overwrite_preset() {
        let f = Feedback::new(0.1);
        assert!(!f.observe(0.5, true));
        assert!(!f.observe(1.0, true));
        assert!(!f.observe(1.0, false));
        assert!(!f.observe(0.5, true));
        assert_eq!(f.pending.load(Ordering::Acquire), UNSET);
        assert!(f.observe(0.36999998, false));
        assert!(!f.observe(0.37, false));
        assert_eq!(f.pending.load(Ordering::Acquire), 37);
    }

    #[test]
    fn newest_external_change_wins_including_zero() {
        let f = Feedback::new(1.);
        for v in [0.9, 0.5, 0.1, 0.] {
            assert!(f.observe(v, false));
        }
        assert_eq!(f.pending.load(Ordering::Acquire), 0);
    }
}
