//! Fake Mica for the volume OSD: the desktop wallpaper, heavily blurred, cut
//! to the part the card sits over. Real Mica/Acrylic is not available to a
//! transparent DirectComposition window, so this approximates it.
//!
//! The wallpaper is decoded and blurred once per monitor size at low
//! resolution (blur hides the missing detail) on a background thread. The
//! renderer scales and encodes each crop on demand, reusing the last two.

use gpui::{Image, ImageFormat};
use image::{RgbaImage, imageops};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::SystemTime,
};
use windows::Win32::{
    Foundation::RECT,
    UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    },
};

/// Width of the blurred monitor image. Mica's blur is so wide that more
/// pixels would not show.
const LOW_RES_WIDTH: u32 = 256;
const BLUR_SIGMA: f32 = 4.8;
// Keep at most 2 MiB of PNG buffers, even if a large popup stays closed.
const MAX_CROP_BYTES: usize = 1024 * 1024;

struct Blurred {
    wallpaper: PathBuf,
    modified: Option<SystemTime>,
    monitor_w: i32,
    monitor_h: i32,
    image: RgbaImage,
    crops: Crops,
}

// The OSD and mixer can alternate every frame. Both entries belong to this
// exact blur, even when successive wallpapers have the same timestamp.
#[derive(Default)]
struct Crops {
    monitor: RECT,
    recent: Option<Crop>,
    previous: Option<Crop>,
}

struct Crop {
    card: RECT,
    image: CropImage,
}

enum CropImage {
    Cached(Arc<Image>),
    // An open overlay already owns this image. Reuse it until the overlay releases it.
    Oversized(Weak<Image>),
}

impl Crops {
    fn get(&mut self, monitor: RECT, card: RECT) -> Option<Arc<Image>> {
        if self.monitor != monitor {
            *self = Self {
                monitor,
                ..Self::default()
            };
            return None;
        }
        if self.previous.as_ref().is_some_and(|crop| crop.card == card) {
            std::mem::swap(&mut self.recent, &mut self.previous);
        }
        let crop = self.recent.as_ref().filter(|crop| crop.card == card)?;
        match &crop.image {
            CropImage::Cached(image) => Some(image.clone()),
            CropImage::Oversized(image) => image.upgrade(),
        }
    }

    fn insert(&mut self, card: RECT, image: &Arc<Image>) {
        let image = if image.bytes.capacity() <= MAX_CROP_BYTES {
            CropImage::Cached(image.clone())
        } else {
            CropImage::Oversized(Arc::downgrade(image))
        };
        if let Some(old) = self.recent.replace(Crop { card, image }) {
            // An expired entry shouldn't evict a usable one.
            if matches!(&old.image, CropImage::Oversized(weak) if weak.strong_count() == 0) {
                return;
            }
            self.previous = Some(old);
        }
    }
}

static BLURRED: Mutex<Option<Blurred>> = Mutex::new(None);
static BUSY: Mutex<bool> = Mutex::new(false);

fn wallpaper_path() -> Option<(PathBuf, Option<SystemTime>)> {
    let mut buffer = [0u16; 520];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buffer.len() as u32,
            Some(buffer.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    if len == 0 {
        return None;
    }
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..len]));
    let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    Some((path, modified))
}

/// Decode, cover-fit to the monitor (Windows' default "Fill"), downscale and blur.
fn build(path: &PathBuf, monitor_w: i32, monitor_h: i32) -> Option<RgbaImage> {
    // Shrink huge wallpapers first; the blur throws the detail away anyway.
    let source = image::open(path).ok()?.thumbnail(1280, 1280).to_rgba8();
    let (sw, sh) = (source.width() as f32, source.height() as f32);
    let (mw, mh) = (monitor_w.max(1) as f32, monitor_h.max(1) as f32);
    let low_w = LOW_RES_WIDTH;
    let low_h = ((LOW_RES_WIDTH as f32) * mh / mw).round().max(1.0) as u32;
    // Cover: the source region that fills the monitor aspect, centered.
    let scale = (mw / sw).max(mh / sh);
    let crop_w = (mw / scale).min(sw);
    let crop_h = (mh / scale).min(sh);
    let x = ((sw - crop_w) / 2.0).max(0.0) as u32;
    let y = ((sh - crop_h) / 2.0).max(0.0) as u32;
    let region = imageops::crop_imm(&source, x, y, crop_w as u32, crop_h as u32).to_image();
    let small = imageops::resize(&region, low_w, low_h, imageops::FilterType::Triangle);
    Some(imageops::blur(&small, BLUR_SIGMA))
}

