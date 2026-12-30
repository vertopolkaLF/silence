// Speech-vs-keyboard detection for auto-mute after a pause in speech.
//
// A volume gate cannot do this job: keyboard clicks are loud, but
// they are not speech. Each 25 ms frame above the adaptive gate is
// therefore checked for the things voiced speech has and clicks do not:
//
// 1. Periodicity -- voiced speech repeats at the pitch rate
//    (60-400 Hz), measured with Pearson autocorrelation between the
//    frame and a pitch-shifted copy of itself. Clicks and fan noise
//    score near zero; vowels score high.
// 2. Little energy above 5 kHz -- clicks are broadband bursts with
//    heavy high-frequency energy; speech is mostly below that.
// 3. Sustained -- one lucky frame never counts. Speech only resets
//    the timer when several voiced frames land in a 200 ms window.
// 4. Above the room -- an adaptive noise floor means fans/room tone
//    do not count, while quiet speech still registers.
//
// This mirrors the Python companion detector
// (mxkrunalpatel/silence-speech-auto-mute, classifier.py) so both
// implementations behave the same; thresholds are kept in sync.
//
// Capture runs on a dedicated WASAPI thread: it listens to the
// default capture endpoint, classifies frames and publishes the
// last confirmed-speech time in `VOICE_LAST_SPEECH_MS`.
// `evaluate_auto_mute_silence` (runtime_config.rs) turns that into
// an auto-mute. Note the inherent limit: once the endpoint is muted
// by Windows there is no audio left to listen to, so coming back
// live is a hotkey press (e.g. Alt+Q), which resets the timer.

const VOICE_SAMPLE_RATE: usize = 16000;
const VOICE_FRAME_SAMPLES: usize = 400; // 25 ms at 16 kHz
const VOICE_PITCH_MIN_HZ: f64 = 60.0;
const VOICE_PITCH_MAX_HZ: f64 = 400.0;
const VOICE_AUTOCORR_MIN: f64 = 0.50;
const VOICE_HF_RATIO_MAX: f64 = 0.40;
const VOICE_NARROWBAND_RATIO: f64 = 0.98;
const VOICE_ABS_MIN_DB: f64 = -45.0;
const VOICE_ABOVE_FLOOR_DB: f64 = 12.0;
const VOICE_WINDOW_FRAMES: usize = 8; // 8 x 25 ms = 200 ms
const VOICE_CONFIRM_FRAMES: usize = 5;

fn classify_voice_frame(samples: &[f32], gate_db: f64) -> (f64, bool) {
    let mut buf = [0f64; VOICE_FRAME_SAMPLES];
    let take = samples.len().min(VOICE_FRAME_SAMPLES);
    for (dst, src) in buf.iter_mut().zip(&samples[..take]) {
        *dst = f64::from(*src);
    }
    let mean = buf.iter().sum::<f64>() / VOICE_FRAME_SAMPLES as f64;
    for value in &mut buf {
        *value -= mean;
    }
    let rms = (buf.iter().map(|v| v * v).sum::<f64>() / VOICE_FRAME_SAMPLES as f64).sqrt();
    let rms_db = 20.0 * (rms + 1e-12).log10();

    // Even rejected frames contribute to the noise floor and confirmation window.
    let voiced = rms_db > gate_db && voice_has_pitch(&buf) && voice_has_speech_spectrum(&mut buf);
    (rms_db, voiced)
}

fn voice_has_pitch(buf: &[f64; VOICE_FRAME_SAMPLES]) -> bool {
    // Pearson correlation with a pitch-shifted copy, per lag:
    // cov(a, b) / sqrt(var(a) * var(b)) over the overlapping segment.
    // (A plain biased autocorrelation inflates large lags and lets
    // silence/edges look periodic; per-segment Pearson does not.)
    let lag_min = (VOICE_SAMPLE_RATE as f64 / VOICE_PITCH_MAX_HZ) as usize;
    let lag_max = (VOICE_SAMPLE_RATE as f64 / VOICE_PITCH_MIN_HZ) as usize;
    // Only one lag needs to pass. Probe across the pitch range first, then
    // check every remaining lag so even a one-sample-wide peak counts.
    const STRIDE: usize = 8;
    let lags = lag_min..lag_max;
    let probes = lags.clone().step_by(STRIDE);
    for lag in probes.chain(lags.filter(|lag| (lag - lag_min) % STRIDE != 0)) {
        let n = (VOICE_FRAME_SAMPLES - lag) as f64;
        let (mut sum_a, mut sum_b) = (0f64, 0f64);
        let (mut sq_a, mut sq_b, mut cross) = (0f64, 0f64, 0f64);
        for i in 0..(VOICE_FRAME_SAMPLES - lag) {
            let a = buf[i];
            let b = buf[i + lag];
            sum_a += a;
            sum_b += b;
            sq_a += a * a;
            sq_b += b * b;
            cross += a * b;
        }
        let mean_a = sum_a / n;
        let mean_b = sum_b / n;
        let cov = cross - n * mean_a * mean_b;
        let var_a = (sq_a - n * mean_a * mean_a).max(0.0);
        let var_b = (sq_b - n * mean_b * mean_b).max(0.0);
        let denom = (var_a * var_b).sqrt();
        if denom > 1e-18 && cov / denom >= VOICE_AUTOCORR_MIN {
            return true;
        }
    }
    false
}

