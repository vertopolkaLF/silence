use super::{Band, Speaker};

pub(super) type Frame = [f32; 2];
pub(super) const RATE: usize = 48_000;
pub(super) const MS: usize = RATE / 1000;
// 30 ms render queue plus room for a VAIO burst and scheduling jitter.
pub(super) const OUTPUT_LATENCY: usize = 65 * MS;
// Timestamped playback includes the engine and hardware queues, which
// the padding-only fallback cannot see.
const PRESENTATION_DELAY: f64 = (90 * MS) as f64;

fn read_target(end: usize, pending: usize, presentation_lead: Option<f64>) -> f64 {
    let fallback = (end + pending - OUTPUT_LATENCY) as f64;
    // The presentation time already includes pending audio. A full queue
    // only needs a small refill. Counting the queue twice rejected valid
    // timestamps on alternate VAIO packets and biased the two clocks.
    // Reserve the unfilled part of the 30 ms buffer plus 5 ms of margin.
    let refill = (30 * MS).saturating_sub(pending);
    let latest = PRESENTATION_DELAY - (refill + 5 * MS) as f64;
    match presentation_lead {
        Some(lead) if (0.0..=latest).contains(&lead) => end as f64 + lead - PRESENTATION_DELAY,
        _ => fallback,
    }
}

// Keep enough samples for the maximum per-output delay and drift correction.
const SIZE: usize = 65536;

pub(super) fn delay_frames(offset: i16, output: usize) -> usize {
    let signed = if output == 0 { -offset } else { offset };
    signed.max(0) as usize * MS
}

pub(super) struct History {
    samples: Vec<Frame>,
    pub end: usize,
}

impl History {
    pub fn new() -> Self {
        Self {
            samples: vec![[0.; 2]; SIZE],
            end: SIZE,
        }
    }

    pub fn push(&mut self, sample: Frame) {
        self.samples[self.end % SIZE] = sample;
        self.end += 1;
    }

    pub(super) fn read(&self, at: f64) -> Frame {
        let i = at as usize;
        if i + 1 >= self.end || i < self.end - SIZE {
            return [0.; 2];
        }
        let a = self.samples[i % SIZE];
        let b = self.samples[(i + 1) % SIZE];
        let t = at.fract() as f32;
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }
}

/// Correct slow clock drift with a fractional read head. Filter out the
/// packet-size jumps in WASAPI padding instead of chasing them with pitch.
#[derive(Default)]
pub(super) struct Clock {
    pub position: f64,
    error: f64,
    step: f64,
    buffered: bool,
    settling: usize,
}

impl Clock {
    /// A drained renderer can lose whole packets independently of its peer.
    /// Its first timestamps still describe playback before the underrun.
    /// Send silence for the refill and one more queue, then acquire the
    /// new presentation time instead of spending seconds slewing to it.
    pub fn prepare(
        &mut self,
        end: usize,
        frames: usize,
        pending: usize,
        lead: Option<f64>,
    ) -> bool {
        if pending == 0 && self.buffered {
            self.settling = frames * 2;
        }
        self.buffered = pending != 0;
        if self.settling > 0 {
            self.settling = self.settling.saturating_sub(frames);
            self.step = 0.;
            return false;
        }
        self.align(end, frames, read_target(end, pending, lead));
        true
    }

    fn align(&mut self, end: usize, frames: usize, target: f64) {
        let delta = target - self.position;
        // VAIO can deliver 20 ms bursts while USB consumes 10 ms packets.
        // A change in observed queue depth is not a seek. Only re-prime
        // after startup, an actual starvation or a prolonged stall.
        let last_read = self.position + frames as f64 * 1.002 + 1.;
        if self.step == 0. || last_read >= end as f64 || delta > (100 * MS) as f64 {
            self.position = target;
            self.error = 0.;
        } else {
            self.error += 0.015 * (delta - self.error);
        }
        self.step = 1. + (self.error / RATE as f64).clamp(-0.002, 0.002);
    }

    pub fn skip(&mut self, frames: u32) {
        self.position += self.step * f64::from(frames);
    }

    pub fn advance(&mut self) -> f64 {
        let pos = self.position;
        self.position += self.step;
        pos
    }
}

// Stereo peak control after crossover and Windows master gain. Hold each
// peak's required reduction for the full lookahead. The moving average
// can then ramp down before the peak without ever exceeding its limit.
const LOOKAHEAD: usize = 2 * MS;
const CEILING: f32 = 0.94;

