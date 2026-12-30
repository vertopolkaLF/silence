fn current_mute_state() -> Result<bool> {
    let (volume, id) = capture_volume_with_id(None)?;
    effective_capture_mute(&volume, &id)
}

fn current_mic_in_use() -> Result<bool> {
    // Finish enumerating every endpoint first so a later COM failure still propagates.
    let pids = active_capture_session_process_ids()?;
    if pids.is_empty() {
        return Ok(false);
    }
    let ignored = STATE.lock().unwrap().tray_icon.mic_in_use_ignored_apps.clone();
    Ok(any_capture_app(pids, &ignored, process_image))
}

fn any_capture_app(
    pids: Vec<u32>,
    ignored: &[String],
    mut lookup: impl FnMut(u32) -> ProcessImage,
) -> bool {
    pids.into_iter().any(|pid| {
        let exe = lookup(pid).exe_name.unwrap_or_else(|| unknown_process_name(pid));
        capture_app_visible(&exe, ignored)
    })
}

fn capture_app_visible(exe: &str, ignored: &[String]) -> bool {
    !is_own_executable_name(exe) && !is_process_image_ignored(exe, ignored)
}

#[test]
fn background_cost_capture_filter_short_circuits_after_first_visible_app() {
    let own = std::env::current_exe().unwrap();
    let ignored = vec!["Ignored.EXE".into(), unknown_process_name(3)];
    let mut calls = 0;
    let mut lookup = |pid| {
        calls += 1;
        ProcessImage {
            exe_name: match pid {
                1 => Some(own.file_name().unwrap().to_string_lossy().into_owned()),
                2 => Some("ignored.exe".into()),
                _ => None,
            },
            image_path: None,
        }
    };
    assert!(!any_capture_app(vec![1, 2, 3], &ignored, &mut lookup));
    assert!(any_capture_app(vec![4, 5], &ignored, &mut lookup));
    assert_eq!(calls, 4);
}

fn active_capture_session_process_ids() -> Result<Vec<u32>> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let collection = enumerator
            .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
            .context("enumerate capture endpoints for use state")?;
        let count = collection
            .GetCount()
            .context("count capture endpoints for use state")?;

        let mut pids = Vec::new();
        for index in 0..count {
            let device = collection
                .Item(index)
                .context("get capture endpoint for use state")?;
            pids.extend(capture_device_active_session_process_ids(&device)?);
        }

        retain_external_capture_sessions(&mut pids);
        Ok(pids)
    }
}

fn retain_external_capture_sessions(pids: &mut Vec<u32>) {
    // The speech detector's own WASAPI stream must not light up the tray or overlay.
    let own_pid = std::process::id();
    let mut seen = HashSet::new();
    pids.retain(|pid| *pid != 0 && *pid != own_pid && seen.insert(*pid));
}

#[test]
fn capture_sessions_exclude_the_detector_and_keep_other_apps() {
    let own = std::process::id();
    let other = if own == 1 { 2 } else { 1 };
    let mut pids = vec![0, own];
    retain_external_capture_sessions(&mut pids);
    assert!(pids.is_empty());
    pids.extend([own, other, own, other]);
    retain_external_capture_sessions(&mut pids);
    assert_eq!(pids, [other]);
}

unsafe fn capture_device_active_session_process_ids(device: &IMMDevice) -> Result<Vec<u32>> {
    let session_manager: IAudioSessionManager2 = unsafe {
        device
            .Activate(CLSCTX_ALL, None)
            .context("activate capture session manager")?
    };
    let session_enumerator = unsafe {
        session_manager
            .GetSessionEnumerator()
            .context("get capture session enumerator")?
    };
    let count = unsafe { session_enumerator.GetCount().context("count capture sessions")? };
    let mut pids = Vec::new();

    for index in 0..count {
        let session = unsafe {
            session_enumerator
                .GetSession(index)
                .context("get capture session")?
        };
        let control: IAudioSessionControl = session.cast().context("cast capture session control")?;
        let state = unsafe { control.GetState().context("get capture session state")? };
        if state == AudioSessionStateActive {
            let control_2: IAudioSessionControl2 = session
                .cast()
                .context("cast capture session process control")?;
            let pid = unsafe { control_2.GetProcessId().context("get capture session pid")? };
            pids.push(pid);
        }
    }

    Ok(pids)
}

fn mic_using_apps() -> Result<Vec<MicUsingApp>> {
    mic_using_apps_filtered(&[])
}

fn is_own_executable_name(exe_name: &str) -> bool {
    static OWN_EXE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let own = OWN_EXE.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    });
    own.as_deref()
        .is_some_and(|name| exe_name.eq_ignore_ascii_case(name))
}

fn mic_using_apps_filtered(ignored_apps: &[String]) -> Result<Vec<MicUsingApp>> {
    Ok(capture_app_list(active_capture_session_process_ids()?, ignored_apps, process_image))
}

fn capture_app_list(
    pids: Vec<u32>,
    ignored_apps: &[String],
    mut lookup: impl FnMut(u32) -> ProcessImage,
) -> Vec<MicUsingApp> {
    let mut apps = pids.into_iter()
        .filter_map(|pid| {
            let process_image = lookup(pid);
            let exe_name = process_image
                .exe_name
                .clone()
                .unwrap_or_else(|| unknown_process_name(pid));
            if !capture_app_visible(&exe_name, ignored_apps) {
                return None;
            }
            Some(MicUsingApp {
                pid,
                name: process_display_name(pid, process_image.image_path.as_deref(), &exe_name),
                exe_name,
                image_path: process_image.image_path,
            })
        })
        .collect::<Vec<_>>();
    apps.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
            .then_with(|| left.pid.cmp(&right.pid))
    });
    apps
}

#[test]
fn background_cost_synthetic_capture_scan() {
    use std::hint::black_box;
    let pids: Vec<_> = (1..=32).rev().collect();
    let lookup = |pid| ProcessImage {
        exe_name: Some(format!("Synthetic{pid}.exe")),
        image_path: None,
    };
    let start = Instant::now();
    for _ in 0..1000 {
        assert!(!black_box(capture_app_list(pids.clone(), &[], lookup)).is_empty());
    }
    let old = start.elapsed();
    let start = Instant::now();
    for _ in 0..1000 {
        assert!(black_box(any_capture_app(pids.clone(), &[], lookup)));
    }
    eprintln!("synthetic capture, 1000 scans: list {old:?}, any {:?}", start.elapsed());
}

pub fn current_mic_using_apps() -> Vec<MicUsingApp> {
    mic_using_apps().unwrap_or_default()
}

fn is_process_image_ignored(exe_name: &str, ignored_apps: &[String]) -> bool {
    ignored_apps
        .iter()
        .any(|ignored| exe_name.eq_ignore_ascii_case(ignored))
}

#[derive(Default)]
struct ProcessImage {
    exe_name: Option<String>,
    image_path: Option<PathBuf>,
}

fn process_image(pid: u32) -> ProcessImage {
    if let Some(image_path) = process_image_path(pid) {
        return ProcessImage {
            exe_name: process_image_name(&image_path),
            image_path: Some(image_path),
        };
    }

    ProcessImage {
        exe_name: process_snapshot_image_name(pid),
        image_path: None,
    }
}

fn normalized_process_image_name(name: &str) -> Option<String> {
    let trimmed = name.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let file_name = Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(trimmed)
        .trim();
    if file_name.is_empty() {
        return None;
    }
    if file_name.contains('.') {
        Some(file_name.to_string())
    } else {
        Some(format!("{file_name}.exe"))
    }
}

fn process_display_name(pid: u32, path: Option<&Path>, exe_name: &str) -> String {
    if let Some(name) = path.and_then(|path| {
        path.file_stem()
            .or_else(|| path.file_name())
            .and_then(|name| name.to_str())
            .map(|name| name.to_string())
    }) {
        return name;
    }

    Path::new(exe_name)
        .file_stem()
        .or_else(|| Path::new(exe_name).file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .map(|name| name.to_string())
        .unwrap_or_else(|| unknown_process_name(pid))
}

fn process_image_name(path: &Path) -> Option<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_string())
}