fn voice_has_speech_spectrum(buf: &mut [f64; VOICE_FRAME_SAMPLES]) -> bool {
    // One period covers every DFT bin. Window each sample just once per frame.
    static HANN: std::sync::LazyLock<[f64; VOICE_FRAME_SAMPLES]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| {
            0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (VOICE_FRAME_SAMPLES - 1) as f64).cos()
        })
    });
    static ROOTS: std::sync::LazyLock<[(f64, f64); VOICE_FRAME_SAMPLES]> =
        std::sync::LazyLock::new(|| {
            std::array::from_fn(|i| {
                (std::f64::consts::TAU * i as f64 / VOICE_FRAME_SAMPLES as f64).sin_cos()
            })
        });
    let mut energy = 0.0;
    for (value, window) in buf.iter_mut().zip(HANN.iter()) {
        *value *= window;
        energy += *value * *value;
    }
    // Parseval for the unnormalized DFT of a real frame: bins 2..198
    // have disjoint conjugate partners, so their sum is at most N*energy/2.
    // Include the same denominator bias and leave 0.1% of this bound for
    // roundoff. Ambiguous cases use the original full sums and comparisons.
    const BIAS: f64 = 1e-18;
    const MARGIN: f64 = 0.001;
    let bound = (VOICE_FRAME_SAMPLES as f64 / 2.0) * energy + BIAS;
    let required_low = (1.0 - VOICE_HF_RATIO_MAX + MARGIN) * bound;
    let required_outside = (1.0 - VOICE_NARROWBAND_RATIO + MARGIN) * bound;
    let roots = &*ROOTS;
    let mut total_power = BIAS;
    let mut hf_power = 0f64;
    // A Hann-windowed sinusoid spreads across adjacent bins, especially
    // between bin centers. Track the strongest three-bin band in one pass.
    let mut previous = [0.0; 2];
    let mut peak_band = 0.0_f64;
    for bin in 2usize..198 {
        let (mut re, mut im) = (0f64, 0f64);
        for (i, value) in buf.iter().enumerate() {
            let (sin, cos) = roots[(bin * i) % VOICE_FRAME_SAMPLES];
            re += value * cos;
            im -= value * sin;
        }
        let power = re * re + im * im;
        peak_band = peak_band.max(previous[0] + previous[1] + power);
        previous = [previous[1], power];
        total_power += power;
        if bin * 40 > 5000 {
            hf_power += power;
        } else if total_power > required_low && total_power - peak_band > required_outside {
            // This low-frequency prefix already covers enough of the final
            // total. No three-bin band (even across the prefix boundary)
            // can take more than peak_band from it.
            return true;
        }
    }

    peak_band < VOICE_NARROWBAND_RATIO * total_power && hf_power / total_power <= VOICE_HF_RATIO_MAX
}

struct SpeechDetector {
    recent: VecDeque<bool>,
    floor_db: f64,
    last_speech_ms: Option<u64>,
    voiced_frames: u64,
    confirmed_frames: u64,
}

impl SpeechDetector {
    fn new() -> Self {
        Self {
            recent: VecDeque::with_capacity(VOICE_WINDOW_FRAMES),
            floor_db: -65.0,
            last_speech_ms: None,
            voiced_frames: 0,
            confirmed_frames: 0,
        }
    }

    fn reset(&mut self, now_ms: u64) {
        self.recent.clear();
        self.last_speech_ms = Some(now_ms);
    }

    fn process_frame(&mut self, samples: &[f32], now_ms: u64) -> bool {
        let gate_db = VOICE_ABS_MIN_DB.max(self.floor_db + VOICE_ABOVE_FLOOR_DB);
        let (rms_db, voiced) = classify_voice_frame(samples, gate_db);
        if rms_db < self.floor_db {
            self.floor_db += 0.20 * (rms_db - self.floor_db);
        } else if !voiced {
            // A long conversation is not a progressively louder room.
            self.floor_db += 0.002 * (rms_db - self.floor_db);
        }
        self.floor_db = self.floor_db.clamp(-70.0, -30.0);

        if voiced {
            self.voiced_frames += 1;
        }
        self.recent.push_back(voiced);
        while self.recent.len() > VOICE_WINDOW_FRAMES {
            self.recent.pop_front();
        }
        if self.recent.iter().filter(|v| **v).count() >= VOICE_CONFIRM_FRAMES {
            self.confirmed_frames += 1;
            self.last_speech_ms = Some(now_ms);
            return true;
        }
        false
    }

    fn silence_ms(&self, now_ms: u64) -> Option<u64> {
        self.last_speech_ms.map(|last| now_ms.saturating_sub(last))
    }
}

/// Streaming linear-interpolation resampler to 16 kHz mono
/// (mirrors the companion's LinearResampler).
struct VoiceResampler {
    step: f64,
    buffer: Vec<f32>,
    buffer_start: f64,
    next_pos: f64,
}

