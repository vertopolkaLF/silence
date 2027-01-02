//! The tray owns the audio graph. The settings process only opens a microphone
//! during a user-requested measurement.
mod bridge;
mod calibration;
mod dsp;
mod levels;
mod wasapi;

use serde::{Deserialize, Serialize};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW},
};

pub(crate) use bridge::{is_bridge, is_speaker, is_vaio_input, preferred};
pub(crate) use calibration::{Measurement, measure};
pub(crate) use levels::PlaybackDetected;
pub(crate) use wasapi::play_clicks;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum Band {
    #[default]
    Full,
    Bass,
    High,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct Speaker {
    pub id: String,
    /// Physical Windows endpoint volume while the pair is active.
    pub level: u8,
    pub mono: bool,
    pub band: Band,
}

impl Default for Speaker {
    fn default() -> Self {
        Self {
            id: String::new(),
            level: 100,
            mono: false,
            band: Band::Full,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// Pinned on enable. Never start broadcasting a newly selected headset.
    pub source: String,
    /// The user enabled paired playback with a supported software endpoint.
    pub managed: bool,
    /// Physical render endpoints. The virtual source must never occupy a slot.
    pub speakers: [Speaker; 2],
    pub crossover_hz: u16,
    /// Positive delays the second speaker, negative delays the first.
    pub offset_ms: i16,
    pub mic: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            source: String::new(),
            managed: false,
            speakers: Default::default(),
            crossover_hz: 120,
            offset_ms: 0,
            mic: String::new(),
        }
    }
}

impl Config {
    /// Legacy settings stored the physical Windows output as an empty A.
    /// Resolve it to the real device in the picker and when loading a route.
    pub fn bind_source(&mut self, source: String) {
        if self.source != source && !self.source.is_empty() {
            self.offset_ms = 0;
            self.managed = false;
        }
        self.source = source;
        if !self.managed
            && self.speakers[0].id.is_empty()
            && !self.speakers[1].id.eq_ignore_ascii_case(&self.source)
        {
            self.speakers[0].id.clone_from(&self.source);
        }
    }

    pub fn prepare_pair(&mut self, devices: &[crate::AudioDevice]) {
        if !self.enabled {
            return;
        }
        let Some(default) = devices.iter().find(|d| d.is_default) else {
            return;
        };
        if !self.contains(&default.id) && !is_bridge(default) {
            return;
        }
        let Some(bus) = preferred(devices) else {
            return;
        };
        if self.contains(&bus.id) {
            return;
        }
        if self.source != bus.id {
            self.offset_ms = 0;
        }
        self.source.clone_from(&bus.id);
        self.managed = true;
    }

    pub fn contains(&self, id: &str) -> bool {
        !id.is_empty() && self.speakers.iter().any(|s| s.id.eq_ignore_ascii_case(id))
    }

    /// Name the pair in speaker order, including while headphones are selected.
    /// Keep the real endpoint names intact for driver detection and setup.
    pub(crate) fn pair_label(&self, devices: &[crate::AudioDevice], mode: &str) -> Option<String> {
        let find = |id: &str| devices.iter().find(|d| d.id.eq_ignore_ascii_case(id));
        if !self.enabled || !self.managed || !self.valid() || !is_bridge(find(&self.source)?) {
            return None;
        }
        let [a, b] = &self.speakers;
        let speakers = [find(&a.id)?, find(&b.id)?];
        if !speakers.iter().all(|d| is_speaker(d)) {
            return None;
        }
        let mut labels = speakers.map(|d| d.display_name(mode));
        if labels[0].eq_ignore_ascii_case(&labels[1]) || labels.iter().any(|s| s.trim().is_empty())
        {
            labels = speakers.map(|d| d.display_name(crate::AUDIO_DEVICE_NAME_BOTH));
        }
        Some(format!("{} + {}", labels[0], labels[1]))
    }

    pub fn for_output(&self, id: &str) -> Option<Self> {
        (self.enabled
            && self.managed
            && self.valid()
            && !self.contains(&self.source)
            && (self.contains(id) || self.source.eq_ignore_ascii_case(id)))
        .then(|| self.clone())
    }

    pub fn with_delay(&self, offset: i16) -> Self {
        let mut pair = self.clone();
        pair.offset_ms = offset.clamp(-300, 300);
        pair
    }

    pub fn select_speaker(&mut self, index: usize, id: String) {
        if self.speakers[index].id == id {
            return;
        }
        if !id.is_empty() && self.speakers[1 - index].id.eq_ignore_ascii_case(&id) {
            // Keep levels, filters and the acoustic correction with their devices.
            self.speakers.swap(0, 1);
            self.offset_ms = -self.offset_ms;
        } else {
            self.speakers[index].id = id;
            self.offset_ms = 0;
        }
    }

    pub fn normalize(&mut self) {
        if self.enabled && self.speakers[0].id.is_empty() {
            self.bind_source(self.source.clone());
        }
        for speaker in &mut self.speakers {
            speaker.level = speaker.level.min(100);
        }
        self.crossover_hz = self.crossover_hz.clamp(50, 350);
        self.offset_ms = self.offset_ms.clamp(-300, 300);
    }

    pub fn valid(&self) -> bool {
        let [a, b] = &self.speakers;
        !self.source.is_empty()
            && !a.id.is_empty()
            && !b.id.is_empty()
            && !a.id.eq_ignore_ascii_case(&b.id)
    }

    pub fn same_devices(&self, other: &Self) -> bool {
        self.source == other.source && (0..2).all(|i| self.speakers[i].id == other.speakers[i].id)
    }

    pub fn enable(&mut self, enabled: bool, default: String) {
        if enabled && !self.managed {
            self.bind_source(default);
        }
        self.enabled = enabled;
    }

    pub fn set_enabled(&mut self, enabled: bool, devices: &[crate::AudioDevice]) {
        let current = devices.iter().find(|d| d.is_default);
        if enabled && current.is_some_and(is_bridge) {
            self.enabled = true;
        } else {
            self.enable(enabled, current.map(|d| d.id.clone()).unwrap_or_default());
        }
        self.prepare_pair(devices);
    }

    // Only for the tray process, which owns both the worker and the popup.
    pub(crate) fn playing_locally(&self) -> bool {
        self.enabled && self.managed && PLAYING.load(Ordering::Acquire) == self.key()
    }

    // Ignore stale status replies and never play probes on a different route.
    fn key(&self) -> usize {
        let mut hash = DefaultHasher::new();
        self.hash(&mut hash);
        (hash.finish() as usize).max(1)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Route {
    config: Config,
    current: String,
    master: f32,
}

enum Command {
    Set(Option<Route>),
    Probe(usize, calibration::Pass),
    MixerStarted,
    Devices(Vec<crate::AudioDevice>),
    Stop(flume::Sender<()>),
}

static WORKER: OnceLock<flume::Sender<Command>> = OnceLock::new();
static PLAYING: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicUsize = AtomicUsize::new(0);
static WATCH_VM: AtomicBool = AtomicBool::new(false);
static PARTIAL: AtomicBool = AtomicBool::new(false);
static MIXER: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
// The settings process only requests a pass for the already active pair.
// The tray owns levels, audio clients and cleanup even if settings closes.
const IDLE: usize = 0;
const QUEUED: usize = 1;
const LISTENING: usize = 2;
const FINISHED: usize = 3;
const INTERRUPTED: usize = 4;
const POLL: isize = 3;
static PASS: AtomicUsize = AtomicUsize::new(IDLE);

pub(crate) fn shutdown() {
    if let Some(tx) = WORKER.get() {
        let (done, wait) = flume::bounded(1);
        if tx.send(Command::Stop(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(2));
        }
    }
}

pub(crate) fn sync() {
    let app = crate::STATE.lock().unwrap();
    let config = &app.volume.dual;
    let source = &app.output_volume;
    let route = app
        .modules
        .volume
        .then(|| config.for_output(&source.device_id))
        .flatten()
        .map(|config| Route {
            current: source.device_id.clone(),
            // The notification binding can still point at speaker A or B
            // while the default is being switched. Wait for VAIO's reading.
            master: if source.muted || !source.device_id.eq_ignore_ascii_case(&config.source) {
                0.
            } else {
                source.level.clamp(0., 1.)
            },
            config,
        });
    drop(app);
    if route.is_none() && WORKER.get().is_none() {
        return;
    }
    let tx = WORKER.get_or_init(|| {
        let (tx, rx) = flume::unbounded();
        let monitor = tx.clone();
        std::thread::spawn(move || {
            let _com = crate::ComApartment::join_mta();
            while !monitor.is_disconnected() {
                std::thread::sleep(Duration::from_secs(2));
                if WATCH_VM.load(Ordering::Acquire) && bridge::mixer_running() {
                    let _ = monitor.send(Command::MixerStarted);
                } else if WATCH_VM.load(Ordering::Acquire)
                    && PARTIAL.load(Ordering::Acquire)
                    && let Ok(devices) = crate::render_devices()
                {
                    let _ = monitor.send(Command::Devices(devices));
                }
            }
        });
        std::thread::spawn(move || worker(rx));
        tx
    });
    let _ = tx.send(Command::Set(route));
}

fn worker(rx: flume::Receiver<Command>) {
    let Ok(_com) = crate::ComApartment::join_mta() else {
        return;
    };
    let mut bridge: Option<bridge::Bridge> = None;
    let mut current: Option<Route> = None;
    let mut key = 0;
    let mut graph: Option<wasapi::Graph> = None;
    let mut testing: Option<Route> = None;
    let mut resume = false;
    loop {
        let command = if graph.is_some() || std::mem::take(&mut resume) {
            rx.try_recv().ok()
        } else if current.is_some() {
            rx.recv_timeout(Duration::from_secs(2)).ok()
        } else {
            rx.recv().ok()
        };
        for cmd in command.into_iter().chain(rx.try_iter()) {
            match cmd {
                Command::Stop(done) => {
                    drop(graph);
                    drop(bridge);
                    let _ = done.send(());
                    return;
                }
                Command::Devices(devices) => {
                    if let (Some(graph), Some(route)) = (&mut graph, &current) {
                        graph.reconnect(&route.config, &devices);
                    }
                }
                Command::MixerStarted => {
                    if WATCH_VM.swap(false, Ordering::AcqRel) {
                        graph = None;
                        bridge = None;
                        if testing.take().is_some() {
                            PASS.store(INTERRUPTED, Ordering::Release);
                        }
                        PLAYING.store(0, Ordering::Release);
                        MIXER.store(true, Ordering::Release);
                        FAILED.store(key, Ordering::Release);
                    }
                }
                Command::Set(next) => {
                    if current != next {
                        if let Some(active) = testing.as_mut() {
                            if let Some(r) = &next
                                && r.config.key() == key
                                && r.master > 0.
                            {
                                active.master = r.master;
                            } else {
                                graph = None;
                                resume = true;
                                testing = None;
                                PASS.store(INTERRUPTED, Ordering::Release);
                            }
                        }
                        if !matches!((&current, &next), (Some(a),Some(b)) if a.config.same_devices(&b.config)
                            && (a.current == b.current || b.current == b.config.source))
                        {
                            graph = None;
                            WATCH_VM.store(false, Ordering::Release);
                            PLAYING.store(0, Ordering::Release);
                        }
                        if !next.as_ref().is_some_and(|r| {
                            r.config.managed
                                && bridge.as_ref().is_some_and(|b| b.id == r.config.source)
                        }) {
                            bridge = None;
                        }
                        key = next.as_ref().map_or(0, |route| route.config.key());
                        current = next;
                    }
                }
                Command::Probe(requested, pass) => {
                    let start = (|| -> anyhow::Result<Route> {
                        let mut route =
                            current.clone().ok_or_else(|| anyhow::anyhow!("No pair"))?;
                        anyhow::ensure!(requested == key && route.master > 0. && testing.is_none());
                        route.config = route.config.with_delay(pass.offset);
                        graph
                            .as_mut()
                            .ok_or_else(|| anyhow::anyhow!("No stream"))?
                            .probe(&route.config)?;
                        Ok(route)
                    })();
                    match start {
                        Ok(route) => {
                            testing = Some(route);
                            PASS.store(LISTENING, Ordering::Release);
                        }
                        Err(err) => {
                            PASS.store(INTERRUPTED, Ordering::Release);
                            eprintln!("Could not start speaker calibration: {err:#}");
                        }
                    }
                }
            }
        }
        let Some(live) = &current else { continue };
        let route = testing.as_ref().unwrap_or(live);
        let result = (|| -> anyhow::Result<()> {
            if graph.is_none() {
                MIXER.store(false, Ordering::Release);
                if bridge::mixer_running() {
                    MIXER.store(true, Ordering::Release);
                    anyhow::bail!("Close the Voicemeeter mixer to avoid duplicate output");
                }
                let mut opened = wasapi::Graph::open(route)?;
                opened.prime(route)?;
                bridge = bridge::Bridge::connect(route, bridge.take())?;
                // Switch the default away from the physical device before
                // raising it, and restore its volume before handing it back.
                opened.bind_levels(&route.config)?;
                WATCH_VM.store(true, Ordering::Release);
                graph = Some(opened);
            }
            graph.as_mut().unwrap().pump(route)
        })();
        if testing.is_some() && (result.is_err() || graph.as_ref().is_none_or(|g| !g.probing())) {
            testing = None;
            let ok = result.is_ok() && graph.as_ref().is_some_and(|g| g.probe_completed());
            PASS.store(if ok { FINISHED } else { INTERRUPTED }, Ordering::Release);
        }
        if let Err(error) = result {
            WATCH_VM.store(false, Ordering::Release);
            graph = None;
            bridge = None;
            PLAYING.store(0, Ordering::Release);
            BUSY.store(
                crate::windows_error_code(&error)
                    == Some(windows::Win32::Media::Audio::AUDCLNT_E_DEVICE_IN_USE),
                Ordering::Relaxed,
            );
            if FAILED.swap(key, Ordering::Release) != key {
                eprintln!("dual output: {error:#}");
            }
        } else {
            FAILED.store(0, Ordering::Relaxed);
            PARTIAL.store(
                graph.as_ref().is_some_and(|g| !g.complete()),
                Ordering::Release,
            );
            PLAYING.store(key, Ordering::Release);
        }
    }
}

// No microphone access or caller-supplied device ids via IPC.
pub(crate) fn message(key: usize, probe: isize) -> isize {
    if probe == POLL {
        return PASS.load(Ordering::Acquire) as isize;
    }
    if key != 0 && PLAYING.load(Ordering::Acquire) == key {
        if PARTIAL.load(Ordering::Acquire) {
            return 6;
        }
        if let Some(pass) = calibration::Pass::decode(probe) {
            let Some(tx) = WORKER.get() else { return 0 };
            if PASS
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                    (!matches!(state, QUEUED | LISTENING)).then_some(QUEUED)
                })
                .is_err()
            {
                return 0;
            }
            if tx.send(Command::Probe(key, pass)).is_err() {
                PASS.store(INTERRUPTED, Ordering::Release);
                return 0;
            }
            return 5;
        }
        1
    } else if FAILED.load(Ordering::Acquire) == key {
        if MIXER.load(Ordering::Acquire) {
            4
        } else if BUSY.load(Ordering::Relaxed) {
            3
        } else {
            2
        }
    } else {
        0
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) enum Status {
    #[default]
    Starting,
    Playing,
    Partial,
    Failed,
    Busy,
    MixerRunning,
    NoTray,
}

pub(crate) fn status(config: &Config) -> Status {
    match query(config.key(), 0) {
        None => Status::NoTray,
        Some(1) => Status::Playing,
        Some(6) => Status::Partial,
        Some(2) => Status::Failed,
        Some(3) => Status::Busy,
        Some(4) => Status::MixerRunning,
        _ => Status::Starting,
    }
}

fn query(key: usize, action: isize) -> Option<usize> {
    let Some(hwnd) = crate::hidden_window() else {
        return None;
    };
    let mut reply = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            crate::WM_DUAL_OUTPUT,
            WPARAM(key),
            LPARAM(action),
            SMTO_ABORTIFHUNG,
            250,
            Some(&mut reply),
        )
    };
    (ok.0 != 0).then_some(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voicemeeter_input_feeds_both_speakers_without_switching_at_zero() {
        let mut pair = Config::default();
        pair.enable(true, "usb".into());
        pair.select_speaker(1, "realtek".into());
        let devices = [
            ("usb", "Speakers", "GS517 USB Speaker"),
            ("realtek", "Big Sound", "Realtek(R) Audio"),
            ("aux", "Voicemeeter AUX Input", "VB-Audio Voicemeeter VAIO"),
            ("fake", "Voicemeeter Input", "USB Audio"),
            ("vaio", "Voicemeeter Input", "VB-Audio Voicemeeter VAIO"),
        ]
        .map(|(id, name, system)| crate::AudioDevice {
            id: id.into(),
            name: name.into(),
            system_name: system.into(),
            is_default: id == "usb",
            form_factor: crate::audio_devices::EndpointFormFactorKind::Speakers,
        });
        pair.prepare_pair(&devices[..4]);
        assert!(pair.for_output("usb").is_none());
        assert!(!is_speaker(&devices[2]));
        pair.prepare_pair(&devices);
        assert!(pair.managed);
        for delay in [-300, 0, 22, -56, 300] {
            let mut next = pair.with_delay(delay);
            next.normalize();
            assert_eq!(next.source, "vaio");
            assert_eq!(next.offset_ms, delay);
            assert_eq!(next.speakers, pair.speakers);
            assert_eq!(next.for_output("vaio").unwrap(), next);
            assert!(next.for_output("aux").is_none());
        }
        let pretty = crate::AUDIO_DEVICE_NAME_PRETTY;
        assert_eq!(
            pair.pair_label(&devices, pretty).as_deref(),
            Some("Speakers + Big Sound")
        );
        assert_eq!(
            pair.pair_label(&devices, crate::AUDIO_DEVICE_NAME_SYSTEM)
                .as_deref(),
            Some("GS517 USB Speaker + Realtek(R) Audio")
        );
        assert!(pair.pair_label(&devices[..4], pretty).is_none());
        pair.select_speaker(0, "realtek".into());
        assert_eq!(
            pair.pair_label(&devices, pretty).as_deref(),
            Some("Big Sound + Speakers")
        );
        let mut renamed = devices.clone();
        renamed[1].name = "Speakers".into();
        assert_eq!(
            pair.pair_label(&renamed, pretty).as_deref(),
            Some("Speakers (Realtek(R) Audio) + Speakers (GS517 USB Speaker)")
        );
        pair.source = "fake".into();
        assert!(pair.pair_label(&devices, pretty).is_none());
        assert!(is_bridge(&devices[4]));
    }

    #[test]
    fn a_pair_follows_either_speaker_and_never_broadcasts_headphones() {
        let mut c = Config::default();
        c.enable(true, "usb".into());
        c.select_speaker(1, "realtek".into());
        let devices = [
            ("usb", "GS517 USB Speaker"),
            ("realtek", "Realtek(R) Audio"),
            ("other", "Third party software audio"),
            ("pair", "VB-Audio Voicemeeter VAIO"),
        ]
        .map(|(id, system)| crate::AudioDevice {
            id: id.into(),
            name: if id == "pair" {
                "Voicemeeter Input"
            } else {
                "Speakers"
            }
            .into(),
            system_name: system.into(),
            is_default: id == "usb",
            form_factor: crate::audio_devices::EndpointFormFactorKind::Speakers,
        });
        c.prepare_pair(&devices[..3]);
        assert!(!c.managed);
        assert!(c.for_output("realtek").is_none());
        assert!(c.for_output("other").is_none());
        c.prepare_pair(&devices);
        assert!(c.managed);
        assert_eq!(c.source, "pair");
        c.offset_ms = -80;
        for id in ["realtek", "usb", "pair"] {
            let live = c.for_output(id).unwrap();
            assert!(!live.contains(&live.source));
            assert_eq!(live.offset_ms, -80);
        }
        assert!(c.for_output("headphones").is_none());
        let original = c.clone();
        c.set_enabled(false, &[]);
        assert!(c.for_output("pair").is_none());
        c.set_enabled(true, &devices);
        assert_eq!(c, original);
    }

    #[test]
    fn visibility_pref_survives_reload_without_changing_the_audio_key() {
        let mut volume: crate::VolumeConfig = serde_json::from_str(r#"{"dual":{}}"#).unwrap();
        assert!(volume.hide_dual_speakers);
        let key = volume.dual.key();
        volume.hide_dual_speakers = false;
        let saved = serde_json::to_string(&volume).unwrap();
        let loaded: crate::VolumeConfig = serde_json::from_str(&saved).unwrap();
        assert!(!loaded.hide_dual_speakers);
        assert_eq!(loaded.dual.key(), key);
    }

    #[test]
    fn quick_switchers_keep_the_pair_available_from_headphones() {
        let mut state = crate::AppState::default();
        state.modules.volume = true;
        state.volume = crate::VolumeConfig::default();
        let pair = &mut state.volume.dual;
        pair.enabled = true;
        pair.managed = true;
        pair.source = "bus".into();
        pair.select_speaker(0, "usb".into());
        pair.select_speaker(1, "realtek".into());
        let visible = |state: &crate::AppState, ids: &[&str]| {
            let mut devices = ids
                .iter()
                .map(|id| crate::AudioDevice {
                    id: id.to_string(),
                    name: if *id == "bus" {
                        "Voicemeeter Input"
                    } else {
                        id
                    }
                    .to_string(),
                    system_name: if *id == "bus" {
                        "VB-Audio Voicemeeter VAIO"
                    } else {
                        "USB"
                    }
                    .into(),
                    is_default: *id == "headphones",
                    form_factor: crate::audio_devices::EndpointFormFactorKind::Speakers,
                })
                .collect();
            crate::filter_cycle_choices(&mut devices, state);
            devices.into_iter().map(|d| d.id).collect::<Vec<_>>()
        };
        let all = ["USB", "bus", "headphones", "realtek", "other"];
        assert_eq!(visible(&state, &all), ["bus", "headphones", "other"]);
        assert_eq!(visible(&state, &all[..3]), all[..3]);
        let no_bus = ["USB", "headphones", "realtek"];
        assert_eq!(visible(&state, &no_bus), no_bus);
        state.volume.favorite_output_devices = vec!["USB".into(), "headphones".into()];
        assert_eq!(visible(&state, &all), ["bus", "headphones"]);
        state.volume.hide_dual_speakers = false;
        assert_eq!(visible(&state, &all), ["USB", "headphones"]);
        state.volume.favorite_output_devices.clear();
        assert_eq!(visible(&state, &all), all);
        state.volume.hide_dual_speakers = true;
        state.volume.dual.enabled = false;
        let singles = ["USB", "headphones", "realtek", "other"];
        assert_eq!(visible(&state, &all), singles);
        state.volume.favorite_output_devices = vec!["bus".into()];
        assert_eq!(visible(&state, &all), singles);
        state.volume.dual = Config::default();
        assert_eq!(visible(&state, &all), singles);
    }

    #[test]
    fn disabled_pair_only_hides_the_vaio_bridge() {
        let mut state = crate::AppState::default();
        state.modules.volume = true;
        state.volume = crate::VolumeConfig::default();
        let mut devices = [
            ("Voicemeeter Input", "VB-Audio Voicemeeter VAIO"),
            ("Voicemeeter AUX Input", "VB-Audio Voicemeeter VAIO"),
            ("Voicemeeter Input", "USB Audio"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (name, system))| crate::AudioDevice {
            id: i.to_string(),
            name: name.into(),
            system_name: system.into(),
            is_default: i == 0,
            form_factor: crate::audio_devices::EndpointFormFactorKind::Speakers,
        })
        .collect::<Vec<_>>();
        let all = devices.clone();
        crate::filter_switchable_outputs(&mut devices, &state);
        assert_eq!(devices, all[1..]);
        state.volume.dual.enabled = true;
        let mut visible = all.clone();
        crate::filter_switchable_outputs(&mut visible, &state);
        assert_eq!(visible, all);
        state.modules.volume = false;
        crate::filter_switchable_outputs(&mut visible, &state);
        assert_eq!(visible, all[1..]);
    }

    #[test]
    #[ignore = "isolated process with both configured speakers attached; no audio or settings writes"]
    fn live_output_switchers_and_tray_toggle() -> anyhow::Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreatePopupMenu, DestroyMenu, GetMenuState, MF_BYCOMMAND, MF_CHECKED,
        };
        let _com = crate::ComApartment::join_mta()?;
        let mut pair = crate::load_config()?.volume.dual;
        pair.enabled = true;
        let all = crate::render_devices()?;
        assert!(pair.managed && pair.valid());
        let mode = crate::AUDIO_DEVICE_NAME_PRETTY;
        let alias = pair
            .pair_label(&all, mode)
            .expect("both speakers and bus connected");
        let bus = all.iter().find(|d| d.id == pair.source).unwrap();
        let output = crate::OutputVolumeState {
            device_id: pair.source.clone(),
            device_name: bus.name.clone(),
            ..Default::default()
        };
        // Exercise both states even if the listener is using headphones.
        // Only the copy gets a new default, never the Windows endpoints.
        for (enabled, playing, hide) in [
            (true, true, true),
            (true, true, false),
            (true, false, true),
            (false, false, true),
            (false, false, false),
        ] {
            {
                let mut state = crate::STATE.lock().unwrap();
                state.modules.volume = true;
                state.volume.favorite_output_devices.clear();
                state.volume.dual = pair.clone();
                state.volume.dual.enabled = enabled;
                state.volume.hide_dual_speakers = hide;
                state.advanced.audio_device_name_display = mode.into();
                crate::OUTPUT_NAME_CACHE.lock().unwrap().take();
            }
            PLAYING.store(if playing { pair.key() } else { 0 }, Ordering::Release);
            let expected = all.len()
                - if !enabled {
                    all.iter().filter(|d| is_bridge(d)).count()
                } else if hide {
                    2
                } else {
                    0
                };
            let mut paired = all.clone();
            for d in &mut paired {
                d.is_default = d.id == pair.source;
            }
            let state = crate::STATE.lock().unwrap();
            crate::filter_switchable_outputs(&mut paired, &state);
            drop(state);
            assert_eq!(paired.len(), expected);
            let tray = crate::switchable_outputs();
            assert_eq!(tray.len(), expected);
            let label = if enabled { &alias } else { &bus.name };
            assert_eq!(
                tray.iter().find(|d| d.id == pair.source).map(|d| &d.name),
                enabled.then_some(&alias)
            );
            assert_eq!(&crate::popup_state(&output).device_name, label);
            assert_eq!(&crate::output_display_name(&output), label);
            if enabled && hide {
                assert!(!tray.iter().any(|d| pair.contains(&d.id)));
                assert!(tray.iter().any(|d| d.id == pair.source));
                eprintln!(
                    "Output options: {:?}",
                    tray.iter().map(|d| &d.name).collect::<Vec<_>>()
                );
            }
            let popup = crate::popup_output_devices();
            assert_eq!(popup.len(), expected);
            assert_eq!(
                popup.iter().find(|d| d.id == pair.source).map(|d| &d.name),
                enabled.then_some(&alias)
            );
            assert!(
                crate::render_devices()?
                    .iter()
                    .any(|d| d.id == pair.source && is_bridge(d))
            );
            let mut cycle = all.clone();
            crate::filter_cycle_choices(&mut cycle, &crate::STATE.lock().unwrap());
            assert_eq!(cycle.len(), expected);
            assert_eq!(cycle.iter().any(|d| d.id == pair.source), enabled);
            let menu = unsafe { CreatePopupMenu()? };
            let mut commands = std::collections::HashMap::new();
            crate::append_dual_output_toggle(menu, &mut commands);
            let id = crate::ID_MENU_DUAL_OUTPUT;
            let flags = unsafe { GetMenuState(menu, id as u32, MF_BYCOMMAND) };
            unsafe { DestroyMenu(menu)? };
            assert_ne!(flags, u32::MAX);
            assert_eq!(flags & MF_CHECKED.0 != 0, enabled);
            assert!(matches!(
                commands.remove(&id),
                Some(crate::TrayDeviceCommand::DualOutput(next)) if next != enabled
            ));
        }
        Ok(())
    }

    #[test]
    fn old_settings_do_not_enable_speakers_and_imports_are_bounded() {
        let old = crate::parse_config_content("{}").unwrap();
        assert!(!old.volume.dual.enabled);
        let mut c: Config = serde_json::from_str(
            r#"{"speakers":[{},{"level":200}],"offset_ms":-2000,"crossover_hz":1}"#,
        )
        .unwrap();
        c.normalize();
        assert_eq!(c.offset_ms, -300);
        assert_eq!(c.crossover_hz, 50);
        assert_eq!(c.speakers[1].level, 100);
        c.speakers[0].id = "a".into();
        c.offset_ms = -1200;
        c.normalize();
        assert_eq!(c.offset_ms, -300);
    }

    #[test]
    fn legacy_windows_output_and_reversed_mirror_keep_their_device_settings() {
        let mut c = Config {
            enabled: true,
            source: "gs517".into(),
            ..Default::default()
        };
        c.speakers[1].id = "realtek".into();
        c.speakers[1].level = 55;
        c.offset_ms = 12;
        c.normalize();
        assert!(c.valid());
        assert_eq!(c.speakers[0].id, "gs517");
        assert!(c.for_output("gs517").is_none());
        c.select_speaker(1, "gs517".into());
        c.normalize();
        assert!(c.valid());
        assert_eq!(c.speakers[0].id, "realtek");
        assert_eq!(c.speakers[0].level, 55);
        assert_eq!(c.offset_ms, -12);
        assert!(c.for_output("realtek").is_none());
    }

    #[test]
    fn same_device_cannot_loop_back_and_new_source_clears_old_delay() {
        let mut c = Config::default();
        c.enable(true, "bus".into());
        assert!(!c.valid());
        c.speakers[1].id = "BUS".into();
        assert!(!c.valid());
        c.speakers[1].id = "b".into();
        assert!(c.valid() && c.contains(&c.source));
        c.speakers[0].id = "B".into();
        assert!(!c.valid());
        c.speakers[0].id = "a".into();
        assert!(c.valid() && !c.contains(&c.source));
        c.offset_ms = -12;
        let mut edited = c.clone();
        edited.speakers[1].level = 50;
        assert!(c.same_devices(&edited));
        c.enable(false, "headphones".into());
        assert_eq!(c.source, "bus");
        c.enable(true, "a".into());
        assert!(c.valid() && c.contains(&c.source));
        assert!(!c.same_devices(&edited));
        assert_eq!(c.offset_ms, 0);
    }
}
