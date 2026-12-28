use gpui::{App, Global, Image, ImageSource, Img, RenderImage, Window, img};
use std::{collections::HashMap, sync::Arc};

// GPUI keys ImageDecoder by Image::id across all windows in the App.
#[derive(Default)]
struct Shared(HashMap<u64, Entry>);
impl Global for Shared {}

struct Entry {
    users: usize,
    source: Arc<Image>,
    rendered: Option<Arc<RenderImage>>,
}

#[derive(Default)]
pub(super) struct Images(HashMap<u64, Arc<Image>>);

impl Images {
    pub fn img(&mut self, image: &Arc<Image>) -> Img {
        let id = image.id;
        self.0.entry(id).or_insert_with(|| image.clone());
        // Capture the actual atlas key during layout. on_release has no Window
        // to look it up, and get_render_image can start a new load.
        img(ImageSource::Custom(Arc::new(move |window, cx| {
            let entry = cx.default_global::<Shared>().0.get(&id)?;
            if let Some(rendered) = &entry.rendered {
                return Some(Ok(rendered.clone()));
            }
            let rendered = entry.source.clone().use_render_image(window, cx)?;
            cx.default_global::<Shared>().0.get_mut(&id)?.rendered = Some(rendered.clone());
            Some(Ok(rendered))
        })))
    }

    fn replace(&mut self, next: Self, shared: &mut Shared, mut evict: impl FnMut(Entry)) {
        for (&id, image) in &next.0 {
            if !self.0.contains_key(&id) {
                shared
                    .0
                    .entry(id)
                    .or_insert_with(|| Entry {
                        users: 0,
                        source: image.clone(),
                        rendered: None,
                    })
                    .users += 1;
            }
        }
        for id in self.0.keys().filter(|id| !next.0.contains_key(id)) {
            let entry = shared.0.get_mut(id).unwrap();
            entry.users -= 1;
            if entry.users == 0 {
                evict(shared.0.remove(id).unwrap());
            }
        }
        *self = next;
    }

    pub fn update(&mut self, next: Self, mut window: Option<&mut Window>, cx: &mut App) {
        let mut retired = Vec::new();
        self.replace(next, cx.default_global::<Shared>(), |entry| {
            retired.push(entry)
        });
        for entry in retired {
            entry.source.remove_asset(cx);
            if let Some(rendered) = entry.rendered {
                cx.drop_image(rendered, window.as_deref_mut());
            }
        }
    }

    pub fn clear(&mut self, cx: &mut App) {
        self.update(Self::default(), None, cx);
    }
}

#[test]
fn overlay_images_bound_crossfades_and_share_between_windows() {
    let mut shared = Shared::default();
    let mut first = Images::default();
    let mut second = Images::default();
    let frame = |ids: &[u32]| {
        let mut images = Images::default();
        for id in ids {
            let image = Arc::new(Image::from_bytes(
                gpui::ImageFormat::Png,
                id.to_le_bytes().to_vec(),
            ));
            let _ = images.img(&image);
        }
        images
    };
    second.replace(frame(&[0]), &mut shared, |_| panic!());
    let mut retired = 0;
    for i in 0..1000 {
        first.replace(frame(&[i, i + 1, i]), &mut shared, |_| retired += 1);
        assert!(shared.0.len() <= 3);
    }
    first.replace(Images::default(), &mut shared, |_| retired += 1);
    assert_eq!(shared.0.len(), 1);
    second.replace(Images::default(), &mut shared, |_| retired += 1);
    assert_eq!(retired, 1001);
    assert!(shared.0.is_empty());
}