impl VoiceResampler {
    fn new(src_rate: f64, dst_rate: f64) -> Self {
        Self {
            step: src_rate / dst_rate,
            buffer: Vec::new(),
            buffer_start: 0.0,
            next_pos: 0.0,
        }
    }

    fn process(&mut self, chunk: &[f32], out: &mut Vec<f32>) -> usize {
        if chunk.is_empty() {
            return 0;
        }
        self.buffer.extend_from_slice(chunk);
        let last_index = self.buffer_start + self.buffer.len() as f64 - 1.0;
        if self.next_pos > last_index {
            return 0;
        }
        let start_len = out.len();
        let mut pos = self.next_pos;
        while pos <= last_index + 1e-9 {
            let local = pos - self.buffer_start;
            let lo = local.floor() as usize;
            let hi = (lo + 1).min(self.buffer.len() - 1);
            let frac = (local - lo as f64) as f32;
            let a = self.buffer[lo];
            let b = self.buffer[hi];
            out.push(a + (b - a) * frac);
            pos += self.step;
        }
        self.next_pos = pos;
        let drop = (self.next_pos as usize)
            .saturating_sub(self.buffer_start as usize)
            .min(self.buffer.len());
        if drop > 0 {
            self.buffer.drain(..drop);
            self.buffer_start += drop as f64;
        }
        out.len() - start_len
    }
}

fn speech_timeout_elapsed(
    live_since: &mut Option<u64>,
    live: bool,
    now: u64,
    last_speech: u64,
    threshold: u64,
) -> bool {
    if !live {
        *live_since = None;
        return false;
    }
    let start = *live_since.get_or_insert(now);
    now.saturating_sub(start.max(last_speech)) >= threshold
}

fn voice_now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

