//! One event-driven MTA for loopback and both render clients. Let shared-mode
//! WASAPI convert endpoint formats. The mixer always sees stereo float at 48 kHz.
use super::{
    Route,
    calibration::Probe,
    dsp::{Clock, Frame, History, Limiter, MS, Mix, RATE},
};
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        Media::Audio::*,
        System::{
            Com::CLSCTX_ALL,
            Threading::{
                AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
                WaitForSingleObject,
            },
        },
    },
    core::{Interface, PCWSTR, w},
};

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Optional integration check. Negotiate all the streams concurrently without
/// starting them, reading any samples, playing sounds or changing device state.
#[test]
#[ignore = "requires SILENCE_TEST_OUTPUTS with comma-separated endpoint names, source first"]
fn negotiate_speaker_pair() -> Result<()> {
    let _com = crate::ComApartment::join_mta()?;
    let names = std::env::var("SILENCE_TEST_OUTPUTS")?;
    let devices = crate::render_devices()?;
    let event = Event(unsafe { CreateEventW(None, false, false, None)? });
    let mut outputs = Vec::new();
    let mut loopback = None;
    for (i, name) in names.split(',').enumerate() {
        let device = devices
            .iter()
            .find(|d| d.name.contains(name) || d.system_name.contains(name))
            .with_context(|| format!("missing {name}"))?;
        let endpoint = render_device(&device.id)?;
        eprintln!("Negotiating {} ({})", device.name, device.system_name);
        outputs.push(Render::open(&endpoint, &event).context("open renderer")?);
        if i == 0 {
            loopback = Some(
                Stream::open(&endpoint, AUDCLNT_STREAMFLAGS_LOOPBACK, None)
                    .context("open loopback")?,
            );
        }
    }
    ensure!(
        (2..=3).contains(&outputs.len()),
        "expected a source and one or two outputs"
    );
    assert!(loopback.is_some());
    Ok(())
}

struct AudioPriority(Option<HANDLE>);
impl Drop for AudioPriority {
    fn drop(&mut self) {
        if let Some(handle) = self.0 {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(handle);
            }
        }
    }
}

struct Stream(IAudioClient);
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Stop();
        }
    }
}

impl Stream {
    fn open(device: &IMMDevice, flags: u32, event: Option<&Event>) -> Result<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: RATE as u32,
            nAvgBytesPerSec: RATE as u32 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let mut flags =
            flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if event.is_some() {
            flags |= AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        }
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &format, None)?;
            if let Some(event) = event {
                client.SetEventHandle(event.0)?;
            }
            Ok(Self(client))
        }
    }
}

pub(super) struct Capture {
    reader: IAudioCaptureClient,
    end_time: std::cell::Cell<Option<f64>>,
    _stream: Stream,
}

impl Capture {
    pub fn open(device: &IMMDevice, loopback: bool) -> Result<Self> {
        let stream = Stream::open(
            device,
            if loopback {
                AUDCLNT_STREAMFLAGS_LOOPBACK
            } else {
                0
            },
            None,
        )?;
        unsafe {
            let reader = stream.0.GetService()?;
            stream.0.Start()?;
            Ok(Self {
                reader,
                end_time: Default::default(),
                _stream: stream,
            })
        }
    }

    pub fn drain(&self, mut push: impl FnMut(Frame)) -> Result<bool> {
        let mut discontinuity = false;
        unsafe {
            while self.reader.GetNextPacketSize()? > 0 {
                let (mut data, mut n, mut flags) = (std::ptr::null_mut(), 0, 0);
                let mut stamp = 0;
                self.reader
                    .GetBuffer(&mut data, &mut n, &mut flags, None, Some(&mut stamp))?;
                self.end_time.set(
                    (stamp != 0 && flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0)
                        .then(|| qpc_frames(stamp) + f64::from(n)),
                );
                discontinuity |= flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
                let silent = data.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                for i in 0..n as usize {
                    // Initialize negotiated exactly two IEEE float samples per frame.
                    let sample = if silent {
                        [0.; 2]
                    } else {
                        data.cast::<Frame>().add(i).read_unaligned()
                    };
                    push(sample.map(|x| if x.is_finite() { x } else { 0. }));
                }
                self.reader.ReleaseBuffer(n)?;
                if n == 0 {
                    break;
                }
            }
        }
        Ok(discontinuity)
    }
}

