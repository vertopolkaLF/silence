// Shell_NotifyIconW copies the icon synchronously. Only private handles belong here.
struct OwnedTrayIcon(HICON);

impl Drop for OwnedTrayIcon {
    fn drop(&mut self) {
        unsafe { let _ = DestroyIcon(self.0); }
    }
}

struct TrayBitmap(HBITMAP);

impl Drop for TrayBitmap {
    fn drop(&mut self) {
        unsafe { let _ = DeleteObject(self.0); }
    }
}

fn add_tray_icon(hwnd: HWND) -> Result<()> {
    if !microphone_module_enabled() {
        unsafe {
            let _ = KillTimer(hwnd, ID_TRAY_ADD_RETRY_TIMER);
        }
        return Ok(());
    }
    if TRAY_ICON_ADDED.load(Ordering::Relaxed) {
        return Ok(());
    }

    let (config, muted, mic_in_use) = {
        let state = STATE.lock().unwrap();
        (state.tray_icon.clone(), state.muted, state.mic_in_use)
    };
    let owned = muted
        .and_then(|muted| load_tray_icon(&config, muted, mic_in_use))
        .or_else(load_app_icon);
    // LoadIconW returns a shared system icon. Never put it in OwnedTrayIcon.
    let icon = owned.as_ref().map(|icon| icon.0)
        .or_else(|| unsafe { LoadIconW(None, IDI_APPLICATION).ok() });
    let icon = icon.context("load tray icon")?;
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ID_TRAY,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    write_packed_wide_buf(std::ptr::addr_of_mut!(nid.szTip), "silence!");
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            TRAY_ICON_ADDED.store(true, Ordering::Relaxed);
            let _ = KillTimer(hwnd, ID_TRAY_ADD_RETRY_TIMER);
        } else {
            let _ = SetTimer(hwnd, ID_TRAY_ADD_RETRY_TIMER, TRAY_ADD_RETRY_MS, None);
            return Ok(());
        }
    }
    drop(owned);
    refresh_tray_icon();
    Ok(())
}

fn refresh_tray_icon() {
    if !TRAY_ICON_ADDED.load(Ordering::Relaxed) {
        return;
    }

    let (hwnd, muted, mic_in_use, config) = {
        let state = STATE.lock().unwrap();
        if state.hwnd.0.is_null() {
            return;
        }
        (
            state.hwnd,
            state.muted,
            state.mic_in_use,
            state.tray_icon.clone(),
        )
    };
    let Some(icon) = muted
        .and_then(|muted| load_tray_icon(&config, muted, mic_in_use))
        .or_else(load_app_icon)
    else {
        refresh_tray_tip();
        return;
    };
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ID_TRAY,
        uFlags: NIF_ICON,
        hIcon: icon.0,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
    refresh_tray_tip();
}

fn load_tray_icon(config: &TrayIconConfig, muted: bool, mic_in_use: bool) -> Option<OwnedTrayIcon> {
    match config.variant.as_str() {
        "StatusMic" => create_status_mic_icon(config, muted, mic_in_use),
        "ColorDot" => create_color_dot_icon(config, muted, mic_in_use),
        _ => create_badged_app_icon(config, mic_in_use).or_else(load_app_icon),
    }
}

fn load_app_icon() -> Option<OwnedTrayIcon> {
    let icon_bytes = include_bytes!("../../assets/app.ico");
    let image = best_ico_image(icon_bytes, 16)?;
    unsafe {
        CreateIconFromResourceEx(image, true, ICON_RESOURCE_VERSION, 0, 0, LR_DEFAULTSIZE).ok().map(OwnedTrayIcon)
    }
}

fn create_badged_app_icon(config: &TrayIconConfig, mic_in_use: bool) -> Option<OwnedTrayIcon> {
    if !config.show_mic_in_use || !mic_in_use {
        return load_app_icon();
    }

    let icon = load_app_icon()?;
    let mut pixels = icon_pixels(icon.0, 32, 32)?;
    draw_mic_in_use_badge(&mut pixels, 32, config, mic_in_use);
    create_argb_icon(32, 32, &pixels).map(OwnedTrayIcon)
}

fn icon_pixels(icon: HICON, width: i32, height: i32) -> Option<Vec<u8>> {
    if width <= 0 || height <= 0 {
        return None;
    }

    let mut bits: *mut c_void = null_mut();
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let bitmap = TrayBitmap(unsafe {
        CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?
    });
    if bits.is_null() {
        return None;
    }
    draw_tray_bitmap(bitmap.0, icon, width, height)?;
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::GdiFlush();
        Some(std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize).to_vec())
    }
}

fn draw_tray_bitmap(bitmap: HBITMAP, icon: HICON, width: i32, height: i32) -> Option<()> {
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let previous = SelectObject(hdc, bitmap);
        let drawn = !previous.is_invalid()
            && DrawIconEx(hdc, 0, 0, icon, width, height, 0, None, DI_NORMAL).is_ok();
        // The memory DC is private and disposable. Deleting it deselects the DIB.
        let _ = DeleteDC(hdc);
        drawn.then_some(())
    }
}

// Cache only the two silhouettes. Theme colors and the in-use badge can change on every refresh.
#[derive(Default)]
struct StatusMicMasks {
    pair_id: &'static str,
    masks: [Option<std::sync::Arc<[u8]>>; 2],
}

impl StatusMicMasks {
    fn get(&mut self, id: &str, muted: bool) -> Option<std::sync::Arc<[u8]>> {
        let pair = crate::overlay_icons::overlay_icon_pair(id);
        if self.pair_id != pair.id {
            self.pair_id = pair.id;
            self.masks = [None, None];
        }
        let slot = &mut self.masks[usize::from(muted)];
        if slot.is_none() {
            let svg = if muted {
                pair.muted_svg
            } else {
                pair.unmuted_svg
            };
            let alpha = render_svg_alpha(svg, 64)?;
            *slot = Some(fit_alpha_mask(&alpha, 64, 64, 32, 30)?.into());
        }
        slot.clone()
    }
}

static STATUS_MIC_MASKS: Lazy<Mutex<StatusMicMasks>> =
    Lazy::new(|| Mutex::new(StatusMicMasks::default()));

fn create_status_mic_icon(config: &TrayIconConfig, muted: bool, mic_in_use: bool) -> Option<OwnedTrayIcon> {
    let color = match config.status_style.as_str() {
        "Monochrome" => {
            if windows_uses_light_system_theme() {
                (0, 0, 0)
            } else {
                (245, 245, 245)
            }
        }
        "SystemColor" => WindowsAccent::load().fill(windows_uses_light_system_theme()),
        _ => state_accent(muted),
    };
    let mask = STATUS_MIC_MASKS
        .lock()
        .unwrap()
        .get(&config.icon_pair, muted)?;
    let mut pixels = vec![0u8; 32 * 32 * 4];
    for (index, &alpha) in mask.iter().enumerate() {
        let offset = index * 4;
        pixels[offset] = color.2;
        pixels[offset + 1] = color.1;
        pixels[offset + 2] = color.0;
        pixels[offset + 3] = alpha;
    }
    draw_mic_in_use_badge(&mut pixels, 32, config, mic_in_use);
    create_argb_icon(32, 32, &pixels).map(OwnedTrayIcon)
}

