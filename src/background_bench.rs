//! Driven only by scripts/measure-background.py. No application startup or device services.
use super::*;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GWL_EXSTYLE, GetWindowLongW, GetWindowThreadProcessId, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetThreadDesktop(id: u32) -> isize;
    fn GetUserObjectInformationW(
        handle: isize,
        index: i32,
        buffer: *mut c_void,
        bytes: u32,
        needed: *mut u32,
    ) -> i32;
}

fn check_desktop() -> Result<()> {
    let expected = std::env::var("SILENCE_BENCH_DESKTOP")?;
    anyhow::ensure!(
        expected
            .strip_prefix("SilenceBench-")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    );
    let root = std::env::current_dir()?;
    anyhow::ensure!(root.ends_with(&expected));
    for name in ["APPDATA", "LOCALAPPDATA"] {
        anyhow::ensure!(std::env::var_os(name).as_deref() == Some(root.as_os_str()));
    }
    let mut name = [0u16; 64];
    let mut needed = 0;
    unsafe {
        let desk = GetThreadDesktop(GetCurrentThreadId());
        anyhow::ensure!(
            desk != 0
                && GetUserObjectInformationW(
                    desk,
                    2,
                    name.as_mut_ptr().cast(),
                    size_of::<[u16; 64]>() as u32,
                    &mut needed,
                ) != 0
        );
    }
    anyhow::ensure!(
        name.split(|&v| v == 0)
            .next()
            .unwrap()
            .iter()
            .copied()
            .eq(expected.encode_utf16())
    );
    Ok(())
}

// The only visible no-activate tool windows in this process are the two overlays.
fn count_windows() -> usize {
    let mut after = HWND::default();
    let mut count = 0;
    unsafe {
        // An unused private desktop may not have a single top-level window.
        while let Ok(hwnd) = FindWindowExW(None, after, PCWSTR::null(), PCWSTR::null()) {
            after = hwnd;
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let flags = (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW).0;
            if pid == std::process::id()
                && IsWindowVisible(hwnd).as_bool()
                && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & flags == flags
            {
                count += 1;
            }
        }
    }
    count
}

fn wait_for(mic: bool, osd: bool) -> Result<()> {
    let start = Instant::now();
    loop {
        let count = count_windows();
        if count == mic as usize + osd as usize && volume_osd::visible_hwnd().is_some() == osd {
            return Ok(());
        }
        anyhow::ensure!(
            start.elapsed().as_secs() < 10,
            "timeout mic={mic} osd={osd}, visible={count}"
        );
        thread::sleep(Duration::from_millis(15));
    }
}

fn phase(name: &str, latency: u128, ms: u64) -> Result<()> {
    fs::write("phase", format!("{name},{latency}\n"))?;
    thread::sleep(Duration::from_millis(ms));
    Ok(())
}

#[test]
#[ignore = "requires an isolated desktop and scratch APPDATA"]
fn overlays() -> Result<()> {
    check_desktop()?;
    if let Err(error) = measure() {
        fs::write("failure", format!("{error:#}"))?;
        return Err(error);
    }
    Ok(())
}

fn measure() -> Result<()> {
    set_dpi_awareness();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .context("initialize test COM")?
    };
    let overlay = {
        let mut app = STATE.lock().unwrap();
        app.modules.microphone = true;
        app.modules.volume = true;
        app.muted = Some(false);
        app.overlay.enabled = true;
        app.overlay.visibility = "WhenMuted".into();
        app.overlay.behaviour = "PassThrough".into();
        app.overlay.theme = "Neon".into();
        app.overlay.fade_on_hover = false;
        app.volume.osd.enabled = true;
        app.volume.osd.duration_ms = 3000;
        app.volume.osd.fade_on_hover = false;
        app.volume.music.enabled = false;
        app.overlay.clone()
    };
    native_overlay::init(unsafe { GetModuleHandleW(None)? }.into(), false, &overlay)
        .context("initialize test overlay")?;
    apply_overlay_visibility();
    // On the original eager-start revision only, uncomment the next line:
    // prewarm_volume_ui();
    wait_for(false, false)?;
    phase("idle_before", 0, 4000)?;
    for (mic, osd, idle) in [
        ("mic", "both", "idle_after"),
        ("mic_repeat", "both_repeat", "idle_repeat"),
    ] {
        wait_for(false, false)?;
        phase("show_mic", 0, 0)?;
        let start = Instant::now();
        STATE.lock().unwrap().muted = Some(true);
        apply_overlay_visibility();
        wait_for(true, false)?;
        phase(mic, start.elapsed().as_millis(), 1000)?;
        phase("show_osd", 0, 0)?;
        let start = Instant::now();
        show_volume_osd(volume_osd::VolumeOsdContent::Level {
            percent: 65,
            muted: false,
        });
        wait_for(true, true)?;
        phase(osd, start.elapsed().as_millis(), 1200)?;
        wait_for(true, true)?;
        phase("hide", 0, 0)?;
        volume_osd::volume_osd_hide();
        STATE.lock().unwrap().muted = Some(false);
        apply_overlay_visibility();
        wait_for(false, false)?;
        phase(idle, 0, 25000)?;
        wait_for(false, false)?;
    }
    phase("done", 0, 500)
}