pub(super) fn render_device(id: &str) -> Result<IMMDevice> {
    let enumerator = crate::audio_device_enumerator()?;
    let wide = crate::wide(id);
    unsafe {
        let device = enumerator.GetDevice(PCWSTR(wide.as_ptr()))?;
        let endpoint: IMMEndpoint = device.cast()?;
        ensure!(
            endpoint.GetDataFlow()? == eRender && device.GetState()? == DEVICE_STATE_ACTIVE,
            "inactive output"
        );
        ensure!(
            crate::endpoint_device_id(&device)?.eq_ignore_ascii_case(id),
            "unexpected output"
        );
        Ok(device)
    }
}

// Convert WASAPI's correlated performance counter (100 ns units) to
// frames on one common clock. Device position uses GetFrequency units.
fn qpc_frames(stamp: u64) -> f64 {
    stamp as f64 * RATE as f64 / 10_000_000.
}

struct RenderClock {
    device: IAudioClock,
    frames_per_tick: f64,
}

impl RenderClock {
    fn new(client: &IAudioClient) -> Option<Self> {
        let device: IAudioClock = unsafe { client.GetService().ok()? };
        let frequency = unsafe { device.GetFrequency().ok()? };
        (frequency > 0).then(|| Self {
            device,
            frames_per_tick: RATE as f64 / frequency as f64,
        })
    }

    fn presentation(&self, submitted: u64) -> Option<f64> {
        let (mut played, mut stamp) = (0, 0);
        unsafe {
            self.device
                .GetPosition(&mut played, Some(&mut stamp))
                .ok()?;
        }
        let queued = submitted as f64 - played as f64 * self.frames_per_tick;
        (stamp != 0 && played != 0 && queued >= 0.).then(|| qpc_frames(stamp) + queued)
    }
}

struct Render {
    writer: IAudioRenderClient,
    timeline: Option<RenderClock>,
    submitted: u64,
    stream: Stream,
    capacity: u32,
    clock: Clock,
    mix: Mix,
    limiter: Limiter,
}

impl Render {
    fn open(device: &IMMDevice, event: &Event) -> Result<Self> {
        let stream = Stream::open(device, 0, Some(event))?;
        unsafe {
            let writer = stream.0.GetService()?;
            let capacity = stream.0.GetBufferSize()?.min((30 * MS) as u32);
            Ok(Self {
                writer,
                timeline: RenderClock::new(&stream.0),
                submitted: 0,
                stream,
                capacity,
                clock: Default::default(),
                mix: Default::default(),
                limiter: Default::default(),
            })
        }
    }