fn create_color_dot_icon(config: &TrayIconConfig, muted: bool, mic_in_use: bool) -> Option<OwnedTrayIcon> {
    let color = state_accent(muted);
    let size = 32usize;
    let center = (size as f64 - 1.0) / 2.0;
    let radius = 13.25;
    let feather = 1.25;
    let mut pixels = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let distance = ((x as f64 - center).powi(2) + (y as f64 - center).powi(2)).sqrt();
            let alpha = ((radius + feather - distance) / feather).clamp(0.0, 1.0);
            let offset = (y * size + x) * 4;
            pixels[offset] = color.2;
            pixels[offset + 1] = color.1;
            pixels[offset + 2] = color.0;
            pixels[offset + 3] = (alpha * 255.0).round() as u8;
        }
    }
    draw_mic_in_use_badge(&mut pixels, size, config, mic_in_use);
    create_argb_icon(size as i32, size as i32, &pixels).map(OwnedTrayIcon)
}

fn draw_mic_in_use_badge(
    pixels: &mut [u8],
    size: usize,
    config: &TrayIconConfig,
    mic_in_use: bool,
) {
    if !config.show_mic_in_use || !mic_in_use || size == 0 || pixels.len() < size * size * 4 {
        return;
    }

    let light_theme = windows_uses_light_system_theme();
    let accent = if config.status_style == "SystemColor" {
        if light_theme { (0, 0, 0) } else { (255, 255, 255) }
    } else {
        WindowsAccent::load().fill(light_theme)
    };
    let backing = if light_theme {
        (255, 255, 255)
    } else {
        (18, 18, 18)
    };
    let center_x = size as f64 - 6.5;
    let center_y = size as f64 - 6.5;
    let ring_radius = 7.75;
    let dot_radius = 5.5;

    for y in 0..size {
        for x in 0..size {
            let distance = ((x as f64 + 0.5 - center_x).powi(2)
                + (y as f64 + 0.5 - center_y).powi(2))
            .sqrt();
            let color = if distance <= dot_radius {
                Some(accent)
            } else if distance <= ring_radius {
                Some(backing)
            } else {
                None
            };
            if let Some((r, g, b)) = color {
                let offset = (y * size + x) * 4;
                pixels[offset] = b;
                pixels[offset + 1] = g;
                pixels[offset + 2] = r;
                pixels[offset + 3] = 255;
            }
        }
    }
}

fn render_svg_alpha(svg: &str, size: u32) -> Option<Vec<u8>> {
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()?;
    let svg_size = tree.size().to_int_size();
    let scale = (size as f32 / svg_size.width() as f32).min(size as f32 / svg_size.height() as f32);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(
        pixmap
            .take_demultiplied()
            .chunks_exact(4)
            .map(|pixel| pixel[3])
            .collect(),
    )
}

fn fit_alpha_mask(
    mask: &[u8],
    source_width: usize,
    source_height: usize,
    target_size: usize,
    content_size: usize,
) -> Option<Vec<u8>> {
    if source_width == 0
        || source_height == 0
        || target_size == 0
        || content_size == 0
        || mask.len() < source_width * source_height
    {
        return None;
    }

    let mut min_x = source_width;
    let mut min_y = source_height;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for y in 0..source_height {
        for x in 0..source_width {
            if mask[y * source_width + x] == 0 {
                continue;
            }
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if min_x > max_x || min_y > max_y {
        return Some(vec![0; target_size * target_size]);
    }

    let bounds_width = max_x - min_x + 1;
    let bounds_height = max_y - min_y + 1;
    let fitted_width = if bounds_width >= bounds_height {
        content_size
    } else {
        ((bounds_width as f64 / bounds_height as f64) * content_size as f64)
            .round()
            .max(1.0) as usize
    };
    let fitted_height = if bounds_height >= bounds_width {
        content_size
    } else {
        ((bounds_height as f64 / bounds_width as f64) * content_size as f64)
            .round()
            .max(1.0) as usize
    };
    let offset_x = (target_size.saturating_sub(fitted_width)) / 2;
    let offset_y = (target_size.saturating_sub(fitted_height)) / 2;
    let mut fitted = vec![0; target_size * target_size];

    for y in 0..fitted_height {
        for x in 0..fitted_width {
            let source_x = min_x
                + ((x as f64 + 0.5) * bounds_width as f64 / fitted_width as f64)
                    .floor()
                    .min((bounds_width - 1) as f64) as usize;
            let source_y = min_y
                + ((y as f64 + 0.5) * bounds_height as f64 / fitted_height as f64)
                    .floor()
                    .min((bounds_height - 1) as f64) as usize;
            fitted[(offset_y + y) * target_size + offset_x + x] =
                mask[source_y * source_width + source_x];
        }
    }

    Some(fitted)
}

fn create_argb_icon(width: i32, height: i32, pixels: &[u8]) -> Option<HICON> {
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    if w == 0 || h == 0 || pixels.len() < w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    // CreateIcon requires WORD-aligned monochrome scanlines, including at 20/24 px DPI.
    let and_mask = vec![0u8; w.div_ceil(16) * 2 * h];
    unsafe {
        CreateIcon(
            None,
            width,
            height,
            1,
            32,
            and_mask.as_ptr(),
            pixels.as_ptr(),
        )
        .ok()
    }
}

fn create_argb_bitmap(width: i32, height: i32, pixels: &[u8]) -> Option<HBITMAP> {
    if width <= 0 || height <= 0 || pixels.len() < (width * height * 4) as usize {
        return None;
    }

    let mut bits: *mut c_void = null_mut();
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let bitmap = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()? };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(bitmap);
        }
        return None;
    }

    unsafe {
        let target = std::slice::from_raw_parts_mut(bits as *mut u8, (width * height * 4) as usize);
        for (source, target) in pixels.chunks_exact(4).zip(target.chunks_exact_mut(4)) {
            let alpha = source[3] as u16;
            target[0] = ((source[0] as u16 * alpha) / 255) as u8;
            target[1] = ((source[1] as u16 * alpha) / 255) as u8;
            target[2] = ((source[2] as u16 * alpha) / 255) as u8;
            target[3] = source[3];
        }
    }
    Some(bitmap)
}

fn create_menu_app_bitmap() -> Option<HBITMAP> {
    let icon = load_app_icon()?;
    create_menu_icon_bitmap(icon.0)
}