fn process_image_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = vec![0u16; 32768];
        let mut len = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        result.ok()?;
        buffer.truncate(len as usize);
        Some(PathBuf::from(String::from_utf16_lossy(&buffer)))
    }
}

fn process_snapshot_image_name(pid: u32) -> Option<String> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = Process32FirstW(snapshot, &mut entry).is_ok();
        while found {
            if entry.th32ProcessID == pid {
                let _ = CloseHandle(snapshot);
                return process_entry_image_name(&entry);
            }
            found = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        None
    }
}

fn process_entry_image_name(entry: &PROCESSENTRY32W) -> Option<String> {
    let len = entry
        .szExeFile
        .iter()
        .position(|ch| *ch == 0)
        .unwrap_or(entry.szExeFile.len());
    if len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&entry.szExeFile[..len]))
}

fn unknown_process_name(pid: u32) -> String {
    format!("Process {pid}")
}

pub fn mic_mute_state(device_id: Option<&str>) -> Result<bool> {
    let (volume, id) = capture_volume_with_id(device_id)?;
    effective_capture_mute(&volume, &id)
}

/// Mute state of the microphone the tray icon and overlay report.
fn indicator_mute_state() -> Result<bool> {
    mic_mute_state(current_indicator_device_id().as_deref())
}

fn current_indicator_device_id() -> Option<String> {
    let state = STATE.lock().unwrap();
    indicator_device_id(&state.advanced.indicator_device, &state.hotkeys)
}

/// Resolves the indicator source setting to a capture device id; `None` means the Windows default.
/// Auto follows mute hotkeys only while they all target the same specific microphone.
pub(crate) fn indicator_device_id(setting: &str, hotkeys: &[HotkeyBinding]) -> Option<String> {
    match setting {
        INDICATOR_DEVICE_DEFAULT => None,
        INDICATOR_DEVICE_AUTO | "" => {
            let mut targets = hotkeys
                .iter()
                .filter(|hotkey| hotkey.action.is_mute() && hotkey.is_bound())
                .map(|hotkey| {
                    hotkey
                        .target
                        .as_deref()
                        .filter(|id| !id.is_empty() && *id != HOTKEY_TARGET_ALL_MICROPHONES)
                });
            let first = targets.next()??;
            targets
                .all(|target| target == Some(first))
                .then(|| first.to_string())
        }
        device_id => Some(device_id.to_string()),
    }
}

const MUTE_VERIFY_POLL_MS: u64 = 50;
const MUTE_VERIFY_TIMEOUT_MS: u64 = 1_000;
const MUTE_REVERSAL_SETTLE_MS: u64 = 200;

fn bump_endpoint_mute_generation(device_id: &str) -> u64 {
    let generation = NEXT_ENDPOINT_MUTE_GENERATION.fetch_add(1, Ordering::Relaxed);
    ENDPOINT_MUTE_GENERATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(device_id.to_string(), generation);
    generation
}

fn endpoint_mute_generation(device_id: &str) -> u64 {
    ENDPOINT_MUTE_GENERATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(device_id)
        .copied()
        .unwrap_or(0)
}

fn resolve_effective_mute(actual: bool, pending: Option<bool>) -> (bool, bool) {
    match pending {
        Some(expected) if actual == expected => (actual, true),
        Some(expected) => (expected, false),
        None => (actual, false),
    }
}

fn record_pending_endpoint_mute(
    device_id: &str,
    muted: bool,
    generation: u64,
    deadline: Instant,
) {
    PENDING_ENDPOINT_MUTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            device_id.to_string(),
            PendingEndpointMute {
                muted,
                generation,
                deadline,
            },
        );
}

fn clear_pending_endpoint_mute(device_id: &str, expected_generation: Option<u64>) {
    let mut pending = PENDING_ENDPOINT_MUTES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let should_remove = match (pending.get(device_id), expected_generation) {
        (Some(entry), Some(expected)) => entry.generation == expected,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if should_remove {
        pending.remove(device_id);
    }
}

fn pending_endpoint_mute_entry(device_id: &str, now: Instant) -> Option<PendingEndpointMute> {
    let current_generation = endpoint_mute_generation(device_id);
    let mut pending = PENDING_ENDPOINT_MUTES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entry = *pending.get(device_id)?;
    if entry.generation != current_generation || now >= entry.deadline {
        pending.remove(device_id);
        return None;
    }
    Some(entry)
}

fn pending_endpoint_mute(device_id: &str, now: Instant) -> Option<bool> {
    pending_endpoint_mute_entry(device_id, now).map(|entry| entry.muted)
}

fn effective_capture_mute(volume: &IAudioEndpointVolume, device_id: &str) -> Result<bool> {
    let actual = unsafe { volume.GetMute()? }.as_bool();
    let pending = pending_endpoint_mute_entry(device_id, Instant::now());
    let (effective, settled) = resolve_effective_mute(actual, pending.map(|entry| entry.muted));
    if settled && let Some(entry) = pending {
        clear_pending_endpoint_mute(device_id, Some(entry.generation));
    }
    Ok(effective)
}

fn capture_endpoint_has_pending_mute(device_id: Option<&str>) -> bool {
    let resolved_id = match device_id.filter(|id| !id.is_empty()) {
        Some(id) => Some(id.to_string()),
        None => capture_volume_with_id(None).ok().map(|(_, id)| id),
    };
    resolved_id.is_some_and(|id| pending_endpoint_mute(&id, Instant::now()).is_some())
}

struct PendingMuteTarget {
    device_id: String,
    muted: bool,
    generation: u64,
    last_seen: Option<bool>,
    confirm_not_before: Option<Instant>,
}

enum MuteWriteOutcome {
    Confirmed,
    Pending(PendingMuteTarget),
}

#[derive(Clone, Copy, Debug)]
struct MuteChangeResult {
    muted: bool,
    pending: bool,
}

#[derive(Clone, Copy)]
enum MuteVerifyKind {
    SyncOnly,
    Standard { notify_failure: bool },
    SpeechAutoMute {
        notify_failure: bool,
        play_sound: bool,
        previous_retry: Option<MuteRetry>,
    },
    HoldRelease { previous: bool },
    HoldRetry,
    InactivityAutoMute {
        activity: Option<InputActivity>,
        play_sound: bool,
    },
}

struct PendingMuteVerification {
    targets: Vec<PendingMuteTarget>,
    expected_muted: bool,
    succeeded_so_far: usize,
    kind: MuteVerifyKind,
    deadline: Instant,
    failed: Vec<(String, u64, anyhow::Error)>,
}

impl PendingMuteVerification {
    fn new(
        targets: Vec<PendingMuteTarget>,
        expected_muted: bool,
        succeeded_so_far: usize,
        kind: MuteVerifyKind,
        deadline: Instant,
    ) -> Self {
        Self {
            targets,
            expected_muted,
            succeeded_so_far,
            kind,
            deadline,
            failed: Vec::new(),
        }
    }
}

fn format_mute_mismatch_error(last_seen: Option<bool>) -> anyhow::Error {
    anyhow::anyhow!(
        "microphone did not accept the requested mute state (still reports {})",
        last_seen
            .map(|m| if m { "muted" } else { "live" })
            .unwrap_or("unknown")
    )
}

fn verify_mute_readback(
    muted: bool,
    read_same: impl FnOnce() -> Result<bool>,
    read_fresh: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    if read_same()? == muted {
        return Ok(true);
    }
    Ok(read_fresh()? == muted)
}

fn set_mute_to_inverse(device_id: Option<&str>) -> Result<bool> {
    change_capture_mute(device_id, None, true)
}

fn set_mute(device_id: Option<&str>, muted: bool) -> Result<bool> {
    change_capture_mute(device_id, Some(muted), true)
}

fn change_capture_mute(
    device_id: Option<&str>,
    requested: Option<bool>,
    notify_failure: bool,
) -> Result<bool> {
    change_capture_mute_with_kind(
        device_id,
        requested,
        MuteVerifyKind::Standard { notify_failure },
    )
    .map(|outcome| outcome.muted)
}

fn change_capture_mute_with_kind(
    device_id: Option<&str>,
    requested: Option<bool>,
    kind: MuteVerifyKind,
) -> Result<MuteChangeResult> {
    let notify_failure = match kind {
        MuteVerifyKind::Standard { notify_failure }
        | MuteVerifyKind::SpeechAutoMute { notify_failure, .. } => notify_failure,
        MuteVerifyKind::SyncOnly
        | MuteVerifyKind::HoldRelease { .. }
        | MuteVerifyKind::HoldRetry
        | MuteVerifyKind::InactivityAutoMute { .. } => true,
    };
    let mut attempted = requested;
    let result = (|| -> Result<(bool, Option<PendingMuteVerification>)> {
        if is_all_microphones_target(device_id) {
            let next = match requested {
                Some(muted) => muted,
                None => !current_mute_state()?,
            };
            attempted = Some(next);
            let pending = apply_all_capture_mutes(next, kind)?;
            return Ok((next, pending));
        }
        let (volume, id) = capture_volume_with_id(device_id.filter(|id| !id.is_empty()))?;
        let next = match requested {
            Some(muted) => muted,
            None => !effective_capture_mute(&volume, &id)?,
        };
        attempted = Some(next);
        let deadline = Instant::now() + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS);
        let outcome = apply_capture_mute(&volume, &id, next, deadline)?;
        clear_capture_mute_tracking(&id);
        let pending = match outcome {
            MuteWriteOutcome::Confirmed => None,
            MuteWriteOutcome::Pending(target) => Some(PendingMuteVerification::new(
                vec![target],
                next,
                0,
                kind,
                deadline,
            )),
        };
        Ok((next, pending))
    })();
    match result {
        Ok((muted, pending)) => {
            let is_pending = pending.is_some();
            // A quick mute/unmute pair can fall entirely between tray refreshes.
            // Keep `voice_live_since_ms` intact until a deferred SpeechAutoMute confirms
            // so verification failure preserves retry backoff.
            if muted
                && voice_capture_mode() != VoiceCaptureMode::Off
                && (!is_pending || !matches!(kind, MuteVerifyKind::SpeechAutoMute { .. }))
                && (device_id.is_none_or(str::is_empty)
                    || is_all_microphones_target(device_id)
                    || current_mute_state().unwrap_or(false))
            {
                STATE.lock().unwrap().voice_live_since_ms = None;
            }
            // A successful later action must also cancel warning messages still in the queue.
            // Bump before queueing deferred checks so fast worker errors aren't suppressed.
            MUTE_OPERATION_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            clear_mute_failure_notice();
            if let Some(job) = pending {
                queue_mute_verification(job);
            }
            Ok(MuteChangeResult {
                muted,
                pending: is_pending,
            })
        }
        Err(err) => {
            // A batch can succeed on the indicator's microphone before another fails.
            set_global_mute_state(indicator_mute_state().ok(), false);
            if notify_failure {
                report_mute_failure(attempted, &err);
            }
            Err(err)
        }
    }
}

