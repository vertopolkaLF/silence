use super::{
    Config, Status,
    dsp::{MS, RATE},
    status,
    wasapi::Capture,
};
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};

const GAP: usize = 750 * MS;
const LENGTH: usize = 50 * MS;
const LEAD: usize = 150 * MS;
const STRIDE: usize = 3; // correlate at 16 kHz

fn chirp(output: usize, i: usize) -> f32 {
    let t = i as f32 / RATE as f32;
    let x = i as f32 / LENGTH as f32;
    let hz = if output == 0 {
        420. + 1650. * x
    } else {
        3720. - 1650. * x
    };
    let envelope = (std::f32::consts::PI * x).sin().powi(2);
    0.08 * envelope * (std::f32::consts::TAU * hz * t).sin()
}

pub(super) struct Probe {
    start: usize,
    offset_ms: i16,
}
impl Probe {
    pub fn new(start: usize, offset_ms: i16) -> Self {
        Self { start, offset_ms }
    }

    pub fn sample(&self, output: usize, at: f64) -> f32 {
        let at = at - super::dsp::delay_frames(self.offset_ms, output) as f64;
        let Some(elapsed) = (at as usize).checked_sub(self.start) else {
            return 0.;
        };
        if elapsed >= GAP * 4 {
            return 0.;
        }
        let i = (elapsed % GAP).wrapping_sub(LEAD);
        if (elapsed / GAP) % 2 == output && i < LENGTH {
            chirp(output, i)
        } else {
            0.
        }
    }

    pub fn finished(&self, end: usize) -> bool {
        end > self.start + 4 * GAP + 100 * MS
    }
}

/// Locate each sweep independently. Only the difference matters: capture
/// latency and the time spent dispatching the request cancel out.
fn arrival(window: &[f32], output: usize) -> Result<usize> {
    let tone: Vec<_> = (0..LENGTH)
        .step_by(STRIDE)
        .map(|i| chirp(output, i))
        .collect();
    let energy: f32 = tone.iter().map(|x| x * x).sum();
    let mut best = (0., 0);
    for (at, samples) in window.windows(tone.len()).enumerate() {
        let (mut dot, mut power) = (0., 0.);
        for (a, b) in samples.iter().zip(&tone) {
            dot += a * b;
            power += a * a;
        }
        if power < 1e-6 {
            continue;
        }
        let score = dot.abs() / (power * energy).sqrt();
        if score > best.0 {
            best = (score, at);
        }
    }
    ensure!(
        best.0 > 0.28,
        "Could not hear both speakers clearly. Check levels and try again."
    );
    Ok(best.1 * STRIDE)
}

pub(super) fn estimate(recording: &[f32]) -> Result<i16> {
    let mut arrivals = [0i32; 4];
    for (n, t) in arrivals.iter_mut().enumerate() {
        let block = recording
            .get(n * GAP..(n + 1) * GAP)
            .context("Incomplete microphone recording.")?;
        let samples: Vec<_> = block.iter().step_by(STRIDE).copied().collect();
        *t = arrival(&samples, n % 2)? as i32;
    }
    let [a, b, c, d] = arrivals;
    ensure!(
        (a - c)
            .abs()
            .max((b - d).abs())
            .max(((a - b) - (c - d)).abs())
            <= 3 * MS as i32,
        "Measurements disagree. Move the mic away from reflections and retry."
    );
    let ms = ((a - b + c - d) as f32 / (2 * MS) as f32).round() as i16;
    ensure!(ms.abs() <= 300, "Delay exceeds 300 ms.");
    Ok(ms)
}