fn create_menu_process_bitmap(path: &Path) -> Option<HBITMAP> {
    let path_w = wide(&path.display().to_string());
    let mut small_icon = HICON::default();
    let extracted =
        unsafe { ExtractIconExW(PCWSTR(path_w.as_ptr()), 0, None, Some(&mut small_icon), 1) };
    if small_icon.is_invalid() {
        return None;
    }
    let icon = OwnedTrayIcon(small_icon);
    if extracted != 1 {
        return None;
    }
    create_menu_icon_bitmap(icon.0)
}

fn create_menu_icon_bitmap(icon: HICON) -> Option<HBITMAP> {
    let size = 16;
    let mut bits: *mut c_void = null_mut();
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size,
        biHeight: -size,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    unsafe {
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(bitmap);
            return None;
        }

        std::ptr::write_bytes(bits as *mut u8, 0, (size * size * 4) as usize);
        if draw_tray_bitmap(bitmap, icon, size, size).is_none() {
            let _ = DeleteObject(bitmap);
            return None;
        }
        Some(bitmap)
    }
}

fn create_menu_svg_bitmap(svg: &str, color: (u8, u8, u8)) -> Option<HBITMAP> {
    let size = 16usize;
    let mask = render_svg_alpha(svg, 64)?;
    let mask = fit_alpha_mask(&mask, 64, 64, size, 14)?;
    let mut pixels = vec![0u8; size * size * 4];
    for (index, alpha) in mask.into_iter().enumerate() {
        let offset = index * 4;
        pixels[offset] = color.2;
        pixels[offset + 1] = color.1;
        pixels[offset + 2] = color.0;
        pixels[offset + 3] = alpha;
    }
    create_argb_bitmap(size as i32, size as i32, &pixels)
}

fn best_ico_image(bytes: &[u8], target: u32) -> Option<&[u8]> {
    if bytes.len() < 6 || u16::from_le_bytes([bytes[2], bytes[3]]) != 1 {
        return None;
    }

    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let mut best: Option<(u32, usize, usize)> = None;
    for index in 0..count {
        let offset = 6 + index * 16;
        if offset + 16 > bytes.len() {
            return None;
        }

        let width = if bytes[offset] == 0 {
            256
        } else {
            bytes[offset] as u32
        };
        let size = u32::from_le_bytes([
            bytes[offset + 8],
            bytes[offset + 9],
            bytes[offset + 10],
            bytes[offset + 11],
        ]) as usize;
        let image_offset = u32::from_le_bytes([
            bytes[offset + 12],
            bytes[offset + 13],
            bytes[offset + 14],
            bytes[offset + 15],
        ]) as usize;
        if image_offset + size > bytes.len() {
            continue;
        }

        let score = width.abs_diff(target);
        if best
            .map(|(best_score, best_size, _)| {
                score < best_score || (score == best_score && size > best_size)
            })
            .unwrap_or(true)
        {
            best = Some((score, size, image_offset));
        }
    }

    let (_, size, image_offset) = best?;
    Some(&bytes[image_offset..image_offset + size])
}