/// Start (or refresh) the blurred wallpaper for this monitor size in the
/// background. Cheap to call often: it returns at once when current.
pub(crate) fn prepare(monitor_w: i32, monitor_h: i32) {
    let Some((path, modified)) = wallpaper_path() else {
        *BLURRED.lock().unwrap() = None;
        return;
    };
    {
        let blurred = BLURRED.lock().unwrap();
        if let Some(current) = blurred.as_ref()
            && current.wallpaper == path
            && current.modified == modified
            && current.monitor_w == monitor_w
            && current.monitor_h == monitor_h
        {
            return;
        }
    }
    {
        let mut busy = BUSY.lock().unwrap();
        if *busy {
            return;
        }
        *busy = true;
    }
    std::thread::spawn(move || {
        let image = build(&path, monitor_w, monitor_h);
        *BLURRED.lock().unwrap() = image.map(|image| Blurred {
            wallpaper: path,
            modified,
            monitor_w,
            monitor_h,
            image,
            crops: Crops::default(),
        });
        *BUSY.lock().unwrap() = false;
    });
}

/// True while the wallpaper is being blurred in the background.
pub(crate) fn pending() -> bool {
    *BUSY.lock().unwrap()
}

/// The blurred wallpaper under `card` (physical pixels, screen coordinates)
/// on `monitor`, or `None` while it is still being prepared.
pub(crate) fn crop(monitor: RECT, card: RECT) -> Option<Arc<Image>> {
    let monitor_w = monitor.right - monitor.left;
    let monitor_h = monitor.bottom - monitor.top;
    prepare(monitor_w, monitor_h);
    BLURRED.lock().unwrap().as_mut()?.crop(monitor, card)
}

impl Blurred {
    fn crop(&mut self, monitor: RECT, card: RECT) -> Option<Arc<Image>> {
        if self.monitor_w != monitor.right - monitor.left
            || self.monitor_h != monitor.bottom - monitor.top
        {
            self.crops = Crops::default();
            return None;
        }
        if let Some(image) = self.crops.get(monitor, card) {
            return Some(image);
        }
        let image = render_crop(&self.image, monitor, card)?;
        self.crops.insert(card, &image);
        Some(image)
    }
}

