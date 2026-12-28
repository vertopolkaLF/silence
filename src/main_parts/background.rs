// Work that used to block the tray's main thread.
//
// The main thread runs the volume wheel, volume keys and hotkey actions. Shell
// calls into explorer and audio device enumeration can each take tens to
// hundreds of milliseconds (explorer stalls while it updates the media
// flyout), and everything queued behind them waited. These two threads take
// that work; the main thread only gets the results.

/// Wakes the wheel-rect thread. `None` until it runs.
static WHEEL_RECTS_WAKE: Lazy<Mutex<Option<flume::Sender<()>>>> = Lazy::new(|| Mutex::new(None));
/// Jobs for the audio worker. `None` until it runs.
static AUDIO_JOBS: Lazy<Mutex<Option<flume::Sender<AudioJob>>>> = Lazy::new(|| Mutex::new(None));

enum AudioJob {
    /// Capture endpoints were added, removed or changed default.
    EndpointsChanged,
    HandsfreeChanged,
    /// Re-read "microphone in use" now instead of at the next poll.
    MicInUse,
    /// Finish confirming endpoints whose mute state stayed stale after SetMute.
    VerifyMute(PendingMuteVerification),
}

/// Start both threads. Tray process only; later calls are free.
fn start_background_workers() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let (wake, woken) = flume::unbounded::<()>();
        *WHEEL_RECTS_WAKE.lock().unwrap() = Some(wake);
        let spawned = thread::Builder::new()
            .name("silence-wheel-rects".into())
            .spawn(move || {
                while woken.recv().is_ok() {
                    // A burst of wakes (timer, icon re-add, display change)
                    // needs one pass.
                    while woken.try_recv().is_ok() {}
                    if wheel_targets_refresh_wanted() {
                        refresh_wheel_targets_now();
                    }
                }
            });
        if let Err(err) = spawned {
            eprintln!("failed to start wheel rect thread: {err:?}");
            *WHEEL_RECTS_WAKE.lock().unwrap() = None;
        }

        let (jobs, received) = flume::unbounded::<AudioJob>();
        *AUDIO_JOBS.lock().unwrap() = Some(jobs);
        let spawned = thread::Builder::new()
            .name("silence-audio-worker".into())
            .spawn(move || run_audio_worker(received));
        if let Err(err) = spawned {
            eprintln!("failed to start audio worker: {err:?}");
            *AUDIO_JOBS.lock().unwrap() = None;
        }
    });
}

/// Rebuild the cached wheel hit rects off the main thread. Runs them here when
/// the worker is not there (settings process, startup failure).
pub(crate) fn refresh_wheel_targets() {
    let sent = WHEEL_RECTS_WAKE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|wake| wake.send(()).is_ok());
    if !sent {
        refresh_wheel_targets_now();
    }
}

/// Endpoint changes: Bluetooth hands-free blocking and the microphone switch
/// OSD go to the audio worker. Runs them here without one.
fn audio_endpoints_changed_in_background() {
    if !send_audio_job(AudioJob::EndpointsChanged) {
        enforce_bluetooth_handsfree_block();
        on_capture_endpoints_changed();
    }
}

/// Ask for a fresh "microphone in use" reading. The result arrives as
/// `WM_MIC_IN_USE`. Without the worker it is read here.
fn refresh_mic_in_use_state() {
    if !send_audio_job(AudioJob::MicInUse) {
        refresh_mic_in_use_state_now();
    }
}

fn queue_mute_verification(job: PendingMuteVerification) {
    if !send_audio_job(AudioJob::VerifyMute(job)) {
        eprintln!("audio worker unavailable; skipping deferred mute verification");
    }
}

fn send_audio_job(job: AudioJob) -> bool {
    AUDIO_JOBS
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|jobs| jobs.send(job).is_ok())
}

struct VerifyStepResult {
    confirmed: Vec<(String, u64)>,
    finished: bool,
}