fn refresh_tray_tip() {
    let state = STATE.lock().unwrap();
    if state.hwnd.0.is_null() {
        return;
    }
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: state.hwnd,
        uID: ID_TRAY,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    let primary_shortcut = state
        .hotkeys
        .iter()
        .find(|hotkey| hotkey.action == HotkeyAction::ToggleMute)
        .map(|hotkey| hotkey.shortcut.display())
        .unwrap_or_else(|| "no hotkey".to_string());
    let tip = match state.muted {
        Some(true) => format!("silence!: microphone muted ({primary_shortcut})"),
        Some(false) => format!("silence!: microphone on ({primary_shortcut})"),
        None => "silence!: indicator microphone unavailable".to_string(),
    };
    drop(state);
    write_packed_wide_buf(std::ptr::addr_of_mut!(nid.szTip), &tip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn remove_tray_icon() {
    let hwnd = STATE.lock().unwrap().hwnd;
    if hwnd.0.is_null() {
        return;
    }
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ID_TRAY,
        ..Default::default()
    };
    unsafe {
        let _ = KillTimer(hwnd, ID_TRAY_ADD_RETRY_TIMER);
        let _ = KillTimer(hwnd, ID_TRAY_CLICK_TIMER);
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
    TRAY_ICON_ADDED.store(false, Ordering::Relaxed);
}

fn tray_double_click_disabled() -> bool {
    STATE
        .lock()
        .unwrap()
        .advanced
        .disable_tray_double_click_settings
}

fn handle_tray_left_click(hwnd: HWND) {
    if SUPPRESS_NEXT_TRAY_LBUTTON_UP.swap(false, Ordering::SeqCst) {
        return;
    }

    if tray_double_click_disabled() {
        toggle_mute();
        return;
    }

    unsafe {
        let _ = KillTimer(hwnd, ID_TRAY_CLICK_TIMER);
        let _ = SetTimer(hwnd, ID_TRAY_CLICK_TIMER, TRAY_DOUBLE_CLICK_DELAY_MS, None);
    }
}

fn handle_tray_double_click(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(hwnd, ID_TRAY_CLICK_TIMER);
    }

    if !tray_double_click_disabled() {
        SUPPRESS_NEXT_TRAY_LBUTTON_UP.store(true, Ordering::SeqCst);
        open_settings_window();
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == *TASKBAR_CREATED_MESSAGE {
        TRAY_ICON_ADDED.store(false, Ordering::Relaxed);
        VOLUME_TRAY_ADDED.store(false, Ordering::Relaxed);
        bt_media::on_taskbar_created(hwnd);
        let _ = add_tray_icon(hwnd);
        add_volume_tray_icon(hwnd);
        // The volume icon is added separately and should call
        // `refresh_wheel_targets` again after its own NIM_ADD. This pass still
        // picks up taskbar rects when that icon is missing.
        if wheel_targets_refresh_wanted() {
            refresh_wheel_targets();
        }
        return LRESULT(0);
    }
    if msg == *SHELLHOOK_MESSAGE {
        if let Some(event) = bt_media::handle_shell_hook(wparam, lparam) {
            handle_bt_media_event(event);
        }
        return LRESULT(0);
    }

    match msg {
        WM_TRAY => {
            match lparam.0 as u32 {
                WM_RBUTTONUP => start_tray_menu(hwnd, TrayMenu::Microphone),
                WM_LBUTTONUP => handle_tray_left_click(hwnd),
                WM_LBUTTONDBLCLK => handle_tray_double_click(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_VOLUME_TRAY => {
            handle_volume_tray_message(hwnd, lparam.0 as u32);
            LRESULT(0)
        }
        WM_DUAL_OUTPUT => LRESULT(dual_output::message(wparam.0, lparam.0)),
        WM_VOLUME_OSD_POSITIONING => {
            set_volume_osd_positioning(wparam.0 != 0);
            LRESULT(0)
        }
        WM_VOLUME_OSD_MOVED => {
            save_moved_volume_osd();
            LRESULT(0)
        }
        WM_VOLUME_POPUP => {
            handle_volume_popup_request(wparam.0, lparam.0);
            LRESULT(0)
        }
        WM_TRAY_SELECTION => {
            let selection = TRAY_MENU.lock().unwrap().take_selection();
            match selection {
                Some(TraySelection::Mute(id, muted)) => set_mute_target(Some(&id), muted),
                Some(TraySelection::Device(command)) => handle_tray_device_command(command),
                Some(TraySelection::Microphone(id)) => handle_tray_menu_command(id),
                Some(TraySelection::Volume(id)) => handle_volume_tray_menu_command(id),
                None => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == ID_STATE_TIMER {
                refresh_runtime_state();
            } else if wparam.0 == ID_OVERLAY_HIDE_TIMER {
                expire_temporary_overlay(hwnd);
            } else if wparam.0 == ID_MUTE_FAILURE_TIMER {
                expire_mute_failure_notice();
            } else if wparam.0 == ID_OVERLAY_DRAG_TIMER {
                if let Some((x, y)) = native_overlay::process_drag() {
                    save_overlay_position(x, y);
                }
            } else if wparam.0 == ID_TRAY_CLICK_TIMER {
                let _ = unsafe { KillTimer(hwnd, ID_TRAY_CLICK_TIMER) };
                toggle_mute();
            } else if wparam.0 == ID_TRAY_ADD_RETRY_TIMER {
                let _ = add_tray_icon(hwnd);
            } else if wparam.0 == ID_WHEEL_REFRESH_TIMER {
                if wheel_targets_refresh_wanted() {
                    refresh_wheel_targets();
                }
            } else if wparam.0 == ID_HOOK_HEALTH_TIMER {
                maintain_low_level_hooks();
                check_volume_osd_positioning();
            } else if wparam.0 == ID_LOCK_KEY_TIMER {
                let _ = unsafe { KillTimer(hwnd, ID_LOCK_KEY_TIMER) };
                check_lock_keys();
            } else if wparam.0 == ID_VOLUME_SOUND_TIMER {
                let _ = unsafe { KillTimer(hwnd, ID_VOLUME_SOUND_TIMER) };
                play_debounced_volume_change_sound();
            } else if wparam.0 == ID_VOLUME_TRAY_CLICK_TIMER {
                let _ = unsafe { KillTimer(hwnd, ID_VOLUME_TRAY_CLICK_TIMER) };
                let action = STATE.lock().unwrap().volume.clicks.left;
                run_volume_click_action(action);
            } else if wparam.0 == ID_VOLUME_TRAY_ADD_RETRY_TIMER {
                add_volume_tray_icon(hwnd);
            } else if wparam.0 == ID_NATIVE_OSD_RESTORE_TIMER {
                bt_media::restore_native_osd(hwnd);
            } else if wparam.0 == ID_NATIVE_OSD_RETRY_TIMER {
                bt_media::on_retry_timer(hwnd);
            } else if wparam.0 == ID_EXTERNAL_VOLUME_LIMIT_TIMER {
                let _ = unsafe { KillTimer(hwnd, ID_EXTERNAL_VOLUME_LIMIT_TIMER) };
                on_output_volume_at_limit();
            }
            LRESULT(0)
        }
        WM_INPUT_DEVICE_CHANGE => {
            bt_media::forget_raw_input_device(lparam);
            LRESULT(0)
        }
        WM_INPUT => {
            for event in bt_media::handle_raw_input(lparam) {
                handle_bt_media_event(event);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TOGGLE_MUTE => {
            toggle_mute();
            LRESULT(0)
        }
        WM_OVERLAY_ACTION => {
            native_overlay::drain_actions();
            LRESULT(0)
        }
        WM_MUTE_FAILED => {
            show_mute_failure_notice(wparam.0, lparam.0);
            LRESULT(0)
        }
        WM_MUTE => {
            set_mute_target(None, true);
            LRESULT(0)
        }
        WM_UNMUTE => {
            set_mute_target(None, false);
            LRESULT(0)
        }
        WM_OPEN_SETTINGS => {
            launch_settings_window(Some("--about"));
            LRESULT(0)
        }
        WM_UPDATE_NOW => {
            open_update_settings();
            LRESULT(0)
        }
        WM_EXIT_ALL => {
            exit_all_processes();
            LRESULT(0)
        }
        WM_WHATS_NEW => {
            open_last_update_release();
            LRESULT(0)
        }
        WM_AUDIO_MUTE_STATE_CHANGED => {
            refresh_mute_state();
            LRESULT(0)
        }
        WM_CONFIG_CHANGED => {
            reload_config_if_changed();
            LRESULT(0)
        }
        WM_AUDIO_ENDPOINT_CHANGED => {
            retry_hold_remutes(true);
            ensure_audio_notification_registration();
            refresh_mute_state();
            audio_endpoints_changed_in_background();
            refresh_output_names();
            LRESULT(0)
        }
        WM_OUTPUT_NAMES_CHANGED => {
            refresh_output_names();
            LRESULT(0)
        }
        WM_OUTPUT_VOLUME_CHANGED => {
            handle_output_volume_message(wparam, lparam);
            LRESULT(0)
        }
        WM_OUTPUT_DEVICE_CHANGED => {
            handle_output_device_changed();
            LRESULT(0)
        }
        WM_VOLUME_WHEEL => {
            handle_volume_wheel_message(wparam.0 as i16);
            LRESULT(0)
        }
        WM_VOLUME_MEDIA_KEY => {
            handle_volume_media_key(wparam.0);
            LRESULT(0)
        }
        WM_MIC_IN_USE => {
            apply_mic_in_use(wparam.0 != 0);
            LRESULT(0)
        }
        WM_HOOK_ACTIONS => {
            run_hook_actions();
            LRESULT(0)
        }
        WM_LOCK_KEY => {
            // Restarted by every event, so a press and its release read once.
            let _ = unsafe { SetTimer(hwnd, ID_LOCK_KEY_TIMER, LOCK_KEY_SETTLE_MS, None) };
            LRESULT(0)
        }
        WM_OVERLAY_POSITIONING => {
            if !microphone_module_enabled() {
                native_overlay::hide();
                return LRESULT(0);
            }
            let active = wparam.0 != 0;
            if let Some((x, y)) = native_overlay::set_positioning(active) {
                save_overlay_position(x, y);
            }
            unsafe {
                if active {
                    STATE.lock().unwrap().overlay_visible_until = None;
                    let _ = KillTimer(hwnd, ID_OVERLAY_HIDE_TIMER);
                    let _ = SetTimer(hwnd, ID_OVERLAY_DRAG_TIMER, 16, None);
                } else {
                    let _ = KillTimer(hwnd, ID_OVERLAY_DRAG_TIMER);
                    apply_overlay_visibility();
                }
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            native_overlay::reposition();
            if wheel_targets_refresh_wanted() {
                refresh_wheel_targets();
            }
            refresh_volume_tray();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if wheel_targets_refresh_wanted() {
                refresh_wheel_targets();
            }
            refresh_volume_tray();
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            refresh_tray_icon();
            refresh_volume_tray();
            LRESULT(0)
        }
        WM_ENDSESSION if wparam.0 != 0 => {
            release_all_hold_hotkeys();
            let _ = restore_all_premute_capture_volumes();
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

enum TrayMenu {
    Microphone,
    Volume,
}

enum TraySelection {
    Mute(String, bool),
    Device(TrayDeviceCommand),
    Microphone(usize),
    Volume(usize),
}

enum TrayMenuState {
    Idle,
    Open,
    Selected(TraySelection),
}

impl TrayMenuState {
    fn begin(&mut self) -> bool {
        if !matches!(self, Self::Idle) {
            return false;
        }
        *self = Self::Open;
        true
    }

    fn finish(&mut self, selection: Option<TraySelection>, notify: impl FnOnce() -> bool) {
        *self = match selection {
            Some(command) if notify() => Self::Selected(command),
            _ => Self::Idle,
        };
    }

    fn take_selection(&mut self) -> Option<TraySelection> {
        match std::mem::replace(self, Self::Idle) {
            Self::Selected(command) => Some(command),
            previous => {
                *self = previous;
                None
            }
        }
    }
}

static TRAY_MENU: Mutex<TrayMenuState> = Mutex::new(TrayMenuState::Idle);

// TrackPopupMenu pumps a nested message loop. Keep its window and queue separate
// from the global input hooks, audio callbacks and Shell_NotifyIcon timers.
fn start_tray_menu(hwnd: HWND, menu: TrayMenu) {
    let mut point = POINT::default();
    if unsafe { GetCursorPos(&mut point) }.is_err() || !TRAY_MENU.lock().unwrap().begin() {
        return;
    }
    let target = hwnd.0 as usize;
    let result = std::thread::Builder::new()
        .name("tray-menu".into())
        .spawn(move || {
            let selection = ComApartment::join_mta().ok().and_then(|_com| match menu {
                TrayMenu::Microphone => show_tray_menu(point),
                TrayMenu::Volume => show_volume_tray_menu(point),
            });
            let hwnd = HWND(target as _);
            TRAY_MENU.lock().unwrap().finish(selection, || unsafe {
                PostMessageW(hwnd, WM_TRAY_SELECTION, WPARAM(0), LPARAM(0)).is_ok()
            });
        });
    if let Err(err) = result {
        *TRAY_MENU.lock().unwrap() = TrayMenuState::Idle;
        eprintln!("failed to start tray menu: {err}");
    }
}

// A fresh unowned top-level window keeps the input queues independent.
fn create_tray_menu_owner(point: POINT) -> windows::core::Result<HWND> {
    use windows::Win32::UI::WindowsAndMessaging::{WS_EX_TOOLWINDOW, WS_POPUP};
    unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            None,
            WS_POPUP,
            point.x,
            point.y,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }
}

fn track_tray_menu(menu: HMENU, point: POINT) -> usize {
    use windows::Win32::UI::WindowsAndMessaging::TPM_NONOTIFY;
    let Ok(owner) = create_tray_menu_owner(point) else {
        return 0;
    };
    unsafe {
        let id = if SetForegroundWindow(owner).as_bool() {
            TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                point.x,
                point.y,
                0,
                owner,
                None,
            )
            .0 as usize
        } else {
            0
        };
        let _ = DestroyWindow(owner);
        id
    }
}

fn show_tray_menu(point: POINT) -> Option<TraySelection> {
    let mut commands = HashMap::new();
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        let input_menu = CreatePopupMenu().unwrap_or_default();
        let output_menu = CreatePopupMenu().unwrap_or_default();
        let mic_apps_menu = CreatePopupMenu().unwrap_or_default();
        let (
            ungroup_devices,
            device_name_display,
            update_available,
            ignored_mic_apps,
            hide_ignored_mic_apps,
        ) = {
            let state = STATE.lock().unwrap();
            (
                state.advanced.ungroup_tray_devices,
                state.advanced.audio_device_name_display.clone(),
                state.available_update.is_some(),
                state.tray_icon.mic_in_use_ignored_apps.clone(),
                state.tray_icon.hide_mic_in_use_ignored_apps,
            )
        };
        // Output devices live on the volume icon menu while that icon is shown.
        let show_output_devices = !volume_menu_owns_output();
        // Keep the label and command tied to the same default endpoint while the menu is open.
        let capture_action = capture_volume_with_id(None)
            .and_then(|(volume, id)| Ok((id, !volume.GetMute()?.as_bool())))
            .ok();
        let status = match &capture_action {
            Some((_, true)) => "Mute Microphone",
            Some((_, false)) => "Unmute Microphone",
            None => "Microphone unavailable",
        };
        let title_w = wide(&format!("silence! - v{}", env!("CARGO_PKG_VERSION")));
        let status_w = wide(status);
        let output_w = wide("Default Output");
        let input_w = wide("Default Input");
        let mic_apps_w = wide("Apps that use mic");
        let settings_w = wide("Open Settings");
        let install_update_w = wide("View update");
        let exit_w = wide("Exit");
        let input_devices = capture_devices().unwrap_or_default();
        let output_devices = if show_output_devices {
            switchable_outputs()
        } else {
            Vec::new()
        };
        let mut mic_apps = mic_using_apps().unwrap_or_default();
        if hide_ignored_mic_apps {
            mic_apps.retain(|app| !is_process_image_ignored(&app.exe_name, &ignored_mic_apps));
        }
        let mut bitmaps = Vec::new();

        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(0x0000_0001),
            ID_MENU_TITLE,
            PCWSTR(title_w.as_ptr()),
        );
        if update_available {
            let _ = AppendMenuW(
                menu,
                MENU_ITEM_FLAGS(0),
                ID_MENU_INSTALL_UPDATE,
                PCWSTR(install_update_w.as_ptr()),
            );
        }
        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0x0000_0800), 0, PCWSTR(null()));

        {
            if ungroup_devices {
                if show_output_devices {
                    append_output_device_menu(
                        menu,
                        &output_devices,
                        &device_name_display,
                        &mut commands,
                    );
                    let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0x0000_0800), 0, PCWSTR(null()));
                }
                append_input_device_menu(menu, &input_devices, &device_name_display, &mut commands);
            } else {
                if show_output_devices {
                    append_output_device_menu(
                        output_menu,
                        &output_devices,
                        &device_name_display,
                        &mut commands,
                    );
                }
                append_input_device_menu(
                    input_menu,
                    &input_devices,
                    &device_name_display,
                    &mut commands,
                );
            }
        }

        let mic_apps_visible = !mic_apps.is_empty();

        if !ungroup_devices {
            if show_output_devices {
                let _ = AppendMenuW(
                    menu,
                    MENU_ITEM_FLAGS(0x0000_0010),
                    output_menu.0 as usize,
                    PCWSTR(output_w.as_ptr()),
                );
            }
            let _ = AppendMenuW(
                menu,
                MENU_ITEM_FLAGS(0x0000_0010),
                input_menu.0 as usize,
                PCWSTR(input_w.as_ptr()),
            );
        }

        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0x0000_0800), 0, PCWSTR(null()));

        if mic_apps_visible {
            {
                append_mic_apps_menu(
                    mic_apps_menu,
                    &mic_apps,
                    &ignored_mic_apps,
                    &mut commands,
                    &mut bitmaps,
                );
            }
            let _ = AppendMenuW(
                menu,
                MENU_ITEM_FLAGS(0x0000_0010),
                mic_apps_menu.0 as usize,
                PCWSTR(mic_apps_w.as_ptr()),
            );
            let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0x0000_0800), 0, PCWSTR(null()));
        }
        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(if capture_action.is_some() { 0 } else { 0x0000_0001 }),
            ID_MENU_TOGGLE,
            PCWSTR(status_w.as_ptr()),
        );
        if show_output_devices {
            append_dual_output_toggle(menu, &mut commands);
        }
        let devices_w = wide("Sound devices...");
        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(0),
            ID_MENU_DEVICES,
            PCWSTR(devices_w.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(0),
            ID_MENU_SETTINGS,
            PCWSTR(settings_w.as_ptr()),
        );
        let _ = AppendMenuW(menu, MENU_ITEM_FLAGS(0x0000_0800), 0, PCWSTR(null()));
        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(0),
            ID_MENU_EXIT,
            PCWSTR(exit_w.as_ptr()),
        );

        let icon_color = if windows_uses_light_system_theme() {
            (20, 20, 20)
        } else {
            (245, 245, 245)
        };
        let default_output_pos = MENU_POS_DEFAULT_OUTPUT + u32::from(update_available);
        let default_input_pos = if show_output_devices {
            MENU_POS_DEFAULT_INPUT + u32::from(update_available)
        } else {
            default_output_pos
        };
        if let Some(bitmap) = create_menu_app_bitmap() {
            let _ = SetMenuItemBitmaps(
                menu,
                ID_MENU_TITLE as u32,
                MENU_ITEM_FLAGS(0),
                bitmap,
                bitmap,
            );
            bitmaps.push(TrayBitmap(bitmap));
        }
        if update_available {
            if let Some(bitmap) = create_menu_svg_bitmap(
                include_str!("../../assets/icons/download-minimalistic-bold.svg"),
                icon_color,
            ) {
                let _ = SetMenuItemBitmaps(
                    menu,
                    ID_MENU_INSTALL_UPDATE as u32,
                    MENU_ITEM_FLAGS(0),
                    bitmap,
                    bitmap,
                );
                bitmaps.push(TrayBitmap(bitmap));
            }
        }
        if let Some(bitmap) = create_menu_svg_bitmap(
            include_str!("../../assets/icons/microphone-3-bold.svg"),
            capture_action.as_ref().map_or(icon_color, |(_, mute)| state_accent(!mute)),
        ) {
            let _ = SetMenuItemBitmaps(
                menu,
                ID_MENU_TOGGLE as u32,
                MENU_ITEM_FLAGS(0),
                bitmap,
                bitmap,
            );
            bitmaps.push(TrayBitmap(bitmap));
        }
        if !ungroup_devices {
            if show_output_devices
                && let Some(bitmap) = create_menu_svg_bitmap(
                    include_str!("../../assets/icons/volume-loud-linear.svg"),
                    icon_color,
                )
            {
                let _ = SetMenuItemBitmaps(
                    menu,
                    default_output_pos,
                    MENU_ITEM_FLAGS(0x0000_0400),
                    bitmap,
                    bitmap,
                );
                bitmaps.push(TrayBitmap(bitmap));
            }
            if let Some(bitmap) = create_menu_svg_bitmap(
                include_str!("../../assets/icons/microphone-3-linear.svg"),
                icon_color,
            ) {
                let _ = SetMenuItemBitmaps(
                    menu,
                    default_input_pos,
                    MENU_ITEM_FLAGS(0x0000_0400),
                    bitmap,
                    bitmap,
                );
                bitmaps.push(TrayBitmap(bitmap));
            }
        }
        if let Some(bitmap) = create_menu_svg_bitmap(
            include_str!("../../assets/icons/headphones-round-sound-linear.svg"),
            icon_color,
        ) {
            let _ = SetMenuItemBitmaps(
                menu,
                ID_MENU_DEVICES as u32,
                MENU_ITEM_FLAGS(0),
                bitmap,
                bitmap,
            );
            bitmaps.push(TrayBitmap(bitmap));
        }
        if let Some(bitmap) = create_menu_svg_bitmap(
            include_str!("../../assets/icons/settings-bold.svg"),
            icon_color,
        ) {
            let _ = SetMenuItemBitmaps(
                menu,
                ID_MENU_SETTINGS as u32,
                MENU_ITEM_FLAGS(0),
                bitmap,
                bitmap,
            );
            bitmaps.push(TrayBitmap(bitmap));
        }
        if let Some(bitmap) =
            create_menu_svg_bitmap(include_str!("../../assets/icons/exit-bold.svg"), icon_color)
        {
            let _ = SetMenuItemBitmaps(
                menu,
                ID_MENU_EXIT as u32,
                MENU_ITEM_FLAGS(0),
                bitmap,
                bitmap,
            );
            bitmaps.push(TrayBitmap(bitmap));
        }

        let id = track_tray_menu(menu, point);
        let _ = DestroyMenu(menu);
        if ungroup_devices {
            let _ = DestroyMenu(output_menu);
            let _ = DestroyMenu(input_menu);
        } else if !show_output_devices {
            let _ = DestroyMenu(output_menu);
        }
        if !mic_apps_visible {
            let _ = DestroyMenu(mic_apps_menu);
        }
        drop(bitmaps);
        match id {
            0 => None,
            ID_MENU_TOGGLE => capture_action.map(|(id, muted)| TraySelection::Mute(id, muted)),
            _ => Some(commands.remove(&id)
                .map_or(TraySelection::Microphone(id), TraySelection::Device)),
        }
    }
}

