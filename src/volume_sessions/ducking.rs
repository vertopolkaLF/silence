//! One tray-owned worker, with cached COM handles between discovery passes.
mod speech;
use super::{
    Session, all_render_sessions, foreground_app_key, lowercase_file_name,
    select_target_session_indices,
};
use serde::{Deserialize, Serialize};
use speech::Speech;
use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::Media::Audio::{
        Endpoints::IAudioMeterInformation, IChannelAudioVolume, ISimpleAudioVolume,
    },
    core::Interface,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub source: String,
    /// Empty follows the foreground window.
    pub target: String,
    pub depth: u8,
    pub hold_ms: u16,
    pub release_ms: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            source: "discord.exe".into(),
            target: String::new(),
            depth: 60,
            hold_ms: 500,
            release_ms: 450,
        }
    }
}

impl Config {
    pub fn conflict(&self) -> bool {
        self.source.trim().is_empty()
            || lowercase_file_name(&self.source) == lowercase_file_name(&self.target)
    }
}

struct Worker {
    tx: mpsc::Sender<Config>,
    thread: thread::JoinHandle<()>,
    config: Config,
}
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

pub fn sync() {
    let mut worker = WORKER.lock().unwrap();
    let mut config = {
        let state = crate::STATE.lock().unwrap();
        let mut config = state.volume.ducking.clone();
        config.enabled &= state.modules.volume;
        config
    };
    config.enabled &= !config.conflict();
    if let Some(w) = worker.as_mut() {
        if w.config == config && !w.thread.is_finished() {
            return;
        }
        if w.tx.send(config.clone()).is_ok() {
            w.config = config;
            return;
        }
    }
    if config.enabled {
        let (tx, rx) = mpsc::channel();
        let initial = config.clone();
        if let Ok(thread) = thread::Builder::new()
            .name("smart-ducking".into())
            .spawn(move || run(initial, rx))
        {
            *worker = Some(Worker { tx, thread, config });
        }
    }
}

pub fn shutdown() {
    if let Some(w) = WORKER.lock().unwrap().take() {
        drop(w.tx);
        let _ = w.thread.join();
    }
}

// Use the session channel gains so volume wheel edits, mute, and master
// volume stay independent. Some drivers only expose the simple volume.
enum Gain {
    Channels(IChannelAudioVolume),
    Simple(ISimpleAudioVolume),
}

impl Gain {
    fn read(&self, out: &mut [f32]) -> windows::core::Result<()> {
        unsafe {
            match self {
                Self::Channels(v) => v.GetAllVolumes(out),
                Self::Simple(v) => {
                    out[0] = v.GetMasterVolume()?;
                    Ok(())
                }
            }
        }
    }
    fn write(&self, levels: &[f32]) -> windows::core::Result<()> {
        unsafe {
            match self {
                Self::Channels(v) => v.SetAllVolumes(levels, std::ptr::null()),
                Self::Simple(v) => v.SetMasterVolume(levels[0], std::ptr::null()),
            }
        }
    }
}

// The flyout reads this alongside its existing app snapshot. Only publish
// channel attenuation: a simple-volume fallback already moves the slider.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Indicator {
    keys: Vec<(String, String)>,
    gain: f32,
}

static INDICATOR: Mutex<Option<Indicator>> = Mutex::new(None);

pub(crate) fn indicator() -> Option<Indicator> {
    INDICATOR.lock().unwrap().clone()
}

impl Indicator {
    pub(crate) fn gain_for(&self, key: &str, endpoint: &str) -> f32 {
        if self.keys.iter().any(|(k, e)| k == key && e == endpoint) {
            self.gain
        } else {
            1.
        }
    }
}

struct Target {
    gain: Gain,
    baseline: Vec<f32>,
    last: Vec<f32>,
    current: Vec<f32>,
}

impl Target {
    fn new(v: &ISimpleAudioVolume) -> Self {
        let (gain, count) = v
            .cast::<IChannelAudioVolume>()
            .ok()
            .and_then(|c| {
                unsafe { c.GetChannelCount() }
                    .ok()
                    .filter(|n| (1..=64).contains(n))
                    .map(|n| (Gain::Channels(c), n))
            })
            .unwrap_or_else(|| (Gain::Simple(v.clone()), 1));
        Self {
            gain,
            baseline: Vec::new(),
            last: Vec::new(),
            current: vec![0.; count as usize],
        }
    }

    fn apply(&mut self, scale: f32) {
        if self.last.is_empty() && scale == 1. {
            return;
        }
        if self.gain.read(&mut self.current).is_err() {
            return;
        }
        // An external change supersedes our baseline, including on teardown.
        if !same_levels(&self.last, &self.current) {
            self.baseline.clone_from(&self.current);
            self.last.clear();
            if scale == 1. {
                return;
            }
        }
        for (v, b) in self.current.iter_mut().zip(&self.baseline) {
            *v = *b * scale;
        }
        if !same_levels(&self.last, &self.current) && self.gain.write(&self.current).is_ok() {
            if scale == 1. {
                self.last.clear();
            } else {
                self.last.clone_from(&self.current);
            }
        }
    }
}
fn same_levels(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.00001)
}
impl Drop for Target {
    fn drop(&mut self) {
        self.apply(1.);
    }
}