fn apply_all_capture_mutes(
    muted: bool,
    kind: MuteVerifyKind,
) -> Result<Option<PendingMuteVerification>> {
    let volumes = active_capture_device_volumes()?.collect::<Vec<_>>();
    anyhow::ensure!(!volumes.is_empty(), "no active microphones");
    let mut written = Vec::with_capacity(volumes.len());
    let mut first_error = None;
    let mut succeeded = 0;
    let mut failed = 0;
    for entry in volumes {
        let result = entry.and_then(|(id, volume)| {
            let (generation, was_pending_opposite) = write_capture_mute(&volume, &id, muted)
                .with_context(|| format!("change mute on capture endpoint {id}"))?;
            Ok((id, volume, generation, was_pending_opposite))
        });
        match result {
            Ok(item) => written.push(item),
            Err(err) => {
                failed += 1;
                first_error.get_or_insert(err);
            }
        }
    }
    let deadline = Instant::now() + Duration::from_millis(MUTE_VERIFY_TIMEOUT_MS);
    let mut pending = Vec::new();
    for (id, volume, generation, was_pending_opposite) in written {
        match finish_capture_mute_verification(
            &volume,
            &id,
            muted,
            generation,
            was_pending_opposite,
            deadline,
        )
        .with_context(|| format!("change mute on capture endpoint {id}"))
        {
            Ok(MuteWriteOutcome::Confirmed) => {
                clear_capture_mute_tracking(&id);
                succeeded += 1;
            }
            Ok(MuteWriteOutcome::Pending(target)) => {
                clear_capture_mute_tracking(&id);
                pending.push(target);
            }
            Err(err) => {
                failed += 1;
                first_error.get_or_insert(err);
            }
        }
    }
    if let Some(err) = first_error {
        if !pending.is_empty() {
            queue_mute_verification(PendingMuteVerification::new(
                pending,
                muted,
                succeeded,
                MuteVerifyKind::SyncOnly,
                deadline,
            ));
        }
        return if succeeded > 0 {
            Err(err.context(PartialCaptureMute { succeeded, failed }))
        } else {
            Err(err)
        };
    }
    Ok((!pending.is_empty())
        .then(|| PendingMuteVerification::new(pending, muted, succeeded, kind, deadline)))
}

fn clear_capture_mute_tracking(id: &str) {
    let mut state = STATE.lock().unwrap();
    // A later explicit action supersedes every nested hold for this endpoint.
    forget_held_endpoint(&mut state.active_hold_hotkeys, id);
    state.pending_hold_remutes.remove(id);
    if state.auto_muted_endpoint.as_deref() == Some(id) {
        state.auto_muted_endpoint = None;
    }
}

fn write_capture_mute(
    volume: &IAudioEndpointVolume,
    device_id: &str,
    muted: bool,
) -> Result<(u64, bool)> {
    if !muted {
        restore_premute_capture_volume(device_id, volume).context("restore microphone gain")?;
    }
    let was_pending_opposite = pending_endpoint_mute(device_id, Instant::now()) == Some(!muted);
    clear_pending_endpoint_mute(device_id, None);
    let generation = bump_endpoint_mute_generation(device_id);
    unsafe {
        volume.SetMute(muted, null()).context("set microphone mute")?;
    }
    Ok((generation, was_pending_opposite))
}

fn verify_capture_mute_now(
    volume: &IAudioEndpointVolume,
    device_id: &str,
    muted: bool,
    generation: u64,
    was_pending_opposite: bool,
    deadline: Instant,
) -> Result<MuteWriteOutcome> {
    // Some endpoints (notably Bluetooth hands-free, e.g. AirPods) cache the mute
    // state on the existing IAudioEndpointVolume activation and refresh it
    // asynchronously. Checking a freshly activated endpoint confirms those
    // immediately without sleeping; genuinely delayed endpoints fall back to the
    // background audio worker.
    if was_pending_opposite {
        record_pending_endpoint_mute(device_id, muted, generation, deadline);
        return Ok(MuteWriteOutcome::Pending(PendingMuteTarget {
            device_id: device_id.to_string(),
            muted,
            generation,
            last_seen: None,
            confirm_not_before: Some(
                Instant::now() + Duration::from_millis(MUTE_REVERSAL_SETTLE_MS),
            ),
        }));
    }
    let confirmed = verify_mute_readback(
        muted,
        || unsafe { Ok(volume.GetMute().context("verify microphone mute")?.as_bool()) },
        || {
            let fresh = capture_volume(Some(device_id))?;
            unsafe { Ok(fresh.GetMute().context("verify microphone mute")?.as_bool()) }
        },
    )?;
    if confirmed {
        Ok(MuteWriteOutcome::Confirmed)
    } else {
        record_pending_endpoint_mute(device_id, muted, generation, deadline);
        Ok(MuteWriteOutcome::Pending(PendingMuteTarget {
            device_id: device_id.to_string(),
            muted,
            generation,
            last_seen: Some(!muted),
            confirm_not_before: None,
        }))
    }
}

fn finish_capture_mute_verification(
    volume: &IAudioEndpointVolume,
    device_id: &str,
    muted: bool,
    generation: u64,
    was_pending_opposite: bool,
    deadline: Instant,
) -> Result<MuteWriteOutcome> {
    let outcome = verify_capture_mute_now(
        volume,
        device_id,
        muted,
        generation,
        was_pending_opposite,
        deadline,
    )?;
    if matches!(outcome, MuteWriteOutcome::Confirmed)
        && muted
        && capture_volume_zero_mute_enabled()
        && let Err(err) = zero_capture_mute_volume(device_id, volume)
    {
        eprintln!("failed to update microphone gain: {err:#}");
    }
    Ok(outcome)
}