fn append_input_device_menu(
    menu: HMENU,
    devices: &[MicDevice],
    name_display: &str,
    commands: &mut HashMap<usize, TrayDeviceCommand>,
) {
    if devices.is_empty() {
        append_disabled_menu_item(menu, "No active input devices");
        return;
    }

    let pairs: Vec<(&str, &str)> = devices
        .iter()
        .map(|device| (device.name.as_str(), device.system_name.as_str()))
        .collect();
    let labels = disambiguated_device_labels(&pairs, name_display);
    for (index, (device, label)) in devices.iter().zip(labels).enumerate() {
        let command_id = ID_MENU_INPUT_DEVICE_BASE + index;
        commands.insert(command_id, TrayDeviceCommand::Input(device.id.clone()));
        append_device_menu_item(menu, command_id, &label, device.is_default);
    }
}

fn append_output_device_menu(
    menu: HMENU,
    devices: &[AudioDevice],
    name_display: &str,
    commands: &mut HashMap<usize, TrayDeviceCommand>,
) {
    if devices.is_empty() {
        append_disabled_menu_item(menu, "No active output devices");
        return;
    }

    let pairs: Vec<(&str, &str)> = devices
        .iter()
        .map(|device| (device.name.as_str(), device.system_name.as_str()))
        .collect();
    let labels = disambiguated_device_labels(&pairs, name_display);
    for (index, (device, label)) in devices.iter().zip(labels).enumerate() {
        let command_id = ID_MENU_OUTPUT_DEVICE_BASE + index;
        commands.insert(command_id, TrayDeviceCommand::Output(device.id.clone()));
        append_device_menu_item(menu, command_id, &label, device.is_default);
    }
}