fn step_pending_mute_verification(
    job: &mut PendingMuteVerification,
    now: Instant,
    current_generation: impl Fn(&str) -> u64,
    mut read_mute: impl FnMut(&str) -> Result<bool>,
) -> VerifyStepResult {
    let mut confirmed = Vec::new();
    let mut remaining = Vec::with_capacity(job.targets.len());
    for mut target in std::mem::take(&mut job.targets) {
        if current_generation(&target.device_id) != target.generation {
            continue;
        }
        match read_mute(&target.device_id) {
            Ok(actual) if actual == target.muted => {
                if target.confirm_not_before.is_some_and(|settle| now < settle) {
                    target.last_seen = Some(actual);
                    remaining.push(target);
                } else {
                    job.succeeded_so_far += 1;
                    confirmed.push((target.device_id, target.generation));
                }
            }
            Ok(actual) => {
                target.last_seen = Some(actual);
                if now >= job.deadline {
                    let err = format_mute_mismatch_error(target.last_seen)
                        .context(format!("change mute on capture endpoint {}", target.device_id));
                    job.failed.push((target.device_id, target.generation, err));
                } else {
                    remaining.push(target);
                }
            }
            Err(err) => {
                let err = err.context(format!("verify mute on capture endpoint {}", target.device_id));
                job.failed.push((target.device_id, target.generation, err));
            }
        }
    }
    job.targets = remaining;
    VerifyStepResult {
        confirmed,
        finished: job.targets.is_empty(),
    }
}

fn build_verification_error(
    succeeded_so_far: usize,
    mut failed: Vec<(String, u64, anyhow::Error)>,
) -> Option<anyhow::Error> {
    let failed_count = failed.len();
    let first_err = failed.drain(..1).next()?.2;
    Some(if succeeded_so_far > 0 {
        first_err.context(PartialCaptureMute {
            succeeded: succeeded_so_far,
            failed: failed_count,
        })
    } else {
        first_err
    })
}

fn finish_failed_mute_verification(job: PendingMuteVerification, now: Instant) {
    let expected_muted = job.expected_muted;
    let kind = job.kind;
    let succeeded_so_far = job.succeeded_so_far;
    let mut failed = job.failed;
    failed.retain(|(id, generation, _)| endpoint_mute_generation(id) == *generation);
    for (id, generation, _) in &failed {
        clear_pending_endpoint_mute(id, Some(*generation));
    }
    let failed_ids: Vec<String> = failed.iter().map(|(id, _, _)| id.clone()).collect();
    let Some(err) = build_verification_error(succeeded_so_far, failed) else {
        return;
    };
    let current_hwnd = || {
        STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .hwnd
    };
    match kind {
        MuteVerifyKind::SyncOnly => {
            eprintln!("deferred mute verification failed: {err:#}");
            post_audio_window_message(current_hwnd(), WM_AUDIO_MUTE_STATE_CHANGED);
        }
        MuteVerifyKind::Standard { notify_failure } => {
            post_audio_window_message(current_hwnd(), WM_AUDIO_MUTE_STATE_CHANGED);
            if notify_failure {
                report_mute_failure(Some(expected_muted), &err);
            } else {
                eprintln!("microphone mute verification failed: {err:#}");
            }
        }
        MuteVerifyKind::SpeechAutoMute {
            notify_failure,
            previous_retry,
            play_sound: _,
        } => {
            let hwnd = {
                let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let prev = previous_retry.or(state.speech_mute_retry);
                state.speech_mute_retry = Some(MuteRetry::after_failure(prev, now));
                state.hwnd
            };
            post_audio_window_message(hwnd, WM_AUDIO_MUTE_STATE_CHANGED);
            if notify_failure {
                report_mute_failure(Some(true), &err);
            } else {
                eprintln!("failed to apply speech-silence auto-mute: {err:#}");
            }
        }
        MuteVerifyKind::HoldRelease { previous: true } => {
            let mut any_inserted = false;
            let hwnd = {
                let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                for id in failed_ids {
                    if !capture_endpoint_has_hold(&state, &id) {
                        state
                            .pending_hold_remutes
                            .insert(id, MuteRetry::after_failure(None, now));
                        any_inserted = true;
                    }
                }
                state.hwnd
            };
            if any_inserted {
                post_mute_failure(HOLD_REMUTE_FAILED);
            }
            post_audio_window_message(hwnd, WM_AUDIO_MUTE_STATE_CHANGED);
            eprintln!("failed to restore hold microphone: {err:#}");
        }
        MuteVerifyKind::HoldRelease { previous: false } => {
            post_audio_window_message(current_hwnd(), WM_AUDIO_MUTE_STATE_CHANGED);
            report_mute_failure(Some(false), &err);
        }
        MuteVerifyKind::HoldRetry => {
            let hwnd = {
                let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                for id in failed_ids {
                    if let Some(retry) = state.pending_hold_remutes.get_mut(&id) {
                        *retry = MuteRetry::after_failure(Some(*retry), now);
                    }
                }
                state.hwnd
            };
            post_audio_window_message(hwnd, WM_AUDIO_MUTE_STATE_CHANGED);
            eprintln!("failed to retry hold microphone remute: {err:#}");
        }
        MuteVerifyKind::InactivityAutoMute { .. } => {
            post_audio_window_message(current_hwnd(), WM_AUDIO_MUTE_STATE_CHANGED);
            report_mute_failure(Some(true), &err);
        }
    }
}