    fn write_source(&mut self, mut signal: Option<&mut dyn FnMut() -> f32>) -> Result<()> {
        unsafe {
            let n = self
                .capacity
                .saturating_sub(self.stream.0.GetCurrentPadding()?);
            if n > 0 {
                let ptr = self.writer.GetBuffer(n)?.cast::<Frame>();
                if let Some(next) = signal.as_mut() {
                    for i in 0..n as usize {
                        ptr.add(i).write_unaligned([next(); 2]);
                    }
                    self.writer.ReleaseBuffer(n, 0)?;
                } else {
                    self.writer
                        .ReleaseBuffer(n, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
                }
                self.submitted += u64::from(n);
            }
        }
        Ok(())
    }

    fn fill(
        &mut self,
        index: usize,
        history: &History,
        capture_end: Option<f64>,
        route: &Route,
        master: f32,
        probe: Option<&Probe>,
    ) -> Result<()> {
        let config = &route.config;
        let speaker = &config.speakers[index];
        let pending = unsafe { self.stream.0.GetCurrentPadding()? };
        let frames = self.capacity.saturating_sub(pending);
        if frames == 0 {
            return Ok(());
        }
        // Sample the clock once per actual render packet, not on every
        // unrelated event from the other speaker or the virtual client.
        let lead = self
            .timeline
            .as_ref()
            .and_then(|clock| Some(clock.presentation(self.submitted)? - capture_end?));
        let ready = self
            .clock
            .prepare(history.end, frames as usize, pending as usize, lead);
        self.mix.configure(
            speaker,
            config.crossover_hz,
            super::dsp::delay_frames(config.offset_ms, index),
        );
        let muted = !ready || master == 0. || (speaker.level == 0 && probe.is_none());
        unsafe {
            let ptr = self.writer.GetBuffer(frames)?.cast::<Frame>();
            if muted {
                self.clock.skip(frames);
                self.limiter.mute();
                self.mix.silence();
                self.writer
                    .ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
                self.submitted += u64::from(frames);
                return Ok(());
            }
            for i in 0..frames as usize {
                let at = self.clock.advance();
                let tone = probe.map(|p| p.sample(index, at));
                let frame = self.mix.sample(history, at, speaker, master, tone);
                ptr.add(i).write_unaligned(self.limiter.process(frame));
            }
            self.writer.ReleaseBuffer(frames, 0)?;
            self.submitted += u64::from(frames);
        }
        Ok(())
    }
}

// Send the clicks exactly once, to the system mix. The running tray
// supplies the second copy with the same timing and filters as other audio.
pub(crate) fn play_clicks(config: &super::Config) -> Result<()> {
    let _com = crate::ComApartment::join_mta()?;
    let event = Event(unsafe { CreateEventW(None, false, false, None)? });
    let mut output = Render::open(&render_device(&config.source)?, &event)?;
    let mut cursor = 0;
    let mut check_at = 0;
    let start = Instant::now();
    while cursor < 2700 * MS {
        if cursor >= check_at {
            ensure!(
                super::status(config) == super::Status::Playing,
                "Playback changed. Try again."
            );
            check_at = cursor + 100 * MS;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(4),
            "Speaker clock stopped."
        );
        let first = cursor == 0;
        output.write_source(Some(&mut || {
            let t = cursor;
            cursor += 1;
            click(t)
        }))?;
        if first {
            unsafe {
                output.stream.0.Start()?;
            }
        }
        ensure!(
            unsafe { WaitForSingleObject(event.0, 150) } == WAIT_OBJECT_0,
            "Speaker clock stopped."
        );
    }
    Ok(())
}

fn click(t: usize) -> f32 {
    const SPACING: usize = 650 * MS;
    let Some(t) = t.checked_sub(120 * MS) else {
        return 0.;
    };
    let i = t % SPACING;
    if t >= 4 * SPACING || i >= 12 * MS {
        return 0.;
    }
    let phase = std::f32::consts::TAU * i as f32 / RATE as f32;
    let envelope = (std::f32::consts::PI * i as f32 / (12 * MS) as f32)
        .sin()
        .powi(2);
    0.07 * envelope * ((1100. * phase).sin() + (190. * phase).sin())
}

#[test]
fn four_bounded_clicks_have_a_silent_tail_for_both_outputs() {
    let mut bursts = 0;
    let mut last = 0;
    for frame in 0..2700 * MS {
        let sample = click(frame);
        assert!(sample.abs() <= 0.14);
        if sample.abs() > 0.001 {
            if frame - last > 20 * MS {
                bursts += 1;
            }
            last = frame;
        }
    }
    assert_eq!(bursts, 4);
    assert!(last + 450 * MS < 2700 * MS);
}

// Longer than the maximum 300 ms delay, filter tails and queued buffers.
// Keep capturing the virtual mix, including the first packet after a pause.
const IDLE_FRAMES: usize = RATE;

#[derive(Default)]
struct OutputIdle {
    zeros: usize,
}

impl OutputIdle {
    fn can_skip_dsp(&mut self, frames: usize, peak: f32, probing: bool) -> bool {
        self.zeros = if peak == 0. && !probing {
            self.zeros.saturating_add(frames)
        } else {
            0
        };
        self.zeros >= IDLE_FRAMES
    }
}

#[test]
fn only_skip_sustained_zeros_and_never_skip_probes_or_faint_audio() {
    let mut idle = OutputIdle::default();
    assert!(!idle.can_skip_dsp(IDLE_FRAMES - 1, 0., false));
    assert!(!idle.can_skip_dsp(0, 0., false));
    assert!(idle.can_skip_dsp(1, 0., false));
    assert!(idle.can_skip_dsp(0, 0., false));
    assert!(!idle.can_skip_dsp(1, 1e-8, false));
    assert!(!idle.can_skip_dsp(IDLE_FRAMES - 1, 0., false));
    assert!(idle.can_skip_dsp(480, 0., false));
    assert!(!idle.can_skip_dsp(0, 0., true));
    assert!(!idle.can_skip_dsp(IDLE_FRAMES, 0., true));
}

struct Output {
    render: Render,
    level: Option<super::levels::DeviceLevel>,
}

impl Output {
    fn open(id: &str, event: &Event) -> Result<Self> {
        let mut render = Render::open(&render_device(id)?, event)?;
        render.write_source(None)?;
        Ok(Self {
            render,
            level: None,
        })
    }