fn apply_capture_mute(
    volume: &IAudioEndpointVolume,
    device_id: &str,
    muted: bool,
    deadline: Instant,
) -> Result<MuteWriteOutcome> {
    let (generation, was_pending_opposite) = write_capture_mute(volume, device_id, muted)?;
    finish_capture_mute_verification(
        volume,
        device_id,
        muted,
        generation,
        was_pending_opposite,
        deadline,
    )
}

fn enforce_capture_mute_volumes() -> Result<()> {
    let now = Instant::now();
    for (id, volume) in active_capture_device_volumes()?.flatten() {
        if pending_endpoint_mute(&id, now).is_some() {
            continue;
        }
        let result = enforce_capture_mute_volume(&id, &volume).and_then(|muted| {
            if muted {
                Ok(())
            } else {
                restore_premute_capture_volume(&id, &volume)
            }
        });
        if let Err(err) = result {
            eprintln!("failed to enforce capture mute volume: {err:#}");
        }
    }
    Ok(())
}

fn zero_capture_mute_volume(device_id: &str, volume: &IAudioEndpointVolume) -> Result<()> {
    unsafe {
        let scalar = volume.GetMasterVolumeLevelScalar()?;
        if scalar > f32::EPSILON {
            volume.SetMasterVolumeLevelScalar(0.0, null())?;
            ensure_premute_capture_volume(device_id, scalar);
        }
    }
    Ok(())
}

fn enforce_capture_mute_volume(device_id: &str, volume: &IAudioEndpointVolume) -> Result<bool> {
    unsafe {
        if !volume.GetMute()?.as_bool() {
            return Ok(false);
        }
    }
    zero_capture_mute_volume(device_id, volume)?;
    Ok(true)
}

fn sync_capture_volume_zero_mute_setting(enabled: bool) -> Result<()> {
    if enabled {
        enforce_capture_mute_volumes()?;
    } else {
        restore_all_premute_capture_volumes()?;
    }
    Ok(())
}

fn restore_all_premute_capture_volumes() -> Result<()> {
    if CAPTURE_PREMUTE_VOLUMES.lock().unwrap().is_empty() {
        return Ok(());
    }
    let mut first_error = None;
    for (id, volume) in active_capture_device_volumes()?.flatten() {
        if let Err(err) = restore_premute_capture_volume(&id, &volume) {
            first_error.get_or_insert(err);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn restore_premute_capture_volume(device_id: &str, volume: &IAudioEndpointVolume) -> Result<()> {
    let mut saved = CAPTURE_PREMUTE_VOLUMES
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if let Some(&scalar) = saved.get(device_id) {
        unsafe {
            volume.SetMasterVolumeLevelScalar(scalar, null())?;
        }
        saved.remove(device_id);
    }
    Ok(())
}

fn capture_volume_zero_mute_enabled() -> bool {
    STATE
        .lock()
        .map(|state| state.advanced.set_mic_volume_to_zero_on_mute)
        .unwrap_or(false)
}

fn ensure_premute_capture_volume(device_id: &str, scalar: f32) {
    CAPTURE_PREMUTE_VOLUMES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(device_id.to_string())
        .or_insert(scalar);
}

fn hotkey_volume_target_percent(target: Option<&str>, fallback: u8) -> u8 {
    target
        .and_then(|target| target.trim().parse::<u8>().ok())
        .unwrap_or(fallback)
        .min(100)
}

fn set_output_volume_from_hotkey(target: Option<&str>) -> Result<()> {
    set_output_volume_percent(hotkey_volume_target_percent(target, 100))
}

fn change_output_volume_from_hotkey(target: Option<&str>, direction: i32) -> Result<()> {
    let amount = i32::from(hotkey_volume_target_percent(target, 10));
    let current = with_output_volume(|volume| {
        unsafe { volume.GetMasterVolumeLevelScalar() }.context("read output volume")
    })?;
    let current_percent = (current * 100.0).round() as i32;
    let next = (current_percent + amount * direction).clamp(0, 100) as u8;
    set_output_volume_percent(next)
}

fn set_output_volume_percent(percent: u8) -> Result<()> {
    set_output_volume(f32::from(percent.min(100)) / 100.0)
}

fn prune_finished_audio() {
    if let Ok(mut audio) = AUDIO_ENGINE.try_lock()
        && let Some(audio) = audio.as_mut()
    {
        audio.prune_finished_sinks();
    }
}

/// Everything needed after releasing STATE. Only a selected custom path is copied.
struct SoundCue {
    theme: &'static str,
    custom_path: Option<PathBuf>,
    muted: bool,
    volume: u8,
}

impl SoundCue {
    fn resolve(selection: &str, library: Option<&SoundSettings>, muted: bool, volume: u8) -> Self {
        let custom_path = library
            .and_then(|settings| custom_sound_from_selection(selection, settings))
            .map(|sound| sound.path.clone());
        let theme = builtin_sound_theme(selection)
            .unwrap_or(&SOUND_THEMES[0])
            .id;
        Self {
            theme,
            custom_path,
            muted,
            volume: volume.min(100),
        }
    }

    fn configured(settings: &SoundSettings, muted: bool) -> Option<Self> {
        settings.enabled.then(|| {
            Self::resolve(
                sound_selection_for(settings, muted),
                Some(settings),
                muted,
                settings.volume,
            )
        })
    }

    fn hold(settings: &SoundSettings, hold: &HoldToMuteSettings, muted: bool) -> Option<Self> {
        if !settings.enabled || !hold.play_sounds {
            return None;
        }
        let volume = hold.volume_override.unwrap_or(settings.volume);
        let theme = if muted {
            &hold.mute_theme_override
        } else {
            &hold.unmute_theme_override
        };
        // Explicit overrides have always been built-in themes, even for a custom: id.
        Some(match theme {
            Some(theme) => Self::resolve(theme, None, muted, volume),
            None => Self::resolve(
                sound_selection_for(settings, muted),
                Some(settings),
                muted,
                volume,
            ),
        })
    }

    fn volume_tick(
        module_on: bool,
        settings: &SoundSettings,
        library: &SoundSettings,
    ) -> Option<Self> {
        // Only the output volume should scale this sample. Use the shared mic library.
        (module_on && settings.enabled)
            .then(|| Self::resolve(&settings.mute_theme, Some(library), true, 100))
    }

    fn load(&self) -> Result<SamplesBuffer> {
        if let Some(path) = &self.custom_path {
            match load_custom_sound(path) {
                Ok(sound) => return Ok(sound),
                Err(err) => {
                    eprintln!(
                        "failed to load custom {} sound, falling back to theme: {err:?}",
                        if self.muted { "mute" } else { "unmute" }
                    );
                }
            }
        }
        load_theme_sound(self.theme, self.muted)
    }

    fn play(self) -> Result<()> {
        play_sound_async(self.load()?, f32::from(self.volume) / 100.0);
        Ok(())
    }
}

fn play_mute_sound(muted: bool) {
    let cue = SoundCue::configured(&STATE.lock().unwrap().sound_settings, muted);
    if let Some(cue) = cue
        && let Err(err) = cue.play()
    {
        eprintln!("failed to play mute sound: {err:?}");
    }
}

fn play_hold_to_mute_sound(muted: bool) {
    let cue = {
        let state = STATE.lock().unwrap();
        SoundCue::hold(&state.sound_settings, &state.hold_to_mute, muted)
    };
    if let Some(cue) = cue
        && let Err(err) = cue.play()
    {
        eprintln!("failed to play hold-to-mute sound: {err:?}");
    }
}

fn play_auto_mute_sound() {
    let cue = {
        let state = STATE.lock().unwrap();
        if !state.auto_mute.play_sounds {
            return;
        }
        SoundCue::configured(&state.sound_settings, true)
    };
    if let Some(cue) = cue
        && let Err(err) = cue.play()
    {
        eprintln!("failed to play auto-mute sound: {err:?}");
    }
}

pub fn preview_sound(selection: &str, muted: bool, volume: u8) -> Result<u64> {
    let cue = {
        let state = STATE.lock().unwrap();
        SoundCue::resolve(selection, Some(&state.sound_settings), muted, volume)
    };
    let sound = cue.load()?;
    let volume = f32::from(cue.volume) / 100.0;
    let mut audio = AUDIO_ENGINE.lock().unwrap();
    if audio.is_none() {
        *audio = Some(AudioEngine::new()?);
    }
    let engine = audio.as_mut().expect("audio engine initialized");
    let duration = engine.play_preview_sound(sound, volume)?;
    Ok(duration.as_millis().max(1) as u64)
}

pub fn stop_preview_sound() {
    if let Ok(mut audio) = AUDIO_ENGINE.lock()
        && let Some(engine) = audio.as_mut()
    {
        engine.stop_preview_sound();
    }
}

pub fn choose_custom_sounds() -> Result<Vec<CustomSound>> {
    let Some(sources) = rfd::FileDialog::new()
        .set_title("Add custom sound")
        .add_filter("Audio", &["mp3", "wav", "ogg", "flac"])
        .pick_files()
    else {
        return Ok(Vec::new());
    };

    sources
        .iter()
        .map(|source| import_custom_sound(source))
        .collect()
}

fn import_custom_sound(source: &Path) -> Result<CustomSound> {
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .filter(|extension| matches!(extension.as_str(), "mp3" | "wav" | "ogg" | "flac"))
        .context("selected file is not a supported audio format")?;
    let original_file_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("custom sound")
        .to_string();
    let id = default_custom_sound_id();
    let destination_dir = custom_sounds_dir()?;
    fs::create_dir_all(&destination_dir)?;
    let destination = destination_dir.join(format!("{id}.{extension}"));
    fs::copy(source, &destination).with_context(|| {
        format!(
            "copy custom sound from {} to {}",
            source.display(),
            destination.display()
        )
    })?;

    Ok(CustomSound {
        id,
        path: destination,
        original_file_name,
    })
}

pub fn sound_themes() -> &'static [SoundTheme] {
    SOUND_THEMES
}

pub fn volume_tick_sounds() -> &'static [SoundTheme] {
    VOLUME_TICK_SOUNDS
}

fn builtin_sound_theme(theme_id: &str) -> Option<&'static SoundTheme> {
    SOUND_THEMES
        .iter()
        .chain(VOLUME_TICK_SOUNDS.iter())
        .find(|theme| theme.id == theme_id)
}