struct Source {
    speech: Option<Speech>,
    sessions: Vec<(ISimpleAudioVolume, Option<IAudioMeterInformation>)>,
    sustained: Option<Instant>,
}

impl Source {
    fn active(&mut self, now: Instant) -> bool {
        let audible = self.sessions.iter().any(|(v, _)| unsafe {
            v.GetMute().is_ok_and(|m| !m.as_bool()) && v.GetMasterVolume().unwrap_or(0.) > 0.
        });
        if let Some(speech) = &mut self.speech {
            match speech.poll() {
                Ok(voice) => return audible && voice,
                Err(_) => self.speech = None,
            }
        }
        let sound = audible
            && self.sessions.iter().any(|(_, m)| {
                m.as_ref()
                    .is_some_and(|m| unsafe { m.GetPeakValue() }.unwrap_or(0.) > 0.008)
            });
        if !sound {
            self.sustained = None;
            return false;
        }
        now.duration_since(*self.sustained.get_or_insert(now)) >= Duration::from_millis(125)
    }
}

#[derive(Default)]
struct Mix {
    sources: HashMap<u32, Source>,
    targets: HashMap<String, Target>,
    sessions: Vec<Session>,
    last_voice: Option<Instant>,
    amount: f32,
    showing: bool,
    targets_changed: bool,
}

impl Drop for Mix {
    fn drop(&mut self) {
        if self.showing {
            *INDICATOR.lock().unwrap() = None;
        }
    }
}
impl Mix {
    fn discover(&mut self, rule: &Config) {
        self.sessions = all_render_sessions(false).1;
        let mut previous = std::mem::take(&mut self.sources);
        for i in matching(&self.sessions, &rule.source) {
            let s = &self.sessions[i];
            if !s.active || s.pid == 0 || s.pid == std::process::id() {
                continue;
            }
            let source = self.sources.entry(s.pid).or_insert_with(|| {
                let mut src = previous.remove(&s.pid).unwrap_or_else(|| Source {
                    speech: Speech::open(s.pid).ok(),
                    sessions: Vec::new(),
                    sustained: None,
                });
                src.sessions.clear();
                src
            });
            source
                .sessions
                .push((s.volume.clone(), s.volume.cast().ok()));
        }
    }

    fn retarget(&mut self, rule: &Config) {
        if self.sources.is_empty() {
            // A chat client may close its stream between sentences. Let
            // existing targets finish their hold and fade before releasing.
            if self.amount == 0. {
                self.targets.clear();
            }
            return;
        }
        let key = if rule.target.is_empty() {
            foreground_app_key().unwrap_or_default()
        } else {
            rule.target.clone()
        };
        let mut keep = HashSet::new();
        if !key.is_empty() && lowercase_file_name(&key) != lowercase_file_name(&rule.source) {
            for i in matching(&self.sessions, &key) {
                let s = &self.sessions[i];
                if s.pid == std::process::id() || self.sources.contains_key(&s.pid) {
                    continue;
                }
                let Some(id) = &s.instance else { continue };
                keep.insert(id.clone());
                self.targets
                    .entry(id.clone())
                    .or_insert_with(|| Target::new(&s.volume));
            }
        }
        self.targets.retain(|id, _| keep.contains(id));
        self.targets_changed = true;
    }

    fn tick(&mut self, rule: &Config, now: Instant, elapsed: Duration) {
        for source in self.sources.values_mut() {
            if source.active(now) {
                self.last_voice = Some(now);
            }
        }
        let talking = self.last_voice.is_some_and(|t| {
            now.duration_since(t) < Duration::from_millis(rule.hold_ms.clamp(100, 2000) as u64)
        });
        self.amount = ramp(self.amount, talking, elapsed, rule.release_ms);
        let gain = 1. - self.amount * f32::from(rule.depth.clamp(5, 95)) / 100.;
        for target in self.targets.values_mut() {
            target.apply(gain);
        }
        if self.amount > 0. || self.showing {
            let mut state = INDICATOR.lock().unwrap();
            if gain == 1. || self.targets.is_empty() {
                *state = None;
            } else {
                let indicator = state.get_or_insert_with(Indicator::default);
                indicator.gain = gain;
                if self.targets_changed || !self.showing {
                    indicator.keys.clear();
                    for session in &self.sessions {
                        if let Some(target) = session
                            .instance
                            .as_ref()
                            .and_then(|id| self.targets.get(id))
                            && matches!(target.gain, Gain::Channels(_))
                            && !target.last.is_empty()
                        {
                            indicator
                                .keys
                                .push((session.key.clone(), session.endpoint_id.clone()));
                        }
                    }
                }
            }
            self.showing = state.is_some();
            self.targets_changed = false;
        }
    }
}