    fn start(&self) -> Result<()> {
        unsafe { self.render.stream.0.Start()? };
        Ok(())
    }
}

fn open_missing<T>(
    outputs: &mut [Option<T>; 2],
    available: [bool; 2],
    mut open: impl FnMut(usize) -> Result<T>,
) -> Result<()> {
    let mut failure = None;
    for (i, slot) in outputs.iter_mut().enumerate() {
        if slot.is_none() && available[i] {
            match open(i) {
                Ok(output) => *slot = Some(output),
                Err(error) => failure = Some(error),
            }
        }
    }
    require_output(outputs, failure)
}

fn require_output<T>(outputs: &[Option<T>; 2], failure: Option<anyhow::Error>) -> Result<()> {
    if outputs.iter().all(Option::is_none) {
        return Err(failure.unwrap_or_else(|| anyhow::anyhow!("No available speakers")));
    }
    Ok(())
}

// Never compact the slots. DSP, delay and volume all use the original index.
fn update_outputs<T>(
    outputs: &mut [Option<T>; 2],
    mut update: impl FnMut(usize, &mut T) -> Result<()>,
) -> Result<()> {
    let mut failure = None;
    for (index, slot) in outputs.iter_mut().enumerate() {
        if let Some(output) = slot
            && let Err(error) = update(index, output)
        {
            *slot = None;
            failure = Some(error);
        }
    }
    require_output(outputs, failure)
}

#[test]
fn either_speaker_survives_failure_and_rejoin_without_reset() -> Result<()> {
    for lost in 0..2 {
        let live = 1 - lost;
        let mut outputs = [Some(10), Some(20)];
        update_outputs(&mut outputs, |i, count| {
            ensure!(i != lost, "device invalidated");
            *count += 1;
            Ok(())
        })?;
        assert_eq!(outputs[lost], None);
        let mut available = [true; 2];
        available[lost] = false;
        open_missing(&mut outputs, available, |_| panic!("unexpected open"))?;
        open_missing(&mut outputs, [true; 2], |i| {
            assert_eq!(i, lost);
            anyhow::bail!("device still busy")
        })?;
        update_outputs(&mut outputs, |i, count| {
            assert_eq!(i, live);
            *count += 1;
            Ok(())
        })?;
        open_missing(&mut outputs, [true; 2], |i| {
            assert_eq!(i, lost);
            Ok(0)
        })?;
        assert_eq!(outputs[live], Some([12, 22][live]));
        assert_eq!(outputs[lost], Some(0));
    }
    Ok(())
}

#[test]
fn one_speaker_can_start_but_losing_the_last_one_fails() -> Result<()> {
    let mut outputs = [None, None];
    assert!(open_missing(&mut outputs, [false; 2], Ok).is_err());
    open_missing(&mut outputs, [false, true], Ok)?;
    assert_eq!(outputs, [None, Some(1)]);
    assert!(update_outputs(&mut outputs, |_, _| anyhow::bail!("lost")).is_err());
    assert_eq!(outputs, [None, None]);
    Ok(())
}

pub(super) struct Graph {
    // Drop temporary test levels first, then restore pre-pair volumes.
    levels: Option<(super::levels::TestLevels, Instant)>,
    input: Capture,
    // Keep the Windows mix clock ticking even between tracks.
    keep_alive: Render,
    outputs: [Option<Output>; 2],
    event: Event,
    history: History,
    last_packet: Instant,
    quiet_frames: usize,
    idle: OutputIdle,
    probe: Option<Probe>,
    completed: bool,
    _priority: AudioPriority,
    _com: crate::ComApartment,
}

impl Graph {
    // Prove the bus clock and available render clients are alive before changing
    // any Windows defaults. Discard any frames captured during the check.
    pub fn prime(&mut self, route: &Route) -> Result<()> {
        let mut silent = route.clone();
        silent.master = 0.;
        let before = self.history.end;
        let start = Instant::now();
        while self.history.end - before < 60 * MS {
            ensure!(
                start.elapsed() < Duration::from_millis(600),
                "Software audio clock stalled"
            );
            self.pump(&silent)?;
        }
        self.history = History::new();
        for output in self.outputs.iter_mut().flatten() {
            let out = &mut output.render;
            out.clock = Clock::default();
            out.mix = Mix::default();
        }
        Ok(())
    }