fn reset_voice_speech_timer() {
    VOICE_LAST_SPEECH_MS.store(voice_now_ms(), Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceCaptureMode {
    Off,
    WhileInUse,
    Always,
}

fn filter_external_capture_sessions(
    mut pids: Vec<u32>,
    is_own_process: impl Fn(u32) -> bool,
) -> Vec<u32> {
    retain_external_capture_sessions(&mut pids);
    pids.retain(|pid| !is_own_process(*pid));
    pids
}

impl VoiceCaptureMode {
    fn from_settings(microphone: bool, settings: &AutoMuteSettings) -> Self {
        if !microphone || !settings.after_silence_enabled {
            Self::Off
        } else if settings.speech_only_when_in_use {
            Self::WhileInUse
        } else {
            Self::Always
        }
    }

    fn allows(self, device: &IMMDevice) -> Result<bool> {
        match self {
            Self::Off => Ok(false),
            Self::Always => Ok(true),
            Self::WhileInUse => {
                let pids = unsafe { capture_device_active_session_process_ids(device)? };
                let pids = filter_external_capture_sessions(pids, |pid| {
                    process_image(pid)
                        .exe_name
                        .as_deref()
                        .is_some_and(is_own_executable_name)
                });
                Ok(!pids.is_empty())
            }
        }
    }
}

fn voice_capture_mode() -> VoiceCaptureMode {
    let state = STATE.lock().unwrap();
    VoiceCaptureMode::from_settings(state.modules.microphone, &state.auto_mute)
}

fn active_voice_capture_device_id() -> Option<String> {
    VOICE_CAPTURE_DEVICE_ID
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn voice_capture_device_in_use(device_id: Option<&str>) -> Result<bool> {
    let device = unsafe { capture_device(&audio_device_enumerator()?, device_id)? };
    VoiceCaptureMode::WhileInUse.allows(&device)
}

unsafe fn select_voice_capture_device(
    enumerator: &IMMDeviceEnumerator,
    mode: VoiceCaptureMode,
) -> Result<Option<(IMMDevice, String)>> {
    let console = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
        .context("get default capture endpoint for speech detection")?;
    let console_id = unsafe { endpoint_device_id(&console)? };
    if mode.allows(&console)? {
        return Ok(Some((console, console_id)));
    }
    if mode == VoiceCaptureMode::WhileInUse
        && let Ok(comm) = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
        && let Ok(comm_id) = unsafe { endpoint_device_id(&comm) }
        && comm_id != console_id
        && mode.allows(&comm)?
    {
        return Ok(Some((comm, comm_id)));
    }
    Ok(None)
}

fn ensure_voice_monitor_started() {
    if VOICE_MONITOR_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(voice_monitor_loop);
}

fn voice_monitor_loop() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    loop {
        let mode = voice_capture_mode();
        if mode == VoiceCaptureMode::Off {
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        match run_voice_capture_session(mode) {
            Ok(()) => {}
            Err(err) => {
                eprintln!("speech auto-mute capture unavailable: {err:?}");
                thread::sleep(Duration::from_secs(2));
            }
        }
        VOICE_STREAM_ALIVE.store(false, Ordering::Relaxed);
        *VOICE_CAPTURE_DEVICE_ID
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
}

fn run_voice_capture_session(mode: VoiceCaptureMode) -> Result<()> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        // Inspect sessions before opening a stream. A call on a different
        // input must never activate an idle microphone.
        let Some((device, device_id)) = select_voice_capture_device(&enumerator, mode)? else {
            thread::sleep(Duration::from_millis(250));
            return Ok(());
        };
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .context("activate capture client for speech detection")?;
        let mix_format = client
            .GetMixFormat()
            .context("get capture mix format for speech detection")?;
        anyhow::ensure!(!mix_format.is_null(), "empty capture mix format");
        // WAVEFORMATEX is packed(1): copy the whole struct out first.
        let format: WAVEFORMATEX = *mix_format;
        let channels = format.nChannels.max(1) as usize;
        let sample_rate = format.nSamplesPerSec;
        let bits = format.wBitsPerSample;
        let block_align = format.nBlockAlign.max(1) as usize;
        let mut effective_tag = format.wFormatTag;
        if effective_tag == 0xFFFE {
            // WAVEFORMATEXTENSIBLE: SubFormat GUID Data1 at byte 24
            // is 1 for PCM, 3 for IEEE float.
            let subformat_tag =
                std::ptr::read_unaligned((mix_format as *const u8).add(24) as *const u32);
            effective_tag = if subformat_tag == 3 { 3 } else { 1 };
        }
        let init_result = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 0, 0, mix_format, None);
        CoTaskMemFree(Some(mix_format as *const c_void));
        init_result.context("initialize capture for speech detection")?;

        let capture: IAudioCaptureClient = client
            .GetService()
            .context("get capture service for speech detection")?;
        client
            .Start()
            .context("start capture for speech detection")?;

        reset_voice_speech_timer();
        *VOICE_CAPTURE_DEVICE_ID
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(device_id.clone());
        VOICE_STREAM_ALIVE.store(true, Ordering::Release);
        let mut detector = SpeechDetector::new();
        detector.reset(voice_now_ms());
        let mut resampler =
            VoiceResampler::new(sample_rate.max(1) as f64, VOICE_SAMPLE_RATE as f64);
        let mut frame_buffer: Vec<f32> = Vec::with_capacity(VOICE_FRAME_SAMPLES * 2);
        let mut resampled: Vec<f32> = Vec::new();

        let mut last_check = Instant::now();
        let session = (|| -> Result<()> {
            loop {
                if voice_capture_mode() != mode {
                    break;
                }
                if last_check.elapsed() >= Duration::from_millis(250) {
                    let Some((_, selected_id)) = select_voice_capture_device(&enumerator, mode)?
                    else {
                        break;
                    };
                    if selected_id != device_id {
                        break;
                    }
                    last_check = Instant::now();
                }
                let mut packet_size = capture.GetNextPacketSize()?;
                if packet_size == 0 {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                while packet_size > 0 {
                    let mut data: *mut u8 = null_mut();
                    let mut frames_read = 0u32;
                    let mut flags = 0u32;
                    capture.GetBuffer(&mut data, &mut frames_read, &mut flags, None, None)?;
                    let silent = flags & 0x2 != 0; // AUDCLNT_BUFFERFLAGS_SILENT
                    let mono = if silent || data.is_null() {
                        vec![0f32; frames_read as usize]
                    } else {
                        decode_capture_frames(
                            data,
                            frames_read as usize,
                            channels,
                            bits,
                            block_align,
                            effective_tag,
                        )
                    };
                    let _ = capture.ReleaseBuffer(frames_read);
                    resampled.clear();
                    resampler.process(&mono, &mut resampled);
                    frame_buffer.extend_from_slice(&resampled);
                    while frame_buffer.len() >= VOICE_FRAME_SAMPLES {
                        let frame: Vec<f32> = frame_buffer.drain(..VOICE_FRAME_SAMPLES).collect();
                        let now = voice_now_ms();
                        if detector.process_frame(&frame, now) {
                            VOICE_LAST_SPEECH_MS.store(now, Ordering::Relaxed);
                        }
                    }
                    packet_size = capture.GetNextPacketSize()?;
                }
            }
            Ok(())
        })();

        let _ = client.Stop();
        VOICE_STREAM_ALIVE.store(false, Ordering::Relaxed);
        *VOICE_CAPTURE_DEVICE_ID
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        session
    }
}

fn decode_capture_frames(
    data: *mut u8,
    frames: usize,
    channels: usize,
    bits: u16,
    block_align: usize,
    format_tag: u16,
) -> Vec<f32> {
    if frames == 0 {
        return Vec::new();
    }
    let bytes_per_sample = ((bits / 8).max(1)) as usize;
    let frame_bytes = block_align.max(channels * bytes_per_sample);
    let total = frames * frame_bytes;
    let bytes = unsafe { std::slice::from_raw_parts(data, total) };
    if format_tag == 3 && bits == 32 {
        // Packed floats may be unaligned. Keep the initial +0.0 for signed zero.
        let (samples, _) = bytes.as_chunks::<4>();
        match (channels, frame_bytes) {
            (1, 4) => {
                return samples
                    .iter()
                    .map(|&s| 0.0 + f32::from_le_bytes(s))
                    .collect();
            }
            (2, 8) => {
                let (stereo, _) = samples.as_chunks::<2>();
                return stereo
                    .iter()
                    .map(|&[left, right]| {
                        let mut sum = 0.0 + f32::from_le_bytes(left);
                        sum += f32::from_le_bytes(right);
                        sum / 2.0
                    })
                    .collect();
            }
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(frames);
    for frame in 0..frames {
        let mut sum = 0f32;
        for channel in 0..channels {
            let offset = frame * frame_bytes + channel * bytes_per_sample;
            let sample_bytes = &bytes[offset..(offset + bytes_per_sample).min(bytes.len())];
            if sample_bytes.len() < bytes_per_sample {
                break;
            }
            sum += decode_one_sample(sample_bytes, bits, format_tag);
        }
        out.push(sum / channels as f32);
    }
    out
}

fn decode_one_sample(bytes: &[u8], bits: u16, format_tag: u16) -> f32 {
    if format_tag == 3 {
        // IEEE float.
        let mut raw = [0u8; 4];
        let take = bytes.len().min(4);
        raw[..take].copy_from_slice(&bytes[..take]);
        return f32::from_le_bytes(raw);
    }
    match bits {
        8 => (bytes[0] as f32 - 128.0) / 128.0,
        16 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32768.0,
        24 => {
            let value =
                i32::from(bytes[0]) | (i32::from(bytes[1]) << 8) | (i32::from(bytes[2]) << 16);
            let signed = if value & 0x80_0000 != 0 {
                value - 0x100_0000
            } else {
                value
            };
            signed as f32 / 8388608.0
        }
        _ => {
            let mut raw = [0u8; 4];
            let take = bytes.len().min(4);
            raw[..take].copy_from_slice(&bytes[..take]);
            i32::from_le_bytes(raw) as f32 / 2147483648.0
        }
    }
}

#[cfg(test)]
mod voice_activity_tests {
    use super::*;

    #[test]
    fn unmute_restarts_full_countdown_even_without_new_speech() {
        let mut since = Some(100);
        assert!(!speech_timeout_elapsed(&mut since, false, 200, 100, 5000));
        assert!(!speech_timeout_elapsed(&mut since, true, 60200, 100, 5000));
        assert!(!speech_timeout_elapsed(&mut since, true, 65199, 100, 5000));
        assert!(speech_timeout_elapsed(&mut since, true, 65200, 100, 5000));
        assert!(!speech_timeout_elapsed(
            &mut since, true, 65200, 64000, 5000
        ));
    }

    #[test]
    fn decode_pcm_and_float_samples() {
        assert_eq!(decode_one_sample(&i32::MIN.to_le_bytes(), 32, 1), -1.0);
        assert_eq!(decode_one_sample(&(1i32 << 30).to_le_bytes(), 32, 1), 0.5);
        assert_eq!(decode_one_sample(&[0, 0, 0xc0], 24, 1), -0.5);
        assert_eq!(decode_one_sample(&0.25f32.to_le_bytes(), 32, 3), 0.25);
    }

    #[test]
    fn decode_unaligned_float_packets_matches_scalar_bits() {
        let nan = f32::from_bits(0x7fc0_1234);
        let samples = [-0.0, -0.0, 0.25, -0.75, nan, 1.0, -1.0, nan, nan, -nan];
        let mut storage = vec![0u8; samples.len() * 4 + 4];
        let start = storage.as_ptr().align_offset(4) + 1;
        let packet = &mut storage[start..start + samples.len() * 4];
        for (dst, sample) in packet.chunks_exact_mut(4).zip(samples) {
            dst.copy_from_slice(&sample.to_le_bytes());
        }

        for channels in [1, 2] {
            let stride = channels * 4;
            assert!(
                decode_capture_frames(std::ptr::null_mut(), 0, channels, 32, stride, 3).is_empty()
            );
            // Only complete frames are reported, even when the packet ends mid-sample.
            for len in 0..=packet.len() {
                let frames = len / stride;
                let data = packet[..len].as_mut_ptr();
                let actual = decode_capture_frames(data, frames, channels, 32, stride, 3);
                let expected = samples.chunks_exact(channels).take(frames).map(|frame| {
                    let mut sum = 0.0;
                    for &sample in frame {
                        sum += sample;
                    }
                    (sum / channels as f32).to_bits()
                });
                assert!(
                    actual.iter().map(|s| s.to_bits()).eq(expected),
                    "channels={channels}, len={len}"
                );
            }
        }
    }

    #[test]
    fn decode_capture_respects_padding_and_other_formats() {
        let mut bytes: Vec<_> = [0.25f32, 0.75, -1.0, 0.5, -1.0, -0.25]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let data = bytes.as_mut_ptr();
        assert_eq!(decode_capture_frames(data, 2, 1, 32, 8, 3), [0.25, -1.0]);
        assert_eq!(decode_capture_frames(data, 2, 2, 32, 12, 3), [0.5, -0.25]);
        assert_eq!(decode_capture_frames(data, 2, 3, 32, 12, 3), [0.0, -0.25]);
        let mut pcm = i32::MIN.to_le_bytes();
        assert_eq!(
            decode_capture_frames(pcm.as_mut_ptr(), 1, 1, 32, 4, 1),
            [-1.0]
        );
    }

    #[test]
    fn resampling_is_independent_of_packet_boundaries() {
        let input: Vec<_> = (0..1000).map(|i| i as f32).collect();
        let mut resampler = VoiceResampler::new(48000.0, 16000.0);
        let mut out = Vec::new();
        for packet in input.chunks(100) {
            resampler.process(packet, &mut out);
        }
        assert_eq!(out, input.into_iter().step_by(3).collect::<Vec<_>>());
    }

    #[test]
    fn speech_capture_is_opt_in_and_defaults_to_external_sessions() {
        let mut settings: AutoMuteSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, AutoMuteSettings::default());
        assert_eq!(
            VoiceCaptureMode::from_settings(true, &settings),
            VoiceCaptureMode::Off
        );
        settings.after_silence_enabled = true;
        assert_eq!(
            VoiceCaptureMode::from_settings(true, &settings),
            VoiceCaptureMode::WhileInUse
        );
        settings.speech_only_when_in_use = false;
        assert_eq!(
            VoiceCaptureMode::from_settings(true, &settings),
            VoiceCaptureMode::Always
        );
        assert_eq!(
            VoiceCaptureMode::from_settings(false, &settings),
            VoiceCaptureMode::Off
        );
    }

    #[test]
    fn filter_external_capture_sessions_drops_own_and_sibling_processes() {
        let own = std::process::id();
        let sibling = own.wrapping_add(100).max(10);
        let external = own.wrapping_add(200).max(20);
        let pids = vec![0, own, sibling, external, sibling, external];
        let filtered = filter_external_capture_sessions(pids, |pid| pid == sibling);
        assert_eq!(filtered, vec![external]);
    }

    struct XorShift(u64);
    impl XorShift {
        fn next_f32(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % 2000) as f32 / 1000.0 - 1.0
        }
    }

    fn voiced_speech(frames: usize) -> Vec<f32> {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        let f0 = 120f64;
        let total = frames * VOICE_FRAME_SAMPLES;
        let mut out = Vec::with_capacity(total);
        for i in 0..total {
            let t = i as f64 / VOICE_SAMPLE_RATE as f64;
            let mut value = 0f64;
            for k in 1..25usize {
                let formant = 1.0
                    + 2.0 * (-((k as f64 * f0 - 500.0).powi(2)) / (2.0 * 250f64.powi(2))).exp()
                    + 1.2 * (-((k as f64 * f0 - 1500.0).powi(2)) / (2.0 * 400f64.powi(2))).exp();
                value += (formant / k as f64)
                    * (2.0 * std::f64::consts::PI * k as f64 * f0 * t + 0.3 * k as f64).sin();
            }
            let gate = if (2.0 * std::f64::consts::PI * 4.0 * t).sin() > -0.2 {
                1.0
            } else {
                0.35
            };
            out.push((value * gate * 0.02 + f64::from(rng.next_f32()) * 0.02) as f32);
        }
        let peak = out.iter().fold(0f32, |a, v| a.max(v.abs())).max(1e-9);
        for value in &mut out {
            *value *= 0.25 / peak;
        }
        out
    }

    fn keyboard_clicks(frames: usize) -> Vec<f32> {
        let mut rng = XorShift(0x1234_5678_9ABC_DEF0);
        let total = frames * VOICE_FRAME_SAMPLES;
        let mut out = vec![0f32; total];
        let burst = (0.018 * VOICE_SAMPLE_RATE as f64) as usize;
        let mut at = 0usize;
        while at < total {
            at += (SAMPLE_HOP) as usize;
            let mut prev = 0f32;
            for j in 0..burst {
                if at + j >= total {
                    break;
                }
                let noise = rng.next_f32();
                let click = (noise - prev) * 0.5;
                prev = noise;
                let envelope = (std::f32::consts::PI * j as f32 / burst as f32).sin();
                out[at + j] += click * envelope;
            }
        }
        out
    }

    // ~6 clicks/sec, like the Python companion tests. (An earlier
    // 20 ms hop made one 18 ms burst land in nearly every frame --
    // continuous noise, not typing -- and drowned the speech.)
    const SAMPLE_HOP: usize = 2667;

    fn feed(detector: &mut SpeechDetector, signal: &[f32], start_ms: u64) -> u64 {
        let mut now = start_ms;
        for chunk in signal.chunks_exact(VOICE_FRAME_SAMPLES) {
            detector.process_frame(chunk, now);
            now += 25;
        }
        now
    }

    #[test]
    fn adaptive_gate_rejects_frames_at_and_below_threshold() {
        let frame: Vec<_> = voiced_speech(1).iter().map(|s| s * 0.125).collect();
        let (rms_db, voiced) = classify_voice_frame(&frame, VOICE_ABS_MIN_DB);
        assert!(rms_db > VOICE_ABS_MIN_DB && voiced);

        for gate in [rms_db.next_down(), rms_db, rms_db.next_up()] {
            let passes = rms_db > gate;
            assert_eq!(classify_voice_frame(&frame, gate), (rms_db, passes));

            let mut detector = SpeechDetector::new();
            detector.floor_db = gate - VOICE_ABOVE_FLOOR_DB;
            assert_eq!(detector.floor_db + VOICE_ABOVE_FLOOR_DB, gate);
            detector.process_frame(&frame, 0);
            assert_eq!(detector.recent.back(), Some(&passes));
        }
    }

    #[test]
    fn pitch_accepts_threshold_at_last_lag_after_final_probe() {
        // Only lag 265 aligns the first pair. At unit amplitude both
        // segments have zero mean and Pearson is 2 / sqrt(2 * 8) = 0.5.
        for amplitude in [1.0 - 1e-12, 1.0, 1.0 + 1e-12] {
            let mut frame = [0.0; VOICE_FRAME_SAMPLES];
            frame[..2].copy_from_slice(&[1.0, -1.0]);
            frame[265..273]
                .copy_from_slice(&[amplitude, -amplitude, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0]);
            assert_eq!(voice_has_pitch(&frame), amplitude >= 1.0);
        }
    }

    #[test]
    fn speech_spectrum_resolves_both_sides_of_power_thresholds() {
        // Bin-centered tones have nearly all their Hann power in three bins.
        // In the last two cases the low bins alone look like speech, but
        // only the full spectrum resolves which side of 40% we're on.
        for (second, high, expected) in [
            (0.0199_f64, 0.0_f64, false),
            (0.0201, 0.0, true),
            (0.2, 0.3999, true),
            (0.2, 0.4001, false),
        ] {
            let frame: [f32; VOICE_FRAME_SAMPLES] = std::array::from_fn(|i| {
                let t = std::f64::consts::TAU * i as f64 / VOICE_SAMPLE_RATE as f64;
                ((1.0 - second - high).sqrt() * (400.0 * t).sin()
                    + second.sqrt() * (1200.0 * t).sin()
                    + high.sqrt() * (6000.0 * t).sin()) as f32
            });
            assert_eq!(
                classify_voice_frame(&frame, VOICE_ABS_MIN_DB).1,
                expected,
                "1200 Hz share {second}, 6000 Hz share {high}"
            );
        }
    }

    #[test]
    fn gated_frames_still_adapt_floor_and_advance_confirmation_window() {
        let mut detector = SpeechDetector::new();
        detector.floor_db = -40.0;
        let speech = voiced_speech(1);
        let quiet: Vec<_> = speech.iter().map(|s| s * 0.125).collect();
        let (rms, _) = classify_voice_frame(&quiet, VOICE_ABS_MIN_DB);
        assert!(rms > detector.floor_db && rms < detector.floor_db + VOICE_ABOVE_FLOOR_DB);
        let now = feed(&mut detector, &speech.repeat(VOICE_WINDOW_FRAMES), 0);
        assert_eq!(detector.voiced_frames, VOICE_WINDOW_FRAMES as u64);

        let mut floor = detector.floor_db;
        for i in 1..=VOICE_WINDOW_FRAMES {
            let confirmed = detector.process_frame(&quiet, now + (i as u64 - 1) * 25);
            assert_eq!(confirmed, VOICE_WINDOW_FRAMES - i >= VOICE_CONFIRM_FRAMES);
            floor += 0.002 * (rms - floor);
            assert_eq!(detector.floor_db, floor);
        }
        assert_eq!(detector.voiced_frames, VOICE_WINDOW_FRAMES as u64);
        assert!(detector.recent.iter().all(|v| !v));
        let tail = (VOICE_WINDOW_FRAMES - VOICE_CONFIRM_FRAMES) as u64;
        assert_eq!(detector.last_speech_ms, Some(now + (tail - 1) * 25));
        detector.reset(1000);
        assert_eq!(detector.floor_db, floor);
        assert!(detector.recent.is_empty());
        assert_eq!(detector.last_speech_ms, Some(1000));
    }

    // cargo test --release --bin silence bench_steady_voice_gate -- --ignored --nocapture
    #[test]
    #[ignore = "synthetic timing benchmark, run with optimizations"]
    fn bench_steady_voice_gate() {
        use std::hint::black_box;

        for kind in ["zero", "voice", "hum", "noise", "conference"] {
            let mut rng = 1_234_567u32;
            let frames: Vec<[f32; VOICE_FRAME_SAMPLES]> = (0..80)
                .map(|n| {
                    std::array::from_fn(|i| {
                        let t = (n * VOICE_FRAME_SAMPLES + i) as f32 * std::f32::consts::TAU
                            / VOICE_SAMPLE_RATE as f32;
                        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let noise = (rng as f32 / u32::MAX as f32 - 0.5) * 0.25;
                        match kind {
                            "zero" => 0.0,
                            "voice" => {
                                0.25 * (t * 130.0).sin()
                                    + 0.08 * (t * 260.0).cos()
                                    + 0.06 * (t * 390.0).sin()
                                    + noise * 0.1
                            }
                            "hum" => 0.025 * (t * 120.0).sin(),
                            "noise" => noise,
                            "conference" => noise * 0.19,
                            _ => unreachable!(),
                        }
                    })
                })
                .collect();
            let mut detector = SpeechDetector::new();
            let mut now = 0;
            let mut run = |count| {
                for frame in frames.iter().cycle().take(count) {
                    black_box(detector.process_frame(black_box(frame), now));
                    now += 25;
                }
            };
            run(2400); // Let the floor settle for 60 seconds of audio.
            let mut times = [0.0; 7];
            for time in &mut times {
                let start = Instant::now();
                run(800);
                *time = start.elapsed().as_secs_f64() * 1e6 / 800.0;
            }
            times.sort_by(f64::total_cmp);
            let gate_db = VOICE_ABS_MIN_DB.max(detector.floor_db + VOICE_ABOVE_FLOOR_DB);
            println!(
                "{kind}: median {:.3} us/frame, gate {gate_db:.1} dB, confirmed {}",
                times[3], detector.confirmed_frames
            );
        }
    }

    #[test]
    fn keyboard_clicks_never_count_as_speech() {
        let mut detector = SpeechDetector::new();
        detector.reset(0);
        let end = feed(&mut detector, &keyboard_clicks(200), 0);
        assert_eq!(detector.confirmed_frames, 0);
        assert!(detector.silence_ms(end).unwrap() >= 5000 - 200);
    }

    #[test]
    fn voiced_speech_confirms() {
        let mut detector = SpeechDetector::new();
        detector.reset(0);
        feed(&mut detector, &voiced_speech(80), 0);
        assert!(detector.confirmed_frames > 20);
    }

    #[test]
    fn steady_hum_times_out_but_speech_over_it_still_confirms() {
        let amplitude = 10f64.powf(-35.0 / 20.0) * std::f64::consts::SQRT_2;
        for hz in [120.0, 137.0] {
            let hum: Vec<f32> = (0..VOICE_SAMPLE_RATE)
                .map(|i| {
                    (amplitude
                        * (std::f64::consts::TAU * hz * i as f64 / VOICE_SAMPLE_RATE as f64).sin())
                        as f32
                })
                .collect();
            let mut detector = SpeechDetector::new();
            detector.reset(0);
            let mut now = 0;
            for _ in 0..60 {
                now = feed(&mut detector, &hum, now);
            }
            assert!(detector.silence_ms(now).unwrap() >= 5000, "{hz} Hz");
            let mixed: Vec<_> = voiced_speech(40)
                .iter()
                .zip(&hum)
                .map(|(v, h)| v + h)
                .collect();
            now = feed(&mut detector, &mixed, now);
            assert!(detector.silence_ms(now).unwrap() < 200, "{hz} Hz");
        }
    }

    #[test]
    fn sustained_speech_does_not_become_background_noise() {
        let mut detector = SpeechDetector::new();
        detector.reset(0);
        let speech = voiced_speech(40);
        for second in 0..60 {
            let end = feed(&mut detector, &speech, second * 1000);
            assert!(detector.silence_ms(end).unwrap() < 1000, "second {second}");
        }
    }

    #[test]
    fn silence_after_speech_reaches_timeout() {
        let mut detector = SpeechDetector::new();
        detector.reset(0);
        let mut now = feed(&mut detector, &voiced_speech(80), 0);
        let last = detector.last_speech_ms.unwrap();
        now = feed(&mut detector, &vec![0f32; SAMPLE_RATE_HINT], now);
        assert!(detector.silence_ms(now).unwrap() >= 5000);
        assert!(detector.last_speech_ms.unwrap() <= last + 200);
    }

    const SAMPLE_RATE_HINT: usize = VOICE_SAMPLE_RATE * 6;

    #[test]
    fn speech_with_typing_still_confirms() {
        let speech = voiced_speech(120);
        let keys = keyboard_clicks(120);
        let mixed: Vec<f32> = speech.iter().zip(&keys).map(|(a, b)| a + b).collect();
        let mut detector = SpeechDetector::new();
        detector.reset(0);
        feed(&mut detector, &mixed, 0);
        assert!(detector.confirmed_frames > 20);
    }

    #[test]
    fn resampler_44100_to_16000_keeps_length_and_pitch() {
        let mut resampler = VoiceResampler::new(44100.0, VOICE_SAMPLE_RATE as f64);
        let mut out = Vec::new();
        let mut generated = Vec::new();
        for chunk_start in (0..44100).step_by(997) {
            let chunk: Vec<f32> = (chunk_start..(chunk_start + 997).min(44100))
                .map(|i| {
                    (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 44100.0).sin() as f32 * 0.5
                })
                .collect();
            generated.extend_from_slice(&chunk);
            resampler.process(&chunk, &mut out);
        }
        assert!((out.len() as i64 - 16000).abs() < 40, "len={}", out.len());
        let crossings = out
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        assert!(
            (crossings / 2).abs_diff(440) < 15,
            "zero crossings={crossings}"
        );
    }
}