fn matching(sessions: &[Session], key: &str) -> Vec<usize> {
    select_target_session_indices(sessions, key, |s| &s.key, |s| lowercase_file_name(&s.key))
}
fn ramp(amount: f32, talking: bool, elapsed: Duration, release: u16) -> f32 {
    let ms = elapsed.as_secs_f32() * 1000.;
    if talking {
        (amount + ms / 90.).min(1.)
    } else {
        (amount - ms / f32::from(release.clamp(100, 2000))).max(0.)
    }
}

fn run(mut rule: Config, rx: mpsc::Receiver<Config>) {
    let Ok(_com) = crate::ComApartment::join_mta() else {
        return;
    };
    let mut mix = Mix::default();
    let mut last = Instant::now();
    let mut scan = last;
    let mut focus = last;
    loop {
        let change = if !rule.enabled {
            rx.recv().ok()
        } else {
            let now = Instant::now();
            if now >= scan {
                mix.discover(&rule);
                scan = now + Duration::from_millis(1500);
                focus = now;
            }
            if now >= focus && (!mix.sources.is_empty() || mix.amount == 0.) {
                mix.retarget(&rule);
                focus = now + Duration::from_millis(200);
            }
            mix.tick(&rule, now, now.duration_since(last));
            last = now;
            let sleep = if mix.sources.is_empty() && mix.amount == 0. {
                scan.saturating_duration_since(Instant::now())
            } else {
                Duration::from_millis(16)
            };
            match rx.recv_timeout(sleep) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => None,
            }
        };
        let Some(next) = change else { return };
        if !next.enabled || next.source != rule.source || next.target != rule.target {
            mix = Mix::default();
            scan = Instant::now();
        }
        focus = Instant::now();
        rule = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_are_opt_in_and_discord_cannot_duck_itself() {
        let mut rule: Config = serde_json::from_str("{}").unwrap();
        assert!(!rule.enabled && !rule.conflict());
        rule.target = r"C:\Discord\app-42\Discord.exe".into();
        assert!(rule.conflict());
    }
    #[test]
    #[ignore = "requires a Windows audio output"]
    fn isolated_silent_session_restores_channel_balance() -> anyhow::Result<()> {
        use windows::Win32::{Media::Audio::*, System::Com::*};
        let _com = crate::ComApartment::join_mta()?;
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let guid = CoCreateGuid()?;
            let format = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 2,
                nSamplesPerSec: 48000,
                nAvgBytesPerSec: 384000,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            // Private, non-persistent session. No audio is submitted or played.
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_NOPERSIST | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                600_000,
                0,
                &format,
                Some(&guid),
            )?;
            let control: IAudioSessionControl2 =
                client.GetService::<IAudioSessionControl>()?.cast()?;
            let volume: ISimpleAudioVolume = control.cast()?;
            let channels: IChannelAudioVolume = volume.cast()?;
            let count = channels.GetChannelCount()? as usize;
            let mut base = vec![0.8; count];
            base[0] = 0.6;
            channels.SetAllVolumes(&base, std::ptr::null())?;
            let mut actual = vec![0.; count];
            let mut target = Target::new(&volume);
            target.apply(0.5);
            channels.GetAllVolumes(&mut actual)?;
            assert!(same_levels(
                &actual,
                &base.iter().map(|v| v * 0.5).collect::<Vec<_>>()
            ));
            volume.SetMasterVolume(0.71, std::ptr::null())?;
            target.apply(0.4);
            drop(target);
            channels.GetAllVolumes(&mut actual)?;
            assert!(same_levels(&actual, &base));
            assert!((volume.GetMasterVolume()? - 0.71).abs() < 0.0001);
            let mut mix = Mix::default();
            let rule = Config::default();
            let now = Instant::now();
            mix.last_voice = Some(now);
            mix.targets.insert("test".into(), Target::new(&volume));
            mix.tick(&rule, now, Duration::from_millis(90));
            mix.tick(
                &rule,
                now + Duration::from_millis(490),
                Duration::from_millis(490),
            );
            channels.GetAllVolumes(&mut actual)?;
            assert!((actual[0] - 0.24).abs() < 0.0001);
            mix.tick(
                &rule,
                now + Duration::from_millis(950),
                Duration::from_millis(450),
            );
            channels.GetAllVolumes(&mut actual)?;
            assert!(same_levels(&actual, &base));
            drop(mix);
            let mut target = Target::new(&volume);
            target.apply(0.5);
            base[0] = 0.33;
            channels.SetAllVolumes(&base, std::ptr::null())?;
            drop(target);
            channels.GetAllVolumes(&mut actual)?;
            assert!(same_levels(&actual, &base));
        }
        Ok(())
    }

    #[test]
    fn ramps_reverse_from_current_level_and_finish_exactly() {
        let step = |v, t, ms| ramp(v, t, Duration::from_millis(ms), 450);
        let half = step(0., true, 45);
        assert_eq!(half, 0.5);
        assert_eq!(step(half, true, 100), 1.);
        let rising = step(1., false, 225);
        assert_eq!(rising, half);
        assert_eq!(step(rising, false, 450), 0.);
    }
}