fn finish_confirmed_mute_verification(job: PendingMuteVerification) {
    match job.kind {
        MuteVerifyKind::SpeechAutoMute { play_sound, .. } => {
            let hwnd = {
                let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                state.voice_live_since_ms = None;
                state.speech_mute_retry = None;
                state.hwnd
            };
            post_audio_window_message(hwnd, WM_AUDIO_MUTE_STATE_CHANGED);
            if play_sound {
                play_auto_mute_sound();
            }
        }
        MuteVerifyKind::InactivityAutoMute { play_sound, .. } => {
            if play_sound {
                play_auto_mute_sound();
            }
        }
        _ => {}
    }
}

fn poll_pending_mute_verifications(jobs: &mut Vec<PendingMuteVerification>, now: Instant) {
    let mut finished = Vec::new();
    let mut active = Vec::with_capacity(jobs.len());
    for mut job in std::mem::take(jobs) {
        let step = step_pending_mute_verification(
            &mut job,
            now,
            endpoint_mute_generation,
            |id| {
                let volume = capture_volume(Some(id))?;
                unsafe { Ok(volume.GetMute().context("verify microphone mute")?.as_bool()) }
            },
        );
        if !step.confirmed.is_empty() {
            let confirmed_ids: Vec<String> = step
                .confirmed
                .into_iter()
                .filter(|(id, generation)| endpoint_mute_generation(id) == *generation)
                .map(|(id, generation)| {
                    clear_pending_endpoint_mute(&id, Some(generation));
                    id
                })
                .collect();
            if !confirmed_ids.is_empty() {
                let hwnd = {
                    let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    match job.kind {
                        MuteVerifyKind::HoldRelease { previous: true }
                        | MuteVerifyKind::HoldRetry => {
                            for id in &confirmed_ids {
                                state.pending_hold_remutes.remove(id);
                            }
                        }
                        MuteVerifyKind::InactivityAutoMute {
                            activity: Some(activity),
                            ..
                        } => {
                            for id in &confirmed_ids {
                                if state.last_auto_mute_attempt.as_ref().is_some_and(
                                    |(last_id, last_activity)| {
                                        last_id == id && *last_activity == activity
                                    },
                                ) && !capture_endpoint_has_hold(&state, id)
                                {
                                    state.auto_muted_endpoint = Some(id.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                    state.hwnd
                };
                post_audio_window_message(hwnd, WM_AUDIO_MUTE_STATE_CHANGED);
            }
        }
        if step.finished {
            finished.push(job);
        } else {
            active.push(job);
        }
    }
    *jobs = active;
    for job in finished {
        if !job.failed.is_empty() {
            finish_failed_mute_verification(job, now);
        } else if job.succeeded_so_far > 0 {
            finish_confirmed_mute_verification(job);
        }
    }
}

fn audio_deadline(poll: Option<Instant>, verify: Option<Instant>) -> Option<Instant> {
    poll.into_iter().chain(verify).min()
}

#[test]
fn background_cost_mute_verification_wakes_without_usage_poll() {
    let now = Instant::now();
    let later = now + Duration::from_secs(1);
    assert_eq!(audio_deadline(None, None), None);
    assert_eq!(audio_deadline(None, Some(now)), Some(now));
    assert_eq!(audio_deadline(Some(later), Some(now)), Some(now));
    assert_eq!(audio_deadline(Some(now), Some(later)), Some(now));
}

fn run_audio_worker(jobs: flume::Receiver<AudioJob>) {
    // Core Audio is free-threaded; this thread needs COM, not an STA.
    if let Err(err) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        eprintln!("audio worker: COM init failed: {err:?}");
        return;
    }
    let interval = Duration::from_millis(MIC_IN_USE_REFRESH_MS);
    let verify_interval = Duration::from_millis(MUTE_VERIFY_POLL_MS);
    let mut next_poll = mic_usage_polling_enabled().then(Instant::now);
    let mut next_verify = Instant::now();
    // Unknown until the first reading, so that one is always posted.
    let mut last_in_use: Option<bool> = None;
    let mut pending_verifications: Vec<PendingMuteVerification> = Vec::new();
    loop {
        // Without a usage indicator or pending readback, only events can require work.
        let deadline = audio_deadline(
            next_poll,
            (!pending_verifications.is_empty()).then_some(next_verify),
        );
        let received = match deadline {
            Some(at) => jobs.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => jobs.recv().map_err(|_| flume::RecvTimeoutError::Disconnected),
        };
        let mut poll_now = false;
        match received {
            Ok(job) => {
                for job in std::iter::once(job).chain(jobs.try_iter()) {
                    match job {
                        AudioJob::EndpointsChanged => {
                            enforce_bluetooth_handsfree_block();
                            on_capture_endpoints_changed();
                            // A device that came or went may change use state.
                            poll_now = true;
                        }
                        AudioJob::HandsfreeChanged => enforce_bluetooth_handsfree_block(),
                        AudioJob::MicInUse => {
                            poll_now = true;
                            last_in_use = None;
                        }
                        AudioJob::VerifyMute(verification) => {
                            if pending_verifications.is_empty() {
                                next_verify = Instant::now() + verify_interval;
                            }
                            pending_verifications.push(verification);
                        }
                    }
                }
            }
            Err(flume::RecvTimeoutError::Timeout) => {
                poll_now = next_poll.is_some_and(|at| Instant::now() >= at);
            }
            Err(flume::RecvTimeoutError::Disconnected) => break,
        }
        let now = Instant::now();
        if !pending_verifications.is_empty() && now >= next_verify {
            poll_pending_mute_verifications(&mut pending_verifications, now);
            if !pending_verifications.is_empty() {
                next_verify = Instant::now() + verify_interval;
            }
        }
        if !poll_now {
            continue;
        }
        if !mic_usage_polling_enabled() {
            next_poll = None;
            last_in_use = None;
            continue;
        }
        next_poll = Some(Instant::now() + interval);
        let in_use = match current_mic_in_use() {
            Ok(in_use) => in_use,
            Err(err) => {
                eprintln!("failed to refresh microphone use state: {err:?}");
                continue;
            }
        };
        if last_in_use == Some(in_use) {
            continue;
        }
        last_in_use = Some(in_use);
        let hwnd = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).hwnd;
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(hwnd, WM_MIC_IN_USE, WPARAM(in_use as usize), LPARAM(0));
            }
        }
    }
}

#[cfg(test)]
mod mute_verification_tests {
    use super::*;

    fn target(id: &str, muted: bool, generation: u64) -> PendingMuteTarget {
        PendingMuteTarget {
            device_id: id.to_string(),
            muted,
            generation,
            last_seen: Some(!muted),
            confirm_not_before: None,
        }
    }

    #[test]
    fn deferred_verification_confirms_on_later_tick() {
        let start = Instant::now();
        let mut job = PendingMuteVerification {
            targets: vec![target("bt-mic", true, 1)],
            expected_muted: true,
            succeeded_so_far: 0,
            kind: MuteVerifyKind::Standard {
                notify_failure: true,
            },
            deadline: start + Duration::from_secs(1),
            failed: Vec::new(),
        };

        let first = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(50),
            |_| 1,
            |_| Ok(false),
        );
        assert!(first.confirmed.is_empty());
        assert!(!first.finished);
        assert_eq!(job.targets.len(), 1);

        let second = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(100),
            |_| 1,
            |_| Ok(true),
        );
        assert_eq!(second.confirmed, vec![("bt-mic".to_string(), 1)]);
        assert!(second.finished);
        assert_eq!(job.succeeded_so_far, 1);
        assert!(job.failed.is_empty());
    }

    #[test]
    fn superseded_target_is_dropped_without_error() {
        let start = Instant::now();
        let mut job = PendingMuteVerification {
            targets: vec![target("bt-mic", true, 1)],
            expected_muted: true,
            succeeded_so_far: 0,
            kind: MuteVerifyKind::Standard {
                notify_failure: true,
            },
            deadline: start + Duration::from_secs(1),
            failed: Vec::new(),
        };

        let mut probed = false;
        let step = step_pending_mute_verification(
            &mut job,
            start + Duration::from_secs(2),
            |_| 2,
            |_| {
                probed = true;
                Ok(false)
            },
        );
        assert!(!probed);
        assert!(step.confirmed.is_empty());
        assert!(step.finished);
        assert!(job.failed.is_empty());
    }

    #[test]
    fn deadline_expiry_reports_last_seen_state_and_partial_context() {
        let start = Instant::now();
        let mut job = PendingMuteVerification {
            targets: vec![target("mic-confirm", true, 1), target("mic-stuck", true, 2)],
            expected_muted: true,
            succeeded_so_far: 1,
            kind: MuteVerifyKind::Standard {
                notify_failure: true,
            },
            deadline: start + Duration::from_secs(1),
            failed: Vec::new(),
        };

        let early = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(50),
            |id| if id == "mic-confirm" { 1 } else { 2 },
            |id| Ok(id == "mic-confirm"),
        );
        assert_eq!(early.confirmed, vec![("mic-confirm".to_string(), 1)]);
        assert!(!early.finished);
        assert_eq!(job.succeeded_so_far, 2);

        let expired = step_pending_mute_verification(
            &mut job,
            start + Duration::from_secs(1),
            |_| 2,
            |_| Ok(false),
        );
        assert!(expired.confirmed.is_empty());
        assert!(expired.finished);
        assert_eq!(job.failed.len(), 1);
        let msg = format!("{:#}", job.failed[0].2);
        assert!(msg.contains("still reports live"), "unexpected message: {msg}");

        let combined = build_verification_error(job.succeeded_so_far, job.failed).unwrap();
        let partial = combined.downcast_ref::<PartialCaptureMute>().unwrap();
        assert_eq!(partial.succeeded, 2);
        assert_eq!(partial.failed, 1);

        // Also verify unmute timeout wording.
        let mut unmute_job = PendingMuteVerification {
            targets: vec![target("mic-stuck", false, 3)],
            expected_muted: false,
            succeeded_so_far: 0,
            kind: MuteVerifyKind::Standard {
                notify_failure: true,
            },
            deadline: start + Duration::from_secs(1),
            failed: Vec::new(),
        };
        let unmute_expired = step_pending_mute_verification(
            &mut unmute_job,
            start + Duration::from_secs(1),
            |_| 3,
            |_| Ok(true),
        );
        assert!(unmute_expired.finished);
        assert!(format!("{:#}", unmute_job.failed[0].2).contains("still reports muted"));
    }

    #[test]
    fn multiple_pending_endpoints_share_one_deadline() {
        let start = Instant::now();
        let mut job = PendingMuteVerification {
            targets: vec![target("bt-1", true, 1), target("bt-2", true, 2)],
            expected_muted: true,
            succeeded_so_far: 0,
            kind: MuteVerifyKind::Standard {
                notify_failure: true,
            },
            deadline: start + Duration::from_secs(1),
            failed: Vec::new(),
        };

        let before_deadline = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(950),
            |id| if id == "bt-1" { 1 } else { 2 },
            |_| Ok(false),
        );
        assert!(!before_deadline.finished);
        assert!(job.failed.is_empty());
        assert_eq!(job.targets.len(), 2);

        let at_deadline = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(1000),
            |id| if id == "bt-1" { 1 } else { 2 },
            |_| Ok(false),
        );
        assert!(at_deadline.finished);
        assert_eq!(job.failed.len(), 2);
    }

    #[test]
    fn probe_error_fails_immediately_without_waiting_for_deadline() {
        let start = Instant::now();
        let mut job = PendingMuteVerification {
            targets: vec![target("bt-mic", true, 1)],
            expected_muted: true,
            succeeded_so_far: 0,
            kind: MuteVerifyKind::Standard {
                notify_failure: true,
            },
            deadline: start + Duration::from_secs(1),
            failed: Vec::new(),
        };

        let step = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(50),
            |_| 1,
            |_| anyhow::bail!("device disconnected"),
        );
        assert!(step.finished);
        assert_eq!(job.failed.len(), 1);
        let msg = format!("{:#}", job.failed[0].2);
        assert!(msg.contains("device disconnected"));
    }

    #[test]
    fn confirm_not_before_waits_for_settle_window_and_catches_delayed_reversal() {
        let start = Instant::now();
        let settle = start + Duration::from_millis(200);
        let mut job = PendingMuteVerification {
            targets: vec![PendingMuteTarget {
                device_id: "bt-mic".to_string(),
                muted: true,
                generation: 2,
                last_seen: None,
                confirm_not_before: Some(settle),
            }],
            expected_muted: true,
            succeeded_so_far: 0,
            kind: MuteVerifyKind::HoldRelease { previous: true },
            deadline: start + Duration::from_secs(1),
            failed: Vec::new(),
        };

        // At 50 ms, stale true before an earlier unmute arrived must not confirm yet.
        let early = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(50),
            |_| 2,
            |_| Ok(true),
        );
        assert!(!early.finished);
        assert!(early.confirmed.is_empty());

        // At 120 ms, the delayed unmute lands on the endpoint; still waiting.
        let flipped = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(120),
            |_| 2,
            |_| Ok(false),
        );
        assert!(!flipped.finished);
        assert!(flipped.confirmed.is_empty());

        // At 220 ms, the remute settles and confirms once past confirm_not_before.
        let settled = step_pending_mute_verification(
            &mut job,
            start + Duration::from_millis(220),
            |_| 2,
            |_| Ok(true),
        );
        assert!(settled.finished);
        assert_eq!(settled.confirmed, vec![("bt-mic".to_string(), 2)]);
    }
}