fn append_mic_apps_menu(
    menu: HMENU,
    apps: &[MicUsingApp],
    ignored_apps: &[String],
    commands: &mut HashMap<usize, TrayDeviceCommand>,
    bitmaps: &mut Vec<TrayBitmap>,
) {
    let mut name_counts = HashMap::<&str, usize>::new();
    for app in apps {
        *name_counts.entry(app.name.as_str()).or_default() += 1;
    }

    for (index, app) in apps.iter().enumerate() {
        let command_id = ID_MENU_MIC_APP_BASE + index;
        let ignored = is_process_image_ignored(&app.exe_name, ignored_apps);
        let label = if name_counts.get(app.name.as_str()).copied().unwrap_or(0) > 1 {
            format!("{} ({})", app.name, app.pid)
        } else {
            app.name.clone()
        };
        if ignored {
            append_disabled_menu_item_with_id(menu, command_id, &format!("{label} (ignored)"));
        } else {
            commands.insert(command_id, TrayDeviceCommand::MicApp(app.pid));
            append_device_menu_item(menu, command_id, &label, false);
        }
        if let Some(path) = app.image_path.as_deref()
            && let Some(bitmap) = create_menu_process_bitmap(path)
        {
            unsafe {
                let _ = SetMenuItemBitmaps(
                    menu,
                    command_id as u32,
                    MENU_ITEM_FLAGS(0),
                    bitmap,
                    bitmap,
                );
            }
            bitmaps.push(TrayBitmap(bitmap));
        }
    }
}