pub fn sound_theme_label(theme_id: &str) -> &'static str {
    builtin_sound_theme(theme_id)
        .map(|theme| theme.label)
        .unwrap_or(SOUND_THEMES[0].label)
}

pub fn sound_selection_label<'a>(selection: &str, settings: &'a SoundSettings) -> &'a str {
    custom_sound_from_selection(selection, settings)
        .map(|sound| sound.original_file_name.as_str())
        .or_else(|| builtin_sound_theme(selection).map(|theme| theme.label))
        .unwrap_or(SOUND_THEMES[0].label)
}

fn prime_sound_assets(settings: &SoundSettings) {
    for muted in [true, false] {
        if let Some(cue) = SoundCue::configured(settings, muted)
            && let Err(err) = cue.load()
        {
            eprintln!("failed to preload sound asset: {err:?}");
        }
    }
}

fn sound_selection_for(settings: &SoundSettings, muted: bool) -> &str {
    if muted {
        settings.mute_theme.as_str()
    } else {
        settings.unmute_theme.as_str()
    }
}

fn custom_sound_from_selection<'a>(
    selection: &str,
    settings: &'a SoundSettings,
) -> Option<&'a CustomSound> {
    let id = custom_sound_id(selection)?;
    settings.custom_sounds.iter().find(|sound| sound.id == id)
}

fn custom_sound_id(selection: &str) -> Option<&str> {
    selection.strip_prefix("custom:")
}

fn custom_sound_value(id: &str) -> String {
    format!("custom:{id}")
}

fn load_theme_sound(theme: &str, muted: bool) -> Result<SamplesBuffer> {
    let file = sound_file_name(theme, muted);
    if let Some(bytes) = sound_asset_bytes(&file) {
        return load_decoded_sound_bytes(file, bytes);
    }

    let path = sound_asset_path(&file).with_context(|| format!("find sound asset {file}"))?;
    load_decoded_sound(file, &path)
}

fn load_custom_sound(path: &Path) -> Result<SamplesBuffer> {
    let cache_key = custom_sound_cache_key(path)?;
    load_decoded_sound(cache_key, path)
}

fn load_decoded_sound(cache_key: String, path: &Path) -> Result<SamplesBuffer> {
    let mut audio = AUDIO_ENGINE.lock().unwrap();
    if audio.is_none() {
        *audio = Some(AudioEngine::new()?);
    }

    let engine = audio.as_mut().expect("audio engine initialized");
    engine.decoded_sound(cache_key, || {
        fs::read(path).with_context(|| format!("read sound asset {}", path.display()))
    })
}

fn load_decoded_sound_bytes(cache_key: String, bytes: &'static [u8]) -> Result<SamplesBuffer> {
    let mut audio = AUDIO_ENGINE.lock().unwrap();
    if audio.is_none() {
        *audio = Some(AudioEngine::new()?);
    }

    let engine = audio.as_mut().expect("audio engine initialized");
    engine.decoded_sound(cache_key, || Ok(bytes))
}

fn sound_file_name(theme: &str, muted: bool) -> String {
    if VOLUME_TICK_SOUNDS.iter().any(|known| known.id == theme) {
        return format!("{theme}.wav");
    }
    let theme = if SOUND_THEMES.iter().any(|known| known.id == theme) {
        theme
    } else {
        SOUND_THEMES[0].id
    };
    let action = if muted { "mute" } else { "unmute" };
    format!("{theme}_{action}.mp3")
}

fn sound_asset_path(file: &str) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        roots.extend(parent.ancestors().map(PathBuf::from));
    }
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));

    roots
        .into_iter()
        .map(|root| root.join("assets").join("sounds").join(file))
        .find(|path| path.exists())
}

fn sound_asset_bytes(file: &str) -> Option<&'static [u8]> {
    Some(match file {
        "8bit_mute.mp3" => include_bytes!("../../assets/sounds/8bit_mute.mp3"),
        "8bit_unmute.mp3" => include_bytes!("../../assets/sounds/8bit_unmute.mp3"),
        "blob_mute.mp3" => include_bytes!("../../assets/sounds/blob_mute.mp3"),
        "blob_unmute.mp3" => include_bytes!("../../assets/sounds/blob_unmute.mp3"),
        "digital_mute.mp3" => include_bytes!("../../assets/sounds/digital_mute.mp3"),
        "digital_unmute.mp3" => include_bytes!("../../assets/sounds/digital_unmute.mp3"),
        "discord_mute.mp3" => include_bytes!("../../assets/sounds/discord_mute.mp3"),
        "discord_unmute.mp3" => include_bytes!("../../assets/sounds/discord_unmute.mp3"),
        "pop_mute.mp3" => include_bytes!("../../assets/sounds/pop_mute.mp3"),
        "pop_unmute.mp3" => include_bytes!("../../assets/sounds/pop_unmute.mp3"),
        "punchy_mute.mp3" => include_bytes!("../../assets/sounds/punchy_mute.mp3"),
        "punchy_unmute.mp3" => include_bytes!("../../assets/sounds/punchy_unmute.mp3"),
        "scifi_mute.mp3" => include_bytes!("../../assets/sounds/scifi_mute.mp3"),
        "scifi_unmute.mp3" => include_bytes!("../../assets/sounds/scifi_unmute.mp3"),
        "vibrant_mute.mp3" => include_bytes!("../../assets/sounds/vibrant_mute.mp3"),
        "vibrant_unmute.mp3" => include_bytes!("../../assets/sounds/vibrant_unmute.mp3"),
        "square.wav" => include_bytes!("../../assets/sounds/square.wav"),
        "twang.wav" => include_bytes!("../../assets/sounds/twang.wav"),
        "dual.wav" => include_bytes!("../../assets/sounds/dual.wav"),
        "ding.wav" => include_bytes!("../../assets/sounds/ding.wav"),
        "sparkle.wav" => include_bytes!("../../assets/sounds/sparkle.wav"),
        "crystal.wav" => include_bytes!("../../assets/sounds/crystal.wav"),
        "warm.wav" => include_bytes!("../../assets/sounds/warm.wav"),
        "ping.wav" => include_bytes!("../../assets/sounds/ping.wav"),
        "pure.wav" => include_bytes!("../../assets/sounds/pure.wav"),
        "soft.wav" => include_bytes!("../../assets/sounds/soft.wav"),
        "tick.wav" => include_bytes!("../../assets/sounds/tick.wav"),
        "click.wav" => include_bytes!("../../assets/sounds/click.wav"),
        "beep.wav" => include_bytes!("../../assets/sounds/beep.wav"),
        "blip.wav" => include_bytes!("../../assets/sounds/blip.wav"),
        "chime.wav" => include_bytes!("../../assets/sounds/chime.wav"),
        "glass.wav" => include_bytes!("../../assets/sounds/glass.wav"),
        "tap.wav" => include_bytes!("../../assets/sounds/tap.wav"),
        "wood.wav" => include_bytes!("../../assets/sounds/wood.wav"),
        _ => return None,
    })
}