pub(super) struct Limiter {
    frames: [Frame; LOOKAHEAD],
    gains: [f32; LOOKAHEAD],
    cursor: usize,
    sum: f64,
    gain: f32,
    current_min: f32,
    previous_min: f32,
    active: bool,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            frames: [[0.; 2]; LOOKAHEAD],
            gains: [1.; LOOKAHEAD],
            cursor: 0,
            sum: LOOKAHEAD as f64,
            gain: 1.,
            current_min: 1.,
            previous_min: 1.,
            active: false,
        }
    }
}

impl Limiter {
    pub fn mute(&mut self) {
        if self.active {
            *self = Self::default();
        }
    }

    #[inline]
    pub fn process(&mut self, frame: Frame) -> Frame {
        self.active = true;
        let frame = frame.map(|x| if x.is_finite() { x } else { 0. });
        let peak = frame[0].abs().max(frame[1].abs());
        let i = self.cursor;
        let delayed = std::mem::replace(&mut self.frames[i], frame);
        self.cursor = (i + 1) % LOOKAHEAD;
        // A unity window needs only the delay line. Do not bypass the
        // lookahead itself, or an onset would jump by two milliseconds.
        if peak <= CEILING && self.sum == LOOKAHEAD as f64 {
            return delayed;
        }
        let target = if peak > CEILING { CEILING / peak } else { 1. };
        // Keep two adjacent block minima so a second, slightly lower
        // peak is still protected when the first peak leaves the window.
        if i == 0 {
            self.previous_min = self.current_min;
            self.current_min = 1.;
        }
        self.current_min = self.current_min.min(target);
        let required = self.previous_min.min(self.current_min);
        let released = self.gain + (1. - self.gain) / (80 * MS) as f32;
        // f32 release eventually rounds back to itself just shy of unity.
        self.gain = required.min(if released == self.gain { 1. } else { released });
        self.sum += f64::from(self.gain) - f64::from(self.gains[i]);
        self.gains[i] = self.gain;
        let gain = (self.sum / LOOKAHEAD as f64) as f32;
        delayed.map(|x| x * gain)
    }
}

// Fourth-order Linkwitz-Riley: two identical Butterworth sections. Low and
// high outputs are in phase and each is -6 dB at the crossover.
#[derive(Default, Clone, Copy)]
struct Section {
    z1: Frame,
    z2: Frame,
}

#[derive(Default)]
pub(super) struct Mix {
    sections: [Section; 2],
    filter: Option<(Band, u16)>,
    coefficients: [f32; 5],
    gain: f32,
    delay: usize,
    previous: usize,
    fade: usize,
}

impl Mix {
    pub fn silence(&mut self) {
        self.gain = 0.;
        self.fade = 0;
        self.sections = Default::default();
    }

    pub fn configure(&mut self, speaker: &Speaker, hz: u16, delay: usize) {
        if self.delay != delay {
            self.previous = self.delay;
            self.delay = delay;
            self.fade = 5 * MS;
        }
        if self.filter == Some((speaker.band, hz)) {
            // At packet boundaries, stop a decayed tail from lingering in
            // subnormal arithmetic even if the other channel is still playing.
            if speaker.band != Band::Full {
                for c in 0..2 {
                    if self
                        .sections
                        .iter()
                        .all(|s| s.z1[c].abs() < 1e-30 && s.z2[c].abs() < 1e-30)
                    {
                        for s in &mut self.sections {
                            s.z1[c] = 0.;
                            s.z2[c] = 0.;
                        }
                    }
                }
            }
            return;
        }
        self.filter = Some((speaker.band, hz));
        self.sections = Default::default();
        let k = (std::f32::consts::PI * hz as f32 / RATE as f32).tan();
        let q = std::f32::consts::SQRT_2 * k;
        let n = 1. / (1. + q + k * k);
        let low = speaker.band == Band::Bass;
        let b = if low { k * k * n } else { n };
        self.coefficients = [
            b,
            if low { 2. * b } else { -2. * b },
            b,
            2. * (k * k - 1.) * n,
            (1. - q + k * k) * n,
        ];
    }