fn append_device_menu_item(menu: HMENU, command_id: usize, label: &str, checked: bool) {
    let label_w = wide(label);
    let flags = if checked {
        MENU_ITEM_FLAGS(0x0000_0008)
    } else {
        MENU_ITEM_FLAGS(0)
    };
    unsafe {
        let _ = AppendMenuW(menu, flags, command_id, PCWSTR(label_w.as_ptr()));
    }
}

fn append_disabled_menu_item(menu: HMENU, label: &str) {
    append_disabled_menu_item_with_id(menu, 0, label);
}

fn append_disabled_menu_item_with_id(menu: HMENU, command_id: usize, label: &str) {
    let label_w = wide(label);
    unsafe {
        let _ = AppendMenuW(
            menu,
            MENU_ITEM_FLAGS(0x0000_0002 | 0x0000_0001),
            command_id,
            PCWSTR(label_w.as_ptr()),
        );
    }
}

fn append_dual_output_toggle(menu: HMENU, commands: &mut HashMap<usize, TrayDeviceCommand>) {
    let (enabled, playing) = {
        let state = STATE.lock().unwrap();
        let pair = &state.volume.dual;
        if !state.modules.volume || !(pair.enabled || pair.valid()) {
            return;
        }
        (pair.enabled, pair.playing_locally())
    };
    let label = if enabled && !playing {
        "Dual output (paused)"
    } else {
        "Dual output"
    };
    // Keep the action tied to the checkmark the user actually saw.
    commands.insert(
        ID_MENU_DUAL_OUTPUT,
        TrayDeviceCommand::DualOutput(!enabled),
    );
    append_device_menu_item(menu, ID_MENU_DUAL_OUTPUT, label, enabled);
}

fn set_tray_dual_output(enabled: bool) -> Result<()> {
    let devices = if enabled { render_devices()? } else { Vec::new() };
    let (config, modified) = config_transaction(|config| {
        let pair = &mut config.volume.dual;
        anyhow::ensure!(
            config.modules.volume && (!enabled || pair.valid()),
            "Dual output is not configured"
        );
        pair.set_enabled(enabled, &devices);
        Ok(())
    })?;
    apply_live_config(&config, modified);
    Ok(())
}

fn handle_tray_device_command(command: TrayDeviceCommand) {
    match command {
        TrayDeviceCommand::DualOutput(enabled) => {
            if let Err(err) = set_tray_dual_output(enabled) {
                eprintln!("failed to toggle dual output: {err:#}");
            }
        }
        TrayDeviceCommand::Input(device_id) => {
            if let Err(err) = set_default_capture_device(&device_id) {
                eprintln!("failed to set default input device: {err:?}");
            }
        }
        TrayDeviceCommand::Output(device_id) => {
            if let Err(err) = set_default_render_device(&device_id) {
                eprintln!("failed to set default output device: {err:?}");
            }
        }
        TrayDeviceCommand::MicApp(pid) => {
            if !focus_process_window(pid) {
                eprintln!("failed to focus microphone app process {pid}");
            }
        }
    }
}

fn handle_tray_menu_command(command_id: usize) {
    match command_id {
        ID_MENU_DEVICES => open_tray_audio_devices(false),
        ID_MENU_SETTINGS => open_settings_window(),
        ID_MENU_INSTALL_UPDATE => run_update_now_action(),
        ID_MENU_EXIT => {
            exit_all_processes();
        }
        _ => {}
    }
}

fn focus_process_window(pid: u32) -> bool {
    #[derive(Default)]
    struct WindowSearch {
        pid: u32,
        hwnd: HWND,
    }

    unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let search = unsafe { &mut *(lparam.0 as *mut WindowSearch) };
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }

        let mut window_pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
        }
        if window_pid != search.pid {
            return BOOL(1);
        }

        search.hwnd = hwnd;
        BOOL(0)
    }

    let mut search = WindowSearch {
        pid,
        hwnd: HWND(null_mut()),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_window),
            LPARAM((&mut search as *mut WindowSearch) as isize),
        );
        if search.hwnd.0.is_null() {
            return false;
        }
        if IsIconic(search.hwnd).as_bool() {
            let _ = ShowWindow(search.hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(search.hwnd, SW_SHOW);
        }
        SetForegroundWindow(search.hwnd).as_bool()
    }
}