fn custom_sound_cache_key(path: &Path) -> Result<String> {
    let metadata = path
        .metadata()
        .with_context(|| format!("read custom sound metadata {}", path.display()))?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    Ok(format!(
        "custom:{}:{}:{modified}",
        path.display(),
        metadata.len()
    ))
}

fn custom_sounds_dir() -> Result<PathBuf> {
    Ok(app_config_dir()?.join("custom_sounds"))
}

fn is_all_microphones_target(device_id: Option<&str>) -> bool {
    matches!(device_id, Some(id) if id == HOTKEY_TARGET_ALL_MICROPHONES)
}

fn capture_volume_with_id(device_id: Option<&str>) -> Result<(IAudioEndpointVolume, String)> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let device = capture_device(&enumerator, device_id)?;
        let id = endpoint_device_id(&device)?;
        let volume = device
            .Activate(CLSCTX_ALL, None)
            .context("activate endpoint volume")?;
        Ok((volume, id))
    }
}

fn audio_device_enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe {
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .context("create audio device enumerator")
    }
}

fn capture_volume(device_id: Option<&str>) -> Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let device = capture_device(&enumerator, device_id)?;
        device
            .Activate(CLSCTX_ALL, None)
            .context("activate endpoint volume")
    }
}

fn output_volume() -> Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .context("get default output endpoint")?;
        device
            .Activate(CLSCTX_ALL, None)
            .context("activate endpoint volume")
    }
}

unsafe fn capture_device(
    enumerator: &IMMDeviceEnumerator,
    device_id: Option<&str>,
) -> Result<IMMDevice> {
    if let Some(device_id) = device_id.filter(|id| !id.is_empty()) {
        let device_id = wide(device_id);
        let device = unsafe { enumerator.GetDevice(PCWSTR(device_id.as_ptr()))? };
        let endpoint: windows::Win32::Media::Audio::IMMEndpoint = device.cast()?;
        anyhow::ensure!(
            unsafe { endpoint.GetDataFlow()? } == eCapture,
            "device is not a capture endpoint"
        );
        if unsafe { device.GetState()? } != DEVICE_STATE_ACTIVE {
            return Err(windows::core::Error::from_hresult(
                AUDCLNT_E_DEVICE_INVALIDATED,
            ))
            .context("microphone is inactive");
        }
        return Ok(device);
    }

    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
        .context("get default capture endpoint")
}

fn active_capture_device_volumes()
-> Result<impl Iterator<Item = Result<(String, IAudioEndpointVolume)>>> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let collection = enumerator
            .EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)
            .context("enumerate capture endpoints")?;
        let count = collection.GetCount().context("count capture endpoints")?;
        Ok((0..count).map(move |index| {
            let device = collection
                .Item(index)
                .with_context(|| format!("read capture endpoint {index}"))?;
            let id = endpoint_device_id(&device)
                .with_context(|| format!("read ID of capture endpoint {index}"))?;
            let volume = device
                .Activate(CLSCTX_ALL, None)
                .with_context(|| format!("activate capture endpoint {id}"))?;
            Ok((id, volume))
        }))
    }
}

#[derive(Debug)]
struct PartialCaptureMute {
    succeeded: usize,
    failed: usize,
}

impl std::fmt::Display for PartialCaptureMute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "updated {} microphones, {} failed",
            self.succeeded, self.failed
        )
    }
}

pub fn capture_devices() -> Result<Vec<MicDevice>> {
    endpoint_devices(eCapture, "Microphone").map(|devices| {
        devices
            .into_iter()
            .map(|device| MicDevice {
                id: device.id,
                name: device.name,
                system_name: device.system_name,
                is_default: device.is_default,
            })
            .collect()
    })
}

pub fn render_devices() -> Result<Vec<AudioDevice>> {
    endpoint_devices(eRender, "Speaker")
}

const PKEY_DEVICE_INTERFACE_FRIENDLY_NAME: windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY =
    windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY {
        fmtid: GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822),
        pid: 2,
    };

fn endpoint_devices(flow: EDataFlow, fallback_name: &str) -> Result<Vec<AudioDevice>> {
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let default_id = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .ok()
            .and_then(|device| endpoint_device_id(&device).ok());
        let collection = enumerator
            .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
            .context("enumerate audio endpoints")?;
        let count = collection.GetCount().context("count audio endpoints")?;
        let mut devices = Vec::with_capacity(count as usize);

        for index in 0..count {
            let device = collection.Item(index).context("get audio endpoint")?;
            let id = endpoint_device_id(&device)?;
            let (name, system_name) = endpoint_device_display_names(&device, fallback_name);
            let form_factor = audio_devices::read_form_factor(&device);
            let is_default = default_id.as_deref() == Some(id.as_str());
            devices.push(AudioDevice {
                id,
                name,
                system_name,
                is_default,
                form_factor,
            });
        }

        Ok(devices)
    }
}

pub fn set_default_capture_device(device_id: &str) -> Result<()> {
    set_default_audio_device(device_id)
}

pub fn set_default_render_device(device_id: &str) -> Result<()> {
    set_default_audio_device(device_id)
}

pub fn open_audio_device_properties(_device_id: &str, input: bool) -> Result<()> {
    if !_device_id.is_empty() {
        let target = format!("ms-mmsys:,{_device_id},general");
        if Command::new("rundll32.exe")
            .args(["shell32.dll,Control_RunDLL", "mmsys.cpl", target.as_str()])
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }

    open_audio_device_control_panel(input)
}

pub fn rename_audio_device(device_id: &str, name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    let device_id = wide(device_id);
    unsafe {
        let enumerator = audio_device_enumerator()?;
        let device = enumerator
            .GetDevice(PCWSTR(device_id.as_ptr()))
            .context("get audio endpoint")?;
        let store = device
            .OpenPropertyStore(STGM_READWRITE)
            .context("open audio endpoint property store")?;
        let value = audio_device_name_propvariant(trimmed)?;
        store
            .SetValue(&PKEY_Device_DeviceDesc, &value)
            .context("rename audio endpoint")?;
        store.Commit().context("commit audio endpoint rename")?;
    }
    Ok(())
}

fn audio_device_name_propvariant(name: &str) -> Result<PROPVARIANT> {
    let source_value = PROPVARIANT::from(name);
    let mut value = PROPVARIANT::default();
    unsafe {
        PropVariantChangeType(&mut value, &source_value, Default::default(), VT_LPWSTR)
            .context("convert audio endpoint name to LPWSTR")?;
    }
    Ok(value)
}

pub(crate) fn open_audio_device_control_panel(input: bool) -> Result<()> {
    let tab = if input { "1" } else { "0" };
    Command::new("rundll32.exe")
        .args(["shell32.dll,Control_RunDLL", &format!("mmsys.cpl,,{tab}")])
        .spawn()
        .context("open audio device properties")?;
    Ok(())
}