fn render_crop(blurred: &RgbaImage, monitor: RECT, card: RECT) -> Option<Arc<Image>> {
    let monitor_w = monitor.right - monitor.left;
    let scale = blurred.width() as f32 / monitor_w.max(1) as f32;
    let to_low = |value: i32, origin: i32| ((value - origin) as f32 * scale).round() as i64;
    let left = to_low(card.left, monitor.left).clamp(0, blurred.width() as i64 - 1) as u32;
    let top = to_low(card.top, monitor.top).clamp(0, blurred.height() as i64 - 1) as u32;
    let right =
        to_low(card.right, monitor.left).clamp(left as i64 + 1, blurred.width() as i64) as u32;
    let bottom =
        to_low(card.bottom, monitor.top).clamp(top as i64 + 1, blurred.height() as i64) as u32;
    let region = imageops::crop_imm(blurred, left, top, right - left, bottom - top).to_image();
    // Scale up to the card's own pixels here: a few-texel image stretched on
    // the GPU fades out over its outer half-texel and shows a dark rim.
    let card_w = (card.right - card.left).clamp(1, 1600) as u32;
    let card_h = (card.bottom - card.top).clamp(1, 1600) as u32;
    let region = imageops::resize(&region, card_w, card_h, imageops::FilterType::Triangle);
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(region)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    const MONITOR: RECT = rect(-128, -16, 0, 80);
    const A: RECT = rect(-120, -4, -88, 12);
    const B: RECT = rect(-88, -4, -56, 12);
    const C: RECT = rect(-80, 0, -8, 72);

    fn background(blue: u8) -> Blurred {
        Blurred {
            wallpaper: format!("{blue}.png").into(),
            modified: Some(SystemTime::UNIX_EPOCH),
            monitor_w: 128,
            monitor_h: 96,
            image: RgbaImage::from_fn(32, 24, |x, y| image::Rgba([x as u8, y as u8, blue, 255])),
            crops: Crops::default(),
        }
    }

    #[test]
    fn alternating_positions_match_the_expected_pixels() {
        let mut bg = background(42);
        let a = bg.crop(MONITOR, A).unwrap();
        let b = bg.crop(MONITOR, B).unwrap();
        for (card, first, x) in [(A, a, 2), (B, b, 10)] {
            let hit = bg.crop(MONITOR, card).unwrap();
            assert!(Arc::ptr_eq(&first, &hit));
            let region = imageops::crop_imm(&bg.image, x, 3, 8, 4).to_image();
            let expected = imageops::resize(&region, 32, 16, imageops::FilterType::Triangle);
            assert_eq!(
                image::load_from_memory(&hit.bytes).unwrap().to_rgba8(),
                expected
            );
        }
    }

    #[test]
    fn hit_promotes_the_crop_before_the_third_card_arrives() {
        let mut bg = background(0);
        let a = bg.crop(MONITOR, A).unwrap();
        let b = Arc::downgrade(&bg.crop(MONITOR, B).unwrap());
        assert!(Arc::ptr_eq(&a, &bg.crop(MONITOR, A).unwrap()));
        let c = bg.crop(MONITOR, C).unwrap();
        assert!(b.upgrade().is_none());
        assert!(Arc::ptr_eq(&a, &bg.crop(MONITOR, A).unwrap()));
        assert!(Arc::ptr_eq(&c, &bg.crop(MONITOR, C).unwrap()));
    }

    #[test]
    fn replacing_the_blur_invalidates_both_crops_even_with_equal_mtime() {
        let mut bg = background(0);
        let a = bg.crop(MONITOR, A).unwrap();
        let b = Arc::downgrade(&bg.crop(MONITOR, B).unwrap());
        bg = background(255);
        assert!(b.upgrade().is_none());
        assert_ne!(a.bytes, bg.crop(MONITOR, A).unwrap().bytes);
    }

    #[test]
    fn changing_monitor_origin_or_size_discards_old_entries() {
        let mut bg = background(0);
        let a = bg.crop(MONITOR, A).unwrap();
        let b = Arc::downgrade(&bg.crop(MONITOR, B).unwrap());
        let other = rect(-132, -16, -4, 80);
        let shifted = bg.crop(other, A).unwrap();
        assert_ne!(a.bytes, shifted.bytes);
        assert!(b.upgrade().is_none());
        assert!(bg.crop(rect(0, 0, 1920, 1080), A).is_none());
        assert!(!Arc::ptr_eq(&shifted, &bg.crop(other, A).unwrap()));
    }

    #[test]
    fn oversized_png_is_reused_only_while_owned_by_the_overlay() {
        let mut crops = Crops {
            monitor: MONITOR,
            ..Crops::default()
        };
        let buffer = |capacity| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                Vec::with_capacity(capacity),
            ))
        };
        let small = buffer(MAX_CROP_BYTES);
        let large = buffer(MAX_CROP_BYTES + 1);
        crops.insert(A, &small);
        crops.insert(B, &large);
        assert_eq!(Arc::strong_count(&small), 2);
        assert_eq!(Arc::strong_count(&large), 1);
        assert!(Arc::ptr_eq(&large, &crops.get(MONITOR, B).unwrap()));
        drop(large);
        assert!(crops.get(MONITOR, B).is_none());
        crops.insert(B, &buffer(32));
        assert!(Arc::ptr_eq(&small, &crops.get(MONITOR, A).unwrap()));
    }
}
