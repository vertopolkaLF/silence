//! Live output and session levels for one open mixer. The UI's existing
//! list refresh doubles as discovery. Between scans we only read meters.
use super::{AppVolume, group_apps, render_device, sessions_on_device};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{Win32::Media::Audio::Endpoints::IAudioMeterInformation, core::Interface};

type Stereo = [f32; 2];
type Reply = flume::Sender<Vec<AppVolume>>;

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Peaks {
    pub output: Stereo,
    pub apps: HashMap<Arc<str>, Stereo>,
}

impl Peaks {
    fn quiet(&self) -> bool {
        self.output == [0.; 2] && self.apps.is_empty()
    }
}

struct Meter {
    meter: IAudioMeterInformation,
    channels: usize,
}

impl Meter {
    fn new(meter: IAudioMeterInformation) -> Self {
        let channels = unsafe { meter.GetMeteringChannelCount() }.unwrap_or(0) as usize;
        Self { meter, channels }
    }

    fn read(&self) -> Stereo {
        let mut values = [0.; 8];
        if (2..=values.len()).contains(&self.channels) {
            let channels = &mut values[..self.channels];
            if unsafe { self.meter.GetChannelsPeakValues(channels) }.is_ok() {
                return stereo_peaks(channels);
            }
        }
        // Mono, unusual channel counts or drivers exposing only a master peak.
        [unsafe { self.meter.GetPeakValue() }.unwrap_or(0.); 2]
    }
}

#[derive(Default)]
struct Meters {
    output: Option<Meter>,
    apps: HashMap<Arc<str>, Vec<Meter>>,
}

impl Meters {
    fn refresh(&mut self, endpoint: &str) -> Vec<AppVolume> {
        self.apps.clear();
        self.output = None;
        let Ok(device) = render_device((!endpoint.is_empty()).then_some(endpoint)) else {
            return Vec::new();
        };
        self.output = unsafe { device.Activate::<IAudioMeterInformation>(super::CLSCTX_ALL, None) }
            .ok()
            .map(Meter::new);
        let (id, sessions) = sessions_on_device(&device, true);
        for session in &sessions {
            if let Ok(meter) = session.volume.cast::<IAudioMeterInformation>() {
                self.apps
                    .entry(Arc::from(session.key.as_str()))
                    .or_default()
                    .push(Meter::new(meter));
            }
        }
        group_apps(id, sessions)
    }

    fn sample(&self, peaks: &mut Peaks, elapsed: Duration) {
        let decay = (-elapsed.as_secs_f32() / 0.115).exp();
        let raw = self.output.as_ref().map(Meter::read).unwrap_or_default();
        peaks.output = envelope(peaks.output, raw, decay);
        peaks.apps.retain(|key, _| self.apps.contains_key(key));
        for (key, meters) in &self.apps {
            // A browser can have multiple sessions in one mixer row.
            let raw = meters.iter().map(Meter::read).fold([0.; 2], loudest);
            let previous = peaks.apps.get(key).copied().unwrap_or_default();
            let pair = envelope(previous, raw, decay);
            if pair != previous {
                if pair == [0.; 2] {
                    peaks.apps.remove(key);
                } else {
                    peaks.apps.insert(key.clone(), pair);
                }
            }
        }
    }
}

// Windows surround order starts with front left/right. A virtual 7.1
// endpoint can carry plain stereo, so preserve that separation even when
// every other channel is silent. Center and LFE are common to both sides.
fn stereo_peaks(channels: &[f32]) -> Stereo {
    match channels {
        [l, r] => [*l, *r],
        [l, r, rear_l, rear_r] => [l.max(*rear_l), r.max(*rear_r)],
        [l, r, center, bass, rear_l, rear_r, sides @ ..] if sides.len() % 2 == 0 => {
            let shared = center.max(*bass);
            sides.chunks_exact(2).fold(
                [l.max(*rear_l).max(shared), r.max(*rear_r).max(shared)],
                |pair, side| loudest(pair, [side[0], side[1]]),
            )
        }
        _ => [channels.iter().copied().fold(0., f32::max); 2],
    }
}

fn loudest(a: Stereo, b: Stereo) -> Stereo {
    [a[0].max(b[0]), a[1].max(b[1])]
}

// Fast attack, time-based release. A square-root scale leaves quiet audio
// visible. Snap the tail to zero so silence stops requesting new frames.
fn envelope(previous: Stereo, raw: Stereo, decay: f32) -> Stereo {
    std::array::from_fn(|i| {
        let level = raw[i].clamp(0., 1.).sqrt().max(previous[i] * decay);
        if level < 0.005 { 0. } else { level }
    })
}