fn set_default_audio_device(device_id: &str) -> Result<()> {
    let separate = STATE.lock().unwrap().advanced.separate_communication_device;
    audio_devices::set_default_device(device_id, separate)
}

fn toggle_default_audio_device(
    flow: EDataFlow,
    target_1: Option<String>,
    target_2: Option<String>,
) -> Result<()> {
    let Some(target_1) = target_1.filter(|target| !target.is_empty()) else {
        return Ok(());
    };
    let Some(target_2) = target_2.filter(|target| !target.is_empty()) else {
        return Ok(());
    };

    let devices = endpoint_devices(flow, "Device")?;
    let next = if devices
        .iter()
        .any(|device| device.is_default && device.id == target_1)
    {
        target_2
    } else {
        target_1
    };

    set_default_audio_device(&next)
}

pub fn default_mic_label(devices: &[MicDevice]) -> String {
    devices
        .iter()
        .find(|device| device.is_default)
        .map(|device| device.display_name(AUDIO_DEVICE_NAME_PRETTY))
        .unwrap_or_else(|| "Default microphone".to_string())
}

unsafe fn endpoint_device_id(device: &IMMDevice) -> Result<String> {
    let id = unsafe { device.GetId()? };
    let text = unsafe { pwstr_to_string(id) };
    unsafe { CoTaskMemFree(Some(id.0 as *const c_void)) };
    Ok(text)
}

fn endpoint_friendly_name(device: &IMMDevice) -> String {
    unsafe {
        device
            .OpenPropertyStore(STGM_READ)
            .ok()
            .and_then(|store| endpoint_property_string(&store, &PKEY_Device_FriendlyName))
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Speaker".to_string())
    }
}

fn endpoint_device_display_names(device: &IMMDevice, fallback_name: &str) -> (String, String) {
    unsafe {
        let Some(store) = device.OpenPropertyStore(STGM_READ).ok() else {
            return (fallback_name.to_string(), String::new());
        };
        let raw_friendly =
            endpoint_property_string(&store, &PKEY_Device_FriendlyName).unwrap_or_default();
        let raw_desc =
            endpoint_property_string(&store, &PKEY_Device_DeviceDesc).unwrap_or_default();
        let raw_interface_name =
            endpoint_property_string(&store, &PKEY_DEVICE_INTERFACE_FRIENDLY_NAME)
                .unwrap_or_default();
        resolve_device_display_names(
            &raw_friendly,
            &raw_desc,
            &raw_interface_name,
            fallback_name,
        )
    }
}

fn resolve_device_display_names(
    raw_friendly: &str,
    raw_desc: &str,
    raw_interface_name: &str,
    fallback_name: &str,
) -> (String, String) {
    let raw_friendly = raw_friendly.trim();
    let raw_desc = raw_desc.trim();
    let raw_interface_name = raw_interface_name.trim();
    let (fallback_pretty, fallback_system) = split_audio_device_name(raw_friendly);
    let system_name = if !raw_interface_name.is_empty() {
        raw_interface_name.to_string()
    } else {
        fallback_system
    };
    let pretty_name = if !raw_desc.is_empty() {
        raw_desc.to_string()
    } else if !system_name.is_empty()
        && let Some(prefix) = raw_friendly
            .strip_suffix(')')
            .and_then(|s| s.strip_suffix(&system_name))
            .and_then(|s| s.strip_suffix(" ("))
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
    {
        prefix.to_string()
    } else if !fallback_pretty.is_empty() {
        fallback_pretty
    } else {
        fallback_name.to_string()
    };
    (pretty_name, system_name)
}

fn disambiguated_device_labels(items: &[(&str, &str)], mode: &str) -> Vec<String> {
    let normalized = normalize_audio_device_name_display(mode);
    if normalized != AUDIO_DEVICE_NAME_PRETTY {
        return items
            .iter()
            .map(|(pretty, system)| display_audio_device_name(pretty, system, normalized))
            .collect();
    }
    let mut counts = HashMap::<String, usize>::new();
    for (pretty, _) in items {
        *counts.entry(pretty.to_ascii_lowercase()).or_default() += 1;
    }
    items
        .iter()
        .map(|(pretty, system)| {
            let duplicate = counts
                .get(&pretty.to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let item_mode = if duplicate
                && !system.is_empty()
                && !system.eq_ignore_ascii_case(pretty)
            {
                AUDIO_DEVICE_NAME_BOTH
            } else {
                AUDIO_DEVICE_NAME_PRETTY
            };
            display_audio_device_name(pretty, system, item_mode)
        })
        .collect()
}

fn endpoint_property_string(
    store: &windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore,
    key: &windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY,
) -> Option<String> {
    let value = unsafe { store.GetValue(key).ok()? };
    let name = value.to_string();
    if name.is_empty() { None } else { Some(name) }
}

fn split_audio_device_name(name: &str) -> (String, String) {
    let trimmed = name.trim();
    if trimmed.ends_with(')') {
        if let Some(open_index) = trimmed.rfind(" (") {
            let pretty_name = trimmed[..open_index].trim();
            let system_name = trimmed[open_index + 2..trimmed.len() - 1].trim();
            if !pretty_name.is_empty() && !system_name.is_empty() {
                return (pretty_name.to_string(), system_name.to_string());
            }
        }
    }

    (trimmed.to_string(), trimmed.to_string())
}

fn display_audio_device_name(pretty_name: &str, system_name: &str, mode: &str) -> String {
    match normalize_audio_device_name_display(mode) {
        AUDIO_DEVICE_NAME_SYSTEM => system_name.to_string(),
        AUDIO_DEVICE_NAME_BOTH => {
            if pretty_name == system_name || system_name.is_empty() {
                pretty_name.to_string()
            } else {
                format!("{pretty_name} ({system_name})")
            }
        }
        _ => pretty_name.to_string(),
    }
}

fn normalize_audio_device_name_display(mode: &str) -> &'static str {
    match mode {
        AUDIO_DEVICE_NAME_SYSTEM => AUDIO_DEVICE_NAME_SYSTEM,
        AUDIO_DEVICE_NAME_BOTH => AUDIO_DEVICE_NAME_BOTH,
        _ => AUDIO_DEVICE_NAME_PRETTY,
    }
}

#[cfg(test)]
mod sound_cue_tests {
    use super::*;

    fn custom(id: &str, file: &str) -> CustomSound {
        CustomSound {
            id: id.into(),
            path: file.into(),
            original_file_name: file.into(),
        }
    }

    #[test]
    fn configured_cues_keep_only_the_first_exact_match_and_its_fallback() {
        let settings = SoundSettings {
            mute_theme: "blob".into(),
            unmute_theme: "custom:id".into(),
            custom_sounds: vec![custom("id", "first.wav"), custom("id", "second.wav")],
            volume: 37,
            ..Default::default()
        };
        let mute = SoundCue::configured(&settings, true).unwrap();
        let unmute = SoundCue::configured(&settings, false).unwrap();
        drop(settings);
        assert_eq!((mute.theme, mute.muted, mute.volume), ("blob", true, 37));
        assert!(mute.custom_path.is_none());
        assert!(!unmute.muted);
        assert_eq!(unmute.custom_path.as_deref(), Some(Path::new("first.wav")));
        assert_eq!(unmute.theme, SOUND_THEMES[0].id);
    }

    #[test]
    fn preview_ignores_enabled_and_does_not_normalize_custom_ids() {
        let settings = SoundSettings {
            enabled: false,
            custom_sounds: vec![custom("", "empty.wav"), custom("a:b", "colon.wav")],
            ..Default::default()
        };
        assert!(SoundCue::configured(&settings, true).is_none());
        assert!(SoundCue::hold(&settings, &HoldToMuteSettings::default(), true).is_none());
        for (selection, file) in [("custom:", "empty.wav"), ("custom:a:b", "colon.wav")] {
            let cue = SoundCue::resolve(selection, Some(&settings), false, 255);
            assert_eq!(cue.custom_path.as_deref(), Some(Path::new(file)));
            assert_eq!(cue.volume, 100);
        }
        for selection in ["custom:missing", "custom:a:b ", "CUSTOM:", "unknown"] {
            let cue = SoundCue::resolve(selection, Some(&settings), true, 0);
            assert!(cue.custom_path.is_none());
            assert_eq!(cue.theme, SOUND_THEMES[0].id);
            assert_eq!(cue.volume, 0);
        }
    }

