//! Fonts shipped with the overlay, independent of the machine's installed fonts.
use std::borrow::Cow;

pub(crate) const DEFAULT: &str = "Inter";
pub(crate) const FAMILIES: &[&str] = &[
    DEFAULT,
    "Google Sans",
    "Nunito",
    "Orbitron",
    "Archivo Black",
    "Anton",
    "Caveat",
];

pub(crate) fn embedded(family: &str) -> Option<Cow<'static, [u8]>> {
    let data: &'static [u8] = match family {
        "Inter" => include_bytes!("../../assets/fonts/overlay/Inter.ttf"),
        "Google Sans" => include_bytes!("../../assets/fonts/overlay/GoogleSans.ttf"),
        "Nunito" => include_bytes!("../../assets/fonts/overlay/Nunito.ttf"),
        "Orbitron" => include_bytes!("../../assets/fonts/overlay/Orbitron.ttf"),
        "Archivo Black" => include_bytes!("../../assets/fonts/overlay/ArchivoBlack.ttf"),
        "Anton" => include_bytes!("../../assets/fonts/overlay/Anton.ttf"),
        "Caveat" => include_bytes!("../../assets/fonts/overlay/Caveat.ttf"),
        _ => return None,
    };
    Some(Cow::Borrowed(data))
}

/// The collection lives as long as the GPUI app. A single flyout can be
/// destroyed and reopened many times while another window keeps it alive.
#[derive(Default)]
struct Loaded(Vec<gpui::SharedString>);
impl gpui::Global for Loaded {}

pub(super) fn ensure(family: &gpui::SharedString, cx: &mut gpui::App) {
    let Some(bytes) = embedded(family) else { return };
    if cx.try_global::<Loaded>().is_some_and(|loaded| loaded.0.contains(family)) {
        return;
    }
    match cx.text_system().add_fonts(vec![bytes]) {
        Ok(()) => cx.default_global::<Loaded>().0.push(family.clone()),
        Err(error) => eprintln!("overlay font {family}: {error:#}"),
    }
}

// Include the copyright notices and licenses in the distributed settings document.
pub(crate) const LICENSES: &str = concat!(
    include_str!("../../assets/fonts/overlay/inter-OFL.txt"),
    "\n\n",
    include_str!("../../assets/fonts/overlay/googlesans-OFL.txt"),
    "\n\n",
    include_str!("../../assets/fonts/overlay/nunito-OFL.txt"),
    "\n\n",
    include_str!("../../assets/fonts/overlay/orbitron-OFL.txt"),
    "\n\n",
    include_str!("../../assets/fonts/overlay/archivoblack-OFL.txt"),
    "\n\n",
    include_str!("../../assets/fonts/overlay/anton-OFL.txt"),
    "\n\n",
    include_str!("../../assets/fonts/overlay/caveat-OFL.txt"),
);