pub(crate) struct Reader(flume::Sender<Reply>);

impl Reader {
    pub fn open(endpoint: String) -> (Self, flume::Receiver<Peaks>) {
        let (tx, requests) = flume::unbounded::<Reply>();
        let (frames, rx) = flume::bounded(1);
        let _ = std::thread::Builder::new()
            .name("mixer-meters".into())
            .spawn(move || {
                let Ok(_com) = crate::ComApartment::join_mta() else {
                    return;
                };
                let mut meters = Meters::default();
                let mut peaks = Peaks::default();
                let mut sent = Peaks::default();
                let mut last = Instant::now();
                loop {
                    // Stay below one default Windows timer tick. A 16 ms
                    // timeout can otherwise take two ticks (~31 ms).
                    let wait = if peaks.quiet() { 40 } else { 12 };
                    match requests.recv_timeout(Duration::from_millis(wait)) {
                        Ok(reply) => {
                            let _ = reply.send(meters.refresh(&endpoint));
                        }
                        Err(flume::RecvTimeoutError::Disconnected) => return,
                        Err(flume::RecvTimeoutError::Timeout) => {}
                    }
                    let now = Instant::now();
                    meters.sample(&mut peaks, now.duration_since(last));
                    last = now;
                    // Never queue a backlog or lose the final silent frame.
                    if peaks != sent && !frames.is_full() && frames.try_send(peaks.clone()).is_ok()
                    {
                        sent.clone_from(&peaks);
                    }
                }
            });
        (Self(tx), rx)
    }

    pub fn refresh(&self) -> flume::Receiver<Vec<AppVolume>> {
        let (reply, rx) = flume::bounded(1);
        let _ = self.0.send(reply);
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_keeps_stereo_and_includes_shared_channels() {
        assert_eq!(
            stereo_peaks(&[0.2, 0.8, 0., 0., 0., 0., 0., 0.]),
            [0.2, 0.8]
        );
        assert_eq!(stereo_peaks(&[0., 0., 0.4, 0.3, 0.6, 0.1]), [0.6, 0.4]);
        assert_eq!(
            stereo_peaks(&[0., 0., 0., 0., 0., 0., 0.2, 0.9]),
            [0.2, 0.9]
        );
        assert_eq!(stereo_peaks(&[0.5]), [0.5, 0.5]);
    }

    #[test]
    fn one_peak_per_channel_across_sessions() {
        assert_eq!(loudest([0.6, 0.1], [0.2, 0.9]), [0.6, 0.9]);
    }

    #[test]
    fn peaks_attack_immediately_then_fall_to_silence() {
        let high = envelope([0.; 2], [0.25, 1.1], 0.8);
        assert_eq!(high, [0.5, 1.]);
        assert_eq!(envelope(high, [0., 0.], 0.5), [0.25, 0.5]);
        assert_eq!(envelope(high, [0., 0.], 0.001), [0.; 2]);
        assert_eq!(envelope([0.; 2], [f32::NAN, -1.], 0.8), [0.; 2]);
    }

    #[test]
    #[ignore = "requires a Windows playback device"]
    fn read_default_output_and_close() {
        let _com = crate::ComApartment::join_mta().unwrap();
        let mut meters = Meters::default();
        let rows = meters.refresh("");
        assert!(meters.output.is_some());
        assert!(rows.is_empty() || !meters.apps.is_empty());
        let mut peaks = Peaks::default();
        meters.sample(&mut peaks, Duration::from_millis(16));
        assert!(peaks.output.iter().all(|value| (0.0..=1.0).contains(value)));
        let (reader, frames) = Reader::open(String::new());
        reader
            .refresh()
            .recv_timeout(Duration::from_secs(4))
            .unwrap();
        // A quiet endpoint sends nothing. On an active one also check the
        // complete stream, without generating a sound or changing any levels.
        let until = Instant::now() + Duration::from_secs(1);
        let mut output = [0.; 2];
        let mut app = [0.; 2];
        let mut count = 0;
        while let Ok(frame) = frames.recv_deadline(until) {
            assert!(
                frame
                    .output
                    .iter()
                    .chain(frame.apps.values().flatten())
                    .all(|sample| (0.0..=1.0).contains(sample))
            );
            output = loudest(output, frame.output);
            app = frame.apps.values().copied().fold(app, loudest);
            count += 1;
        }
        eprintln!("meter frames={count}, output={output:?}, app={app:?}");
        drop(reader);
        // At most one queued frame can remain after the view releases the reader.
        let deadline = Instant::now() + Duration::from_secs(2);
        while frames.recv_deadline(deadline).is_ok() {}
        assert!(frames.is_disconnected());
    }
}