    #[test]
    fn hold_overrides_are_directional_and_builtin_only() {
        let settings = SoundSettings {
            unmute_theme: "custom:id".into(),
            custom_sounds: vec![custom("id", "shared.wav")],
            ..Default::default()
        };
        let mut hold = HoldToMuteSettings {
            mute_theme_override: Some("ding".into()),
            volume_override: Some(150),
            ..Default::default()
        };
        let mute = SoundCue::hold(&settings, &hold, true).unwrap();
        assert_eq!((mute.theme, mute.volume), ("ding", 100));
        let release = SoundCue::hold(&settings, &hold, false).unwrap();
        assert_eq!(
            release.custom_path.as_deref(),
            Some(Path::new("shared.wav"))
        );
        assert_eq!(release.volume, 100);
        hold.unmute_theme_override = Some("custom:id".into());
        hold.volume_override = None;
        let release = SoundCue::hold(&settings, &hold, false).unwrap();
        assert!(release.custom_path.is_none());
        assert_eq!(release.theme, SOUND_THEMES[0].id);
        assert_eq!(release.volume, settings.volume);
        hold.play_sounds = false;
        assert!(SoundCue::hold(&settings, &hold, true).is_none());
    }

    #[test]
    fn volume_tick_uses_shared_library_and_full_level_independently_of_mic() {
        let library = SoundSettings {
            enabled: false,
            custom_sounds: vec![custom("id", "shared.wav")],
            ..Default::default()
        };
        let mut tick = SoundSettings {
            mute_theme: "custom:id".into(),
            custom_sounds: vec![custom("id", "local.wav")],
            volume: 0,
            ..Default::default()
        };
        let cue = SoundCue::volume_tick(true, &tick, &library).unwrap();
        assert!(cue.muted);
        assert_eq!(cue.volume, 100);
        assert_eq!(cue.custom_path.as_deref(), Some(Path::new("shared.wav")));
        assert!(SoundCue::volume_tick(false, &tick, &library).is_none());
        tick.enabled = false;
        assert!(SoundCue::volume_tick(true, &tick, &library).is_none());
    }
}

#[cfg(test)]
mod indicator_device_tests {
    use super::*;

    fn mute_hotkey(target: Option<&str>) -> HotkeyBinding {
        HotkeyBinding {
            target: target.map(str::to_string),
            ..HotkeyBinding::default()
        }
    }

    #[test]
    fn auto_follows_a_single_specific_mute_target() {
        let hotkeys = [mute_hotkey(Some("mic-a")), mute_hotkey(Some("mic-a"))];
        assert_eq!(
            indicator_device_id(INDICATOR_DEVICE_AUTO, &hotkeys).as_deref(),
            Some("mic-a")
        );
    }

    #[test]
    fn auto_falls_back_to_default_for_mixed_or_default_targets() {
        for hotkeys in [
            vec![mute_hotkey(Some("mic-a")), mute_hotkey(Some("mic-b"))],
            vec![mute_hotkey(Some("mic-a")), mute_hotkey(None)],
            vec![mute_hotkey(Some(HOTKEY_TARGET_ALL_MICROPHONES))],
            vec![],
        ] {
            assert_eq!(indicator_device_id(INDICATOR_DEVICE_AUTO, &hotkeys), None);
        }
    }

    #[test]
    fn auto_ignores_unbound_and_non_mute_hotkeys() {
        let mut unbound = mute_hotkey(None);
        unbound.shortcut = Shortcut::default();
        unbound.shortcut.vk = 0;
        unbound.shortcut.ctrl = false;
        unbound.shortcut.alt = false;
        let mut volume = mute_hotkey(Some("speaker"));
        volume.action = HotkeyAction::SetDefaultOutputDevice;
        let hotkeys = [unbound, volume, mute_hotkey(Some("mic-a"))];
        assert_eq!(
            indicator_device_id(INDICATOR_DEVICE_AUTO, &hotkeys).as_deref(),
            Some("mic-a")
        );
    }

    #[test]
    fn explicit_choices_override_hotkeys() {
        let hotkeys = [mute_hotkey(Some("mic-a"))];
        assert_eq!(indicator_device_id(INDICATOR_DEVICE_DEFAULT, &hotkeys), None);
        assert_eq!(
            indicator_device_id("mic-b", &hotkeys).as_deref(),
            Some("mic-b")
        );
    }
}

#[cfg(test)]
mod mute_readback_tests {
    use super::*;

    #[test]
    fn immediate_match_skips_fresh_activation() {
        let mut fresh_called = false;
        let confirmed = verify_mute_readback(
            true,
            || Ok(true),
            || {
                fresh_called = true;
                Ok(false)
            },
        )
        .unwrap();
        assert!(confirmed);
        assert!(!fresh_called);
    }

    #[test]
    fn stale_same_activation_uses_fresh_activation() {
        let confirmed = verify_mute_readback(true, || Ok(false), || Ok(true)).unwrap();
        assert!(confirmed);
    }

    #[test]
    fn mismatch_on_both_activations_defers_to_worker() {
        let confirmed = verify_mute_readback(false, || Ok(true), || Ok(true)).unwrap();
        assert!(!confirmed);
    }

    #[test]
    fn readback_errors_propagate() {
        let err_same = verify_mute_readback(
            true,
            || anyhow::bail!("same read failed"),
            || Ok(true),
        )
        .unwrap_err();
        assert!(err_same.to_string().contains("same read failed"));

        let err_fresh = verify_mute_readback(
            true,
            || Ok(false),
            || anyhow::bail!("fresh read failed"),
        )
        .unwrap_err();
        assert!(err_fresh.to_string().contains("fresh read failed"));
    }

    #[test]
    fn resolve_effective_mute_keeps_optimistic_until_hardware_matches() {
        assert_eq!(resolve_effective_mute(true, Some(false)), (false, false));
        assert_eq!(resolve_effective_mute(false, Some(true)), (true, false));
        assert_eq!(resolve_effective_mute(false, Some(false)), (false, true));
        assert_eq!(resolve_effective_mute(true, Some(true)), (true, true));
        assert_eq!(resolve_effective_mute(true, None), (true, false));
        assert_eq!(resolve_effective_mute(false, None), (false, false));
    }

    #[test]
    fn device_display_names_handle_nested_parens_and_empty_desc() {
        assert_eq!(
            resolve_device_display_names(
                "Headset (AirPods Pro (2nd gen) Hands-Free)",
                "",
                "AirPods Pro (2nd gen) Hands-Free",
                "Microphone",
            ),
            (
                "Headset".to_string(),
                "AirPods Pro (2nd gen) Hands-Free".to_string()
            )
        );
        assert_eq!(
            resolve_device_display_names(
                "Sony WF (WF-1000XM5)",
                "",
                "WF-1000XM5",
                "Speaker",
            ),
            ("Sony WF".to_string(), "WF-1000XM5".to_string())
        );
        assert_eq!(
            resolve_device_display_names("", "", "", "Speaker"),
            ("Speaker".to_string(), String::new())
        );
    }

    #[test]
    fn disambiguated_device_labels_append_adapter_only_on_pretty_collisions() {
        let items = [
            ("Headset", "WF-1000XM5 Hands-Free"),
            ("Headset", "HUAWEI FreeBuds 5i Hands-Free"),
            ("Fifine", "2- fifine Microphone"),
        ];
        assert_eq!(
            disambiguated_device_labels(&items, AUDIO_DEVICE_NAME_PRETTY),
            vec![
                "Headset (WF-1000XM5 Hands-Free)",
                "Headset (HUAWEI FreeBuds 5i Hands-Free)",
                "Fifine",
            ]
        );
        assert_eq!(
            disambiguated_device_labels(&items, AUDIO_DEVICE_NAME_SYSTEM),
            vec![
                "WF-1000XM5 Hands-Free",
                "HUAWEI FreeBuds 5i Hands-Free",
                "2- fifine Microphone",
            ]
        );
    }
}