fn open_settings_window() {
    if focus_settings_window() {
        return;
    }

    launch_settings_window(None);
}

fn open_tray_audio_devices(input: bool) {
    let target = STATE.lock().unwrap().advanced.tray_devices_target.clone();
    if target == TRAY_DEVICES_TARGET_WINDOWS {
        if let Err(err) = open_audio_device_control_panel(input) {
            eprintln!("failed to open Windows sound control panel: {err:?}");
        }
    } else {
        open_devices_window();
    }
}

fn open_devices_window() {
    let title = wide(SETTINGS_WINDOW_TITLE);
    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) }
        && !hwnd.0.is_null()
    {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
            let _ = PostMessageW(hwnd, WM_OPEN_DEVICES, WPARAM(0), LPARAM(0));
        }
        return;
    }

    launch_settings_window(Some("--devices"));
}

fn launch_settings_window(tab_arg: Option<&str>) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // Settings inherits this process's integrity. Custom sounds are picked
    // with a file dialog, not an Explorer drop target, so an elevated settings
    // window does not lose a drag-drop. Keeping it elevated also lets shortcut
    // capture see keys while an administrator window is focused.
    let mut command = Command::new(exe);
    command.arg("--settings");
    if let Some(tab_arg) = tab_arg {
        command.arg(tab_arg);
    }
    let _ = command.spawn();
}

fn focus_settings_window() -> bool {
    let title = wide(SETTINGS_WINDOW_TITLE);
    let hwnd = unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) };
    let Ok(hwnd) = hwnd else {
        return false;
    };

    if hwnd.0.is_null() {
        return false;
    }

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd).as_bool()
    }
}

fn post_close_settings_window() {
    let title = wide(SETTINGS_WINDOW_TITLE);
    let Ok(hwnd) = (unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) }) else {
        return;
    };
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

fn open_update_settings() {
    if focus_settings_window() {
        let title = wide(SETTINGS_WINDOW_TITLE);
        if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR(null()), PCWSTR(title.as_ptr())) } {
            post_audio_window_message(hwnd, WM_UPDATE_NOW);
        }
    } else {
        launch_settings_window(Some("--about-update"));
    }
}

pub fn request_exit_all_processes() {
    if dispatch_notification_action(NotificationAction::ExitAll) {
        return;
    }
    exit_all_processes();
}

#[cfg(test)]
mod tray_resource_tests {
    use super::*;

    #[test]
    fn tray_menu_owner_is_hidden_and_belongs_to_worker() {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        let caller = unsafe { GetCurrentThreadId() };
        std::thread::spawn(move || unsafe {
            let owner = create_tray_menu_owner(POINT::default()).unwrap();
            let thread = GetWindowThreadProcessId(owner, None);
            assert_ne!(thread, caller);
            assert_eq!(thread, GetCurrentThreadId());
            assert!(!IsWindowVisible(owner).as_bool());
            DestroyWindow(owner).unwrap();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn tray_menu_rejects_overlap_until_selection_is_consumed_once() {
        let mut state = TrayMenuState::Idle;
        assert!(state.begin());
        assert!(state.take_selection().is_none());
        assert!(!state.begin());
        state.finish(Some(TraySelection::Mute("mic".into(), true)), || true);
        assert!(!state.begin());
        assert!(
            matches!(state.take_selection(), Some(TraySelection::Mute(id, true)) if id == "mic")
        );
        assert!(state.take_selection().is_none());
        assert!(state.begin());
    }

    #[test]
    fn tray_menu_reopens_after_cancel_or_failed_delivery() {
        let mut state = TrayMenuState::Idle;
        assert!(state.begin());
        state.finish(None, || panic!("cancel must not post a command"));
        assert!(state.begin());
        state.finish(Some(TraySelection::Volume(ID_MENU_VOLUME_EXIT)), || false);
        assert!(state.take_selection().is_none());
        assert!(state.begin());
    }

    #[test]
    fn status_mic_masks_match_uncached_rendering() {
        use crate::overlay_icons::{
            extra_overlay_icon_pairs, featured_overlay_icon_pairs, overlay_icon_svg,
        };
        use std::sync::Arc;

        let mut cache = StatusMicMasks::default();
        let pairs = featured_overlay_icon_pairs().iter().chain(extra_overlay_icon_pairs());
        for pair in pairs {
            let on = cache.get(pair.id, false).unwrap();
            assert!(cache.masks[1].is_none());
            let off = cache.get(pair.id, true).unwrap();
            for (muted, mask) in [(false, on), (true, off)] {
                let svg = overlay_icon_svg(pair.id, muted);
                let alpha = render_svg_alpha(svg, 64).unwrap();
                let expected = fit_alpha_mask(&alpha, 64, 64, 32, 30).unwrap();
                assert_eq!(&*mask, expected, "{} muted={muted}", pair.id);
                assert!(Arc::ptr_eq(&mask, &cache.get(pair.id, muted).unwrap()));
            }
        }
        let fallback = cache.get("unknown", false).unwrap();
        assert!(Arc::ptr_eq(&fallback, &cache.get("fluent", false).unwrap()));
    }

    #[test]
    fn tray_icon_buffers_are_checked() {
        assert!(create_argb_icon(20, 20, &[0; 1599]).is_none());
        assert!(create_argb_icon(-1, 20, &[]).is_none());
        for size in [16, 20, 24, 32] {
            let icon = OwnedTrayIcon(create_argb_icon(size, size, &vec![255; (size * size * 4) as usize]).unwrap());
            assert!(icon_pixels(icon.0, size, size).is_some());
        }
    }

    #[test]
    #[ignore = "process-wide USER/GDI counters require an isolated test process"]
    fn tray_resource_stress() {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
        let counts = || unsafe {
            let process = GetCurrentProcess();
            (GetGuiResources(process, GR_USEROBJECTS), GetGuiResources(process, GR_GDIOBJECTS))
        };
        let config = TrayIconConfig {
            show_mic_in_use: true,
            status_style: "SystemColor".into(),
            ..Default::default()
        };
        let cycle = || {
            let _badge = create_badged_app_icon(&config, true).unwrap();
            let _bitmap = TrayBitmap(create_menu_app_bitmap().unwrap());
            assert!(create_menu_icon_bitmap(HICON::default()).is_none());
        };
        cycle();
        let before = counts();
        for _ in 0..1000 {
            cycle();
        }
        let after = counts();
        eprintln!("1000 tray cycles (USER, GDI): {before:?} -> {after:?}");
        assert_eq!(before, after);
    }
}