pub(super) fn open_mic(config: &Config) -> Result<Capture> {
    let mic = (!config.mic.is_empty()).then_some(config.mic.as_str());
    let device = unsafe { crate::capture_device(&crate::audio_device_enumerator()?, mic)? };
    ensure!(
        !crate::mic_mute_state(mic)?,
        "Unmute the measurement microphone first."
    );
    let input = Capture::open(&device, false).context("Cannot open the microphone.")?;
    std::thread::sleep(Duration::from_millis(35));
    input.drain(|_| {})?;
    Ok(input)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Pass {
    pub offset: i16,
}

impl Pass {
    fn action(self) -> isize {
        1000 + self.offset as isize
    }

    pub fn decode(action: isize) -> Option<Self> {
        (700..=1300).contains(&action).then(|| Self {
            offset: (action - 1000) as i16,
        })
    }
}

#[derive(Debug)]
pub(crate) struct Measurement {
    pub pair: Config,
    pub before: i16,
    pub residual: i16,
}

fn run_pass(live: &Config, pass: Pass, progress: &flume::Sender<&'static str>) -> Result<i16> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while status(live) != Status::Playing {
        ensure!(
            Instant::now() < deadline,
            "Could not connect both speakers."
        );
        std::thread::sleep(Duration::from_millis(60));
    }
    super::levels::wait_for_quiet(live, progress)?;
    ensure!(
        !progress.is_disconnected() && status(live) == Status::Playing,
        "Playback changed. Calibrate again."
    );
    let step = if pass.offset == 0 {
        "Measuring the gap between speakers."
    } else {
        "Checking the gap after correction."
    };
    ensure!(progress.send(step).is_ok(), "Calibration cancelled.");
    let input = open_mic(live)?;
    let key = live.key();
    ensure!(
        super::query(key, pass.action()) == Some(5),
        "Could not start calibration. Restart the silence! tray app."
    );
    let start = Instant::now();
    let poll = || super::query(key, super::POLL);
    loop {
        match poll() {
            Some(super::LISTENING) => break,
            Some(super::QUEUED) if start.elapsed() < Duration::from_secs(2) => {
                input.drain(|_| {})?;
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => anyhow::bail!("Calibration interrupted. Pause playback and try again."),
        }
    }
    input.drain(|_| {})?;
    let mut recording = Vec::with_capacity(4 * GAP + RATE);
    let start = Instant::now();
    while recording.len() < 4 * GAP {
        ensure!(
            start.elapsed() < Duration::from_secs(4),
            "No microphone signal."
        );
        std::thread::sleep(Duration::from_millis(5));
        let gap = input.drain(|[l, r]| recording.push((l + r) * 0.5))?;
        ensure!(!gap, "Microphone audio dropped out. Try again.");
    }
    drop(input);
    loop {
        match poll() {
            Some(super::FINISHED) => break,
            Some(super::LISTENING) if start.elapsed() < Duration::from_secs(4) => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => anyhow::bail!("Calibration interrupted. Pause playback and try again."),
        }
    }
    estimate(&recording)
}

const TOLERANCE: i16 = 3;

fn calibrate(pair: &Config, mut run: impl FnMut(Pass) -> Result<i16>) -> Result<Measurement> {
    ensure!(
        pair.managed && !pair.contains(&pair.source),
        "Connect a virtual output first."
    );
    let initial = run(Pass::default())?;
    let mut result = Measurement {
        pair: pair.with_delay(0),
        before: initial,
        residual: initial,
    };
    if initial.abs() > TOLERANCE {
        let residual = run(Pass { offset: initial })?;
        if residual.abs() < initial.abs() {
            result.pair.offset_ms = initial;
            result.residual = residual;
        }
    }
    Ok(result)
}

pub(crate) fn measure(
    config: Config,
    progress: flume::Sender<&'static str>,
) -> Result<Measurement> {
    ensure!(
        config.enabled && config.valid(),
        "Select two separate outputs."
    );
    let _com = crate::ComApartment::join_mta()?;
    calibrate(&config, |pass| {
        ensure!(
            progress.send("Waiting for quiet.").is_ok(),
            "Calibration cancelled."
        );
        run_pass(&config, pass, &progress)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> Config {
        let mut live = Config::default();
        live.enable(true, "Realtek".into());
        live.select_speaker(1, "GS517".into());
        live.bind_source("VAIO".into());
        live.managed = true;
        live
    }

    #[test]
    fn verifies_both_directions_using_one_virtual_source() {
        let mut live = pair();
        live.offset_ms = 84;
        for (initial, verified, expected) in [(-23, 1, -23), (77, -2, 77), (18, 24, 0), (3, 0, 0)] {
            let result = calibrate(&live, |pass| {
                assert_eq!(Pass::decode(pass.action()), Some(pass));
                if pass.offset == 0 {
                    Ok(initial)
                } else {
                    assert_eq!(pass.offset, initial);
                    Ok(verified)
                }
            })
            .unwrap();
            assert_eq!(result.pair.source, "VAIO");
            assert_eq!(result.pair.offset_ms, expected);
            assert_eq!(
                result.residual,
                if expected == 0 { initial } else { verified }
            );
            assert_eq!(live.offset_ms, 84);
        }
        assert!(Pass::decode(699).is_none());
        assert!(Pass::decode(1700).is_none());
    }

    #[test]
    fn failed_verification_never_saves_a_prediction() {
        let result = calibrate(&pair(), |pass| {
            ensure!(pass.offset == 0, "lost mic");
            Ok(-77)
        });
        assert_eq!(result.unwrap_err().to_string(), "lost mic");
    }

    #[test]
    fn verification_moves_only_the_requested_sweep() {
        for offset in [-300, 37] {
            let probe = Probe::new(0, offset);
            let mut input = vec![0.; 4 * GAP];
            for (t, sample) in input.iter_mut().enumerate() {
                *sample = probe.sample((t / GAP) % 2, t as f64);
            }
            assert_eq!(estimate(&input).unwrap(), -offset);
        }
    }

    fn room(delays: [usize; 4]) -> Vec<f32> {
        let mut data = vec![0.; 4 * GAP];
        let probe = Probe::new(0, 0);
        for (n, delay) in delays.into_iter().enumerate() {
            for i in 0..LENGTH {
                let at = n * GAP + LEAD + delay * MS + i;
                let time = (n * GAP + LEAD + i) as f64;
                let sample = probe.sample(n % 2, time) * if n % 2 == 0 { 0.2 } else { -0.08 };
                assert_eq!(probe.sample(1 - n % 2, time), 0.);
                data[at] += sample;
                data[at + 6 * MS] += 0.35 * sample;
            }
        }
        for (i, x) in data.iter_mut().enumerate() {
            *x += 0.002 * (i as f32 * 0.17).sin();
        }
        data
    }

    #[test]
    fn delays_the_earlier_output_in_either_direction() {
        assert_eq!(estimate(&room([53, 90, 53, 90])).unwrap(), -37);
        assert_eq!(estimate(&room([140, 64, 140, 64])).unwrap(), 76);
    }

    #[test]
    fn rejects_silence_and_inconsistent_peaks() {
        assert!(estimate(&vec![0.; 4 * GAP]).is_err());
        assert!(estimate(&room([45, 73, 44, 130])).is_err());
    }
}