    pub fn sample(
        &mut self,
        history: &History,
        at: f64,
        speaker: &Speaker,
        master: f32,
        probe: Option<f32>,
    ) -> Frame {
        let mut frame = history.read(at - self.delay as f64);
        if self.fade != 0 {
            let old = history.read(at - self.previous as f64);
            let t = self.fade as f32 / (5 * MS) as f32;
            for c in 0..2 {
                frame[c] += (old[c] - frame[c]) * t;
            }
            self.fade -= 1;
        }
        if speaker.mono {
            frame = [(frame[0] + frame[1]) * 0.5; 2];
        }
        if speaker.band != Band::Full {
            let [b0, b1, b2, a1, a2] = self.coefficients;
            for stage in &mut self.sections {
                for (c, x) in frame.iter_mut().enumerate() {
                    let y = b0 * *x + stage.z1[c];
                    stage.z1[c] = b1 * *x - a1 * y + stage.z2[c];
                    stage.z2[c] = b2 * *x - a2 * y;
                    *x = y;
                }
            }
        }
        // Probes deliberately bypass the old delay and band split. Both
        // speakers must reproduce the same broadband reference.
        if let Some(tone) = probe {
            self.gain = 0.;
            return [if master > 0. {
                tone.clamp(-0.08, 0.08)
            } else {
                0.
            }; 2];
        }
        // The speaker level is applied once, at the physical Windows
        // endpoint. Only the virtual device's master belongs in the mix.
        let target = master;
        self.gain = if target == 0. {
            0.
        } else {
            self.gain + (target - self.gain) * 0.01
        };
        frame.map(|x| x * self.gain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_controls_crossover_overshoot_without_cutting_the_waveform() {
        let mut mix = Mix::default();
        let mut history = History::new();
        let mut limiter = Limiter::default();
        let s = Speaker {
            band: Band::High,
            ..Default::default()
        };
        mix.configure(&s, 120, 0);
        let mut peak = 0f32;
        let mut previous = 1.;
        let mut raw = Vec::new();
        for i in 0..RATE {
            let sample =
                0.96 * (2.7 * (i as f32 * std::f32::consts::TAU * 300. / RATE as f32).sin()).tanh();
            history.push([sample, sample * 0.5]);
            let input = mix.sample(&history, (history.end - 2) as f64, &s, 1., None);
            raw.push(input[0]);
            peak = peak.max(input[0].abs());
            let [l, r] = limiter.process(input);
            assert!(l.abs() <= CEILING + 0.00001);
            assert!((r - l * 0.5).abs() < 0.00001);
            if i >= LOOKAHEAD && raw[i - LOOKAHEAD].abs() > 0.001 {
                let gain = l / raw[i - LOOKAHEAD];
                assert!((gain - previous).abs() < 0.012);
                previous = gain;
            }
        }
        assert!(peak > 1.3);
    }

    #[test]
    fn limiter_preserves_quiet_audio_and_flushes_on_mute() {
        let mut limiter = Limiter::default();
        for i in 0..500 {
            let frame = limiter.process([0.4, -0.1]);
            assert_eq!(frame, if i < LOOKAHEAD { [0.; 2] } else { [0.4, -0.1] });
        }
        limiter.mute();
        for _ in 0..LOOKAHEAD {
            assert_eq!(limiter.process([0.; 2]), [0.; 2]);
        }
    }

    #[test]
    fn limiter_round_trip_through_overload_preserves_latency() {
        let mut limiter = Limiter::default();
        for i in 0..RATE {
            let input = match i {
                400 | 401 | 496 => [1.5, -1.25],
                497 => [f32::NAN, f32::INFINITY],
                _ => [0.01, -0.02],
            };
            let output = limiter.process(input);
            assert!(output.iter().all(|x| x.abs() <= CEILING + 1e-5));
            if matches!(i, 496 | 497 | 592) {
                assert!(output[0] > 0.5);
            } else if i == 593 {
                assert_eq!(output, [0.; 2]);
            } else if i >= LOOKAHEAD {
                assert!(output[0] > 0. && output[0] <= 0.01);
            }
        }
        assert_eq!(limiter.sum, LOOKAHEAD as f64);
        assert_eq!(limiter.process([0.; 2]), [0.01, -0.02]);
    }

    #[test]
    fn muted_packet_advances_the_same_clock_as_audible_frames() {
        let mut clock = Clock {
            position: 230.,
            step: 1.001,
            ..Default::default()
        };
        let mut other = Clock {
            position: clock.position,
            step: clock.step,
            ..Default::default()
        };
        clock.skip(480);
        for _ in 0..480 {
            other.advance();
        }
        assert!((clock.position - other.position).abs() < 1e-9);
    }

    #[test]
    fn endpoint_volume_is_not_multiplied_into_master_and_mute_is_immediate() {
        let mut h = History::new();
        let mut mix = Mix::default();
        for _ in 0..2000 {
            h.push([1., 0.]);
        }
        let at = (h.end - 2) as f64;
        for level in [100, 50, 10, 0] {
            let mut s = Speaker {
                level,
                ..Default::default()
            };
            for _ in 0..2000 {
                mix.sample(&h, at, &s, 0.5, None);
            }
            let [l, r] = mix.sample(&h, at, &s, 0.5, None);
            assert!((l - 0.5).abs() < 1e-5);
            assert_eq!(r, 0.);
            s.mono = true;
            let mono = mix.sample(&h, at, &s, 0.5, None);
            assert_eq!(mono[0], mono[1]);
            assert_eq!(mix.sample(&h, at, &s, 0., None), [0.; 2]);
        }
    }

    #[test]
    fn impulse_is_delayed_across_ring_wrap_and_probe_bypasses_delay() {
        let mut h = History::new();
        let mut mix = Mix::default();
        let speaker = Speaker::default();
        let delay = 300 * MS;
        mix.configure(&speaker, 120, delay);
        for i in 0..SIZE + delay {
            h.push([if i == SIZE - 10 { 1. } else { 0. }, 0.]);
            let at = (h.end - 2) as f64;
            let output = mix.sample(&h, at, &speaker, 1., None);
            if i == SIZE - 9 + delay {
                assert!(output[0] > 0.99);
            } else {
                assert_eq!(output, [0.; 2]);
            }
        }
        let probe = mix.sample(&h, (h.end - 2) as f64, &speaker, 1., Some(0.1));
        assert_eq!(probe, [0.08; 2]);
    }

    #[test]
    fn calibration_ignores_the_old_speaker_trim_but_respects_mute() {
        let mut mix = Mix::default();
        let h = History::new();
        let speaker = Speaker {
            level: 0,
            band: Band::Bass,
            ..Default::default()
        };
        mix.configure(&speaker, 120, 80 * MS);
        assert_eq!(
            mix.sample(&h, h.end as f64, &speaker, 0.01, Some(0.07)),
            [0.07; 2]
        );
        assert_eq!(
            mix.sample(&h, h.end as f64, &speaker, 0., Some(0.07)),
            [0.; 2]
        );
    }

    #[test]
    fn repeated_configure_only_clears_fully_decayed_channels() {
        let mut mix = Mix::default();
        let speaker = Speaker {
            band: Band::High,
            ..Default::default()
        };
        mix.configure(&speaker, 120, 0);
        mix.sections = [Section {
            z1: [-1e-31; 2],
            z2: [1e-32; 2],
        }; 2];
        mix.sections[1].z2[1] = -1e-30;
        let before = mix.sections;
        for _ in 0..2 {
            mix.configure(&speaker, 120, 0);
            for (s, old) in mix.sections.iter().zip(before) {
                assert_eq!(s.z1, [0., old.z1[1]]);
                assert_eq!(s.z2, [0., old.z2[1]]);
            }
        }
    }

    #[test]
    fn repeated_configure_bypasses_filter_state_for_full_band() {
        let mut mix = Mix::default();
        let speaker = Speaker::default();
        mix.configure(&speaker, 120, 0);
        mix.sections[0].z1 = [1e-31, -1e-31];
        mix.configure(&speaker, 120, 0);
        assert_eq!(mix.sections[0].z1, [1e-31, -1e-31]);
    }

    #[test]
    fn bass_impulse_tail_reaches_silence_while_left_channel_keeps_playing() {
        let mut mix = Mix::default();
        let mut history = History::new();
        let speaker = Speaker {
            band: Band::Bass,
            ..Default::default()
        };
        history.push([0.25, 1.]);
        for packet in 0..20 {
            mix.configure(&speaker, 120, 0);
            let mut right_peak = 0f32;
            for _ in 0..10 * MS {
                history.push([0.25, 0.]);
                let at = (history.end - 2) as f64;
                let [left, right] = mix.sample(&history, at, &speaker, 1., None);
                right_peak = right_peak.max(right.abs());
                if packet == 19 {
                    assert!(left > 0.24);
                    assert_eq!(right, 0.);
                }
            }
            if packet == 1 {
                assert!(right_peak > 1e-5);
            }
        }
    }

    #[test]
    fn filters_split_and_recombine_at_crossover() {
        for hz in [30., 120., 900.] {
            let mut h = History::new();
            let mut mixes = [Mix::default(), Mix::default()];
            let mut power = [0.; 3];
            for i in 0..RATE {
                h.push([(i as f32 * std::f32::consts::TAU * hz / RATE as f32).sin() * 0.5; 2]);
                let mut sum = 0.;
                for (j, band) in [Band::Bass, Band::High].into_iter().enumerate() {
                    let s = Speaker {
                        band,
                        ..Default::default()
                    };
                    mixes[j].configure(&s, 120, 0);
                    let x = mixes[j].sample(&h, (h.end - 2) as f64, &s, 1., None)[0];
                    if i >= RATE / 2 {
                        power[j] += x * x;
                    }
                    sum += x;
                }
                if i >= RATE / 2 {
                    power[2] += sum * sum;
                }
            }
            let [bass, high, total] = power.map(|p| (p * 16. / RATE as f32).sqrt());
            assert!((total - 1.).abs() < 0.01);
            if hz == 120. {
                assert!((bass - high).abs() < 0.01);
            }
            if hz < 120. {
                assert!(high < 0.01);
            }
            if hz > 120. {
                assert!(bass < 0.01);
            }
        }
    }

    #[test]
    fn drained_output_waits_for_fresh_timestamps_then_relocks_without_slewing() {
        let mut clock = Clock::default();
        let packet = 10 * MS;
        let queue = 3 * packet;
        let mut end = SIZE;
        let lead = Some((40 * MS) as f64);
        assert!(clock.prepare(end, packet, 2 * packet, lead));
        clock.skip(packet as u32);

        // One missed callback beyond the queued audio. The first render
        // timestamps lag the actual presentation time by a whole packet.
        end += 4 * packet;
        assert!(!clock.prepare(end, queue, 0, None));
        clock.skip(queue as u32);
        for _ in 0..3 {
            end += packet;
            assert!(!clock.prepare(end, packet, 2 * packet, Some((30 * MS) as f64)));
            clock.skip(packet as u32);
        }
        end += packet;
        assert!(clock.prepare(end, packet, 2 * packet, lead));
        assert_eq!(clock.position, read_target(end, 2 * packet, lead));
        assert_eq!(clock.step, 1.);
    }

    #[test]
    fn whole_buffer_callbacks_do_not_permanently_mute_an_output() {
        let mut clock = Clock::default();
        let queue = 30 * MS;
        for i in 0..8 {
            assert!(clock.prepare(SIZE + queue * i, queue, 0, None));
            clock.skip(queue as u32);
        }
    }

    #[test]
    fn vaio_bursts_never_skip_or_repeat_a_usb_packet() {
        let mut clock = Clock::default();
        let mut previous = 0.;
        let mut captured = SIZE;
        // A 20 ms change in apparent latency followed by a return to
        // normal used to trigger two 960-frame jumps.
        for i in 0..6000 {
            captured += match i % 8 {
                2 | 3 => 0,
                4 => 1440,
                _ => 480,
            };
            clock.align(captured, 480, read_target(captured, 960, None));
            for _ in 0..480 {
                let position = clock.advance();
                if previous != 0. {
                    assert!((0.9979..=1.0021).contains(&(position - previous)));
                }
                assert!(position + 1. < captured as f64);
                previous = position;
            }
        }
    }

    #[test]
    fn render_start_phase_does_not_change_the_saved_offset() {
        for start in [0, 2, 5, 9, 17] {
            let end = SIZE + 80 * MS;
            let at_a = read_target(end, 960, Some(35. * MS as f64));
            // B consumes an earlier capture packet, with a different presentation time.
            let at_b = read_target(end - 10 * MS, 960, Some(((45 + start % 10) * MS) as f64));
            let skew = ((start % 10) * MS) as f64;
            for delay in [41, -16, 0] {
                let a = at_a - delay_frames(delay, 0) as f64;
                let b = at_b - delay_frames(delay, 1) as f64;
                assert_eq!(a - b + skew, f64::from(delay) * MS as f64);
            }
        }
    }

    #[test]
    fn a_late_capture_packet_does_not_shift_a_partly_filled_output() {
        let end = SIZE + 20 * MS;
        let on_time = read_target(end, 20 * MS, Some(42. * MS as f64));
        let late = read_target(end - 20 * MS, 20 * MS, Some(62. * MS as f64));
        assert_eq!(late, on_time);
        // A full refill would outrun history with the same timestamp.
        assert_eq!(
            read_target(end, 0, Some(62. * MS as f64)),
            read_target(end, 0, None)
        );
    }

    #[test]
    fn invalid_timestamps_use_safe_packet_clock() {
        for lead in [f64::NAN, -4., 100_000.] {
            assert_eq!(
                read_target(SIZE, 960, Some(lead)),
                read_target(SIZE, 960, None)
            );
        }
    }

    #[test]
    fn corrects_drift_without_whole_packet_slips() {
        for ppm in [-250., 250.] {
            let mut clock = Clock::default();
            for i in 0..12000 {
                let end = SIZE + (i as f64 * 480. * (1. + ppm * 1e-6)) as usize;
                clock.align(end, 480, (end + 480 - 40 * MS) as f64);
                if i > 1000 {
                    assert!((clock.position + (30 * MS) as f64 - end as f64).abs() < 20.);
                }
                for _ in 0..480 {
                    clock.advance();
                }
            }
        }
    }
}