    pub fn open(route: &Route) -> Result<Self> {
        let com = crate::ComApartment::join_mta()?;
        let config = &route.config;
        ensure!(config.valid(), "invalid speaker pair");
        let event = Event(unsafe { CreateEventW(None, false, false, None)? });
        let source = render_device(&config.source)?;
        ensure!(
            !config.contains(&config.source),
            "Cannot render into the mix source"
        );
        let mut keep_alive = Render::open(&source, &event)?;
        let available = super::bridge::check(config)?;
        let mut outputs = [None, None];
        open_missing(&mut outputs, available, |i| {
            Output::open(&config.speakers[i].id, &event)
        })?;
        let input = Capture::open(&source, true).context("open system mix")?;
        keep_alive.write_source(None)?;
        let priority =
            AudioPriority(unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut 0).ok() });
        update_outputs(&mut outputs, |_, output| output.start())?;
        unsafe { keep_alive.stream.0.Start()? };
        Ok(Self {
            levels: None,
            input,
            keep_alive,
            outputs,
            event,
            history: History::new(),
            last_packet: Instant::now(),
            quiet_frames: 0,
            idle: OutputIdle::default(),
            probe: None,
            completed: false,
            _priority: priority,
            _com: com,
        })
    }

    pub fn bind_levels(&mut self, config: &super::Config) -> Result<()> {
        update_outputs(&mut self.outputs, |i, output| {
            output.level = Some(super::levels::DeviceLevel::bind(config, i)?);
            Ok(())
        })
    }

    pub fn complete(&self) -> bool {
        self.outputs.iter().all(Option::is_some)
    }

    pub fn reconnect(&mut self, config: &super::Config, devices: &[crate::AudioDevice]) {
        let available = super::bridge::available(config, devices);
        // The live output stays bound even if the returning driver is still busy.
        let _ = open_missing(&mut self.outputs, available, |i| {
            let mut output = Output::open(&config.speakers[i].id, &self.event)?;
            output.start()?;
            output.level = Some(super::levels::DeviceLevel::bind(config, i)?);
            Ok(output)
        });
    }

    pub fn probe(&mut self, config: &super::Config) -> Result<()> {
        ensure!(self.complete(), "Calibration requires both speakers");
        ensure!(self.levels.is_none(), "Calibration already running");
        // Check again on the rendering thread before touching physical
        // volumes. New playback can start while the microphone opens.
        ensure!(
            self.quiet_frames >= super::levels::DRAIN_FRAMES
                && self.last_packet.elapsed() < Duration::from_millis(100),
            "Playback resumed before calibration"
        );
        self.levels = Some((super::levels::TestLevels::raise(config)?, Instant::now()));
        self.completed = false;
        self.probe = Some(Probe::new(self.history.end, config.offset_ms));
        Ok(())
    }

    pub fn probing(&self) -> bool {
        self.probe.is_some()
    }

    pub fn probe_completed(&self) -> bool {
        self.completed
    }

    pub fn pump(&mut self, route: &Route) -> Result<()> {
        ensure!(
            unsafe { WaitForSingleObject(self.event.0, 100) } == WAIT_OBJECT_0,
            "output clock stalled"
        );
        self.keep_alive.write_source(None)?;
        let before = self.history.end;
        let mut peak = 0.0_f32;
        let gap = self.input.drain(|frame| {
            peak = peak.max(frame[0].abs()).max(frame[1].abs());
            self.history.push(frame);
        })?;
        if gap || peak >= super::levels::QUIET {
            self.quiet_frames = 0;
        } else {
            self.quiet_frames = self.quiet_frames.saturating_add(self.history.end - before);
        }
        // New playback mid-test: release the physical levels immediately.
        if self
            .levels
            .as_ref()
            .is_some_and(|(levels, _)| gap || peak >= super::levels::QUIET || levels.interrupted())
        {
            self.levels = None;
            self.probe = None;
            return Ok(());
        }
        // The last sweep ends at 2.45s plus up to 300 ms of correction. Restore while the mixer is still
        // emitting silence, before releasing the regular playback path.
        if self
            .levels
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= Duration::from_millis(2900))
            || route.master == 0.
        {
            self.levels = None;
        }
        if before != self.history.end {
            self.last_packet = Instant::now();
        }
        ensure!(
            self.last_packet.elapsed() < Duration::from_secs(1),
            "no loopback packets"
        );
        if self
            .probe
            .as_ref()
            .is_some_and(|p| p.finished(self.history.end))
        {
            self.levels = None;
            self.probe = None;
            self.completed = true;
            return Ok(());
        }
        // Keep both device clocks running. QUIET is for calibration only.
        // A probe generates its own signal after capture.
        let idle = self
            .idle
            .can_skip_dsp(self.history.end - before, peak, self.probe.is_some());
        update_outputs(&mut self.outputs, |i, output| {
            if self.probe.is_none()
                && let Some(level) = &mut output.level
            {
                level.apply(route.config.speakers[i].level)?;
            }
            output.render.fill(
                i,
                &self.history,
                self.input.end_time.get(),
                route,
                if idle { 0. } else { route.master },
                self.probe.as_ref(),
            )
        })?;
        if !self.complete() && self.probing() {
            self.levels = None;
            self.probe = None;
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires an idle virtual output and two speakers in SILENCE_TEST_OUTPUTS"]
fn silent_pair_clock() -> Result<()> {
    let _com = crate::ComApartment::join_mta()?;
    let mut config = super::Config::default();
    let devices = crate::render_devices()?;
    let names = std::env::var("SILENCE_TEST_OUTPUTS")?;
    let ids = names
        .split(',')
        .map(|name| {
            devices
                .iter()
                .find(|d| d.name.contains(name) || d.system_name.contains(name))
                .map(|d| d.id.clone())
                .context("missing endpoint")
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(ids.len() == 3, "expected three endpoints");
    config.source = ids[0].clone();
    config.speakers[0].id = ids[1].clone();
    config.speakers[1].id = ids[2].clone();
    config.enabled = true;
    config.managed = true;
    ensure!(!super::bridge::mixer_running(), "Mixer is running");
    let route = Route {
        config,
        current: String::new(),
        master: 0.,
    };
    let mut graph = Graph::open(&route)?;
    graph.prime(&route)?;
    // Feed a low-level marker only to the virtual device. Both physical
    // renderers stay at zero gain. Verify samples as well as the bus clock.
    let source = render_device(&route.config.source)?;
    let mut marker = Render::open(&source, &graph.event)?;
    let mut n = 0usize;
    let mut signal = || {
        n += 1;
        if n < RATE / 3 {
            0.002 * (std::f32::consts::TAU * 997. * n as f32 / RATE as f32).sin()
        } else {
            0.
        }
    };
    marker.write_source(Some(&mut signal))?;
    unsafe {
        marker.stream.0.Start()?;
    }
    let before = graph.history.end;
    let start = Instant::now();
    let mut projection = [0f64; 2];
    while start.elapsed() < Duration::from_millis(1300) {
        marker.write_source(Some(&mut signal))?;
        let from = graph.history.end;
        graph.pump(&route)?;
        for i in from..graph.history.end {
            let x = graph.history.read((i - 1) as f64)[0] as f64;
            let (sin, cos) =
                (std::f64::consts::TAU * 997. * (i - before) as f64 / RATE as f64).sin_cos();
            projection[0] += x * sin;
            projection[1] += x * cos;
        }
    }
    let amplitude = projection[0].hypot(projection[1]) * 6. / RATE as f64;
    eprintln!(
        "Virtual endpoint marker amplitude {amplitude:.6}, captured {} frames",
        graph.history.end - before
    );
    ensure!(amplitude > 0.00001, "No marker in virtual loopback");
    ensure!(
        graph.history.end > before + RATE,
        "Insufficient loopback frames"
    );
    Ok(())
}

#[test]
#[ignore = "read-only timing check, silent render clients on current pair"]
fn alignment_after_render_stall() -> Result<()> {
    let _com = crate::ComApartment::join_mta()?;
    let config = crate::load_config()?.volume.dual;
    let route = Route {
        config,
        current: String::new(),
        master: 0.,
    };
    let mut graph = Graph::open(&route)?;
    graph.prime(&route)?;
    for stall in [0, 37, 45, 53, 65] {
        std::thread::sleep(Duration::from_millis(stall));
        let start = Instant::now();
        let mut skew = Vec::new();
        while start.elapsed() < Duration::from_millis(350) {
            graph.pump(&route)?;
            if start.elapsed() < Duration::from_millis(100) {
                continue;
            }
            let [a, b] = graph.outputs.each_ref().map(|out| {
                let out = &out.as_ref()?.render;
                out.timeline
                    .as_ref()?
                    .presentation(out.submitted)
                    .map(|next| next - out.clock.position)
            });
            if let (Some(a), Some(b)) = (a, b) {
                skew.push((b - a) / MS as f64);
            }
        }
        ensure!(skew.len() > 10, "Clock stalled");
        skew.sort_by(f64::total_cmp);
        let median = skew[skew.len() / 2];
        eprintln!("Stall {stall} ms: relative timing error {median:.2} ms");
        ensure!(
            median.abs() < 2.0,
            "Output timing unstable after {stall} ms stall"
        );
    }
    Ok(())
}

#[test]
#[ignore = "read-only timing check, silent render clients on current pair"]
fn restart_alignment() -> Result<()> {
    let _com = crate::ComApartment::join_mta()?;
    let config = crate::load_config()?.volume.dual;
    let route = Route {
        config,
        current: String::new(),
        master: 0.,
    };
    // No Windows default/volume changes, no test signal or microphone.
    for attempt in 0..6 {
        let mut graph = Graph::open(&route)?;
        graph.prime(&route)?;
        let start = Instant::now();
        let mut skew = Vec::new();
        let mut observed = [Vec::new(), Vec::new()];
        let mut previous = [0; 2];
        while start.elapsed() < Duration::from_millis(750) {
            graph.pump(&route)?;
            let Some(captured) = graph.input.end_time.get() else {
                continue;
            };
            let mut origins = [0.; 2];
            for (i, out) in graph.outputs.iter().enumerate() {
                let out = &out.as_ref().context("Missing speaker")?.render;
                let next = out
                    .timeline
                    .as_ref()
                    .and_then(|c| c.presentation(out.submitted))
                    .context("No clock position")?;
                if previous[i] != out.submitted {
                    observed[i].push((next - captured - 480.) / MS as f64);
                    previous[i] = out.submitted;
                }
                origins[i] = next - out.clock.position;
            }
            if start.elapsed() > Duration::from_millis(80) {
                skew.push((origins[1] - origins[0]) / MS as f64);
            }
        }
        ensure!(skew.len() > 10, "Clock stalled");
        skew.sort_by(f64::total_cmp);
        let median = skew[skew.len() / 2];
        for v in &mut observed {
            v.sort_by(f64::total_cmp);
        }
        eprintln!(
            "Start {attempt}: relative timing error {:.2} ms (p10 {:.2}, p90 {:.2}), presentation leads {:?}",
            median,
            skew[skew.len() / 10],
            skew[skew.len() * 9 / 10],
            observed.each_ref().map(|v| [
                v[0].round(),
                v[v.len() / 2].round(),
                v[v.len() - 1].round()
            ])
        );
        ensure!(median.abs() < 2.0, "Output timing unstable");
    }
    Ok(())
}
