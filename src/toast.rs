//! Native Windows toast notifications using the workspace's `windows` 0.58 crate.
//!
//! Replaces `winrt-toast` 0.1.1, which pulled in `windows` 0.39.0 whose import
//! library binds `WaitOnAddress` / `WakeByAddressAll` / `WakeByAddressSingle`
//! to `vertdll.dll` under Rust 1.100+ (see rust-lang/rust#165915).

use std::{
    ffi::c_void,
    iter::once,
    mem::size_of,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{ToastActivatedEventArgs, ToastNotification, ToastNotificationManager},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW},
    },
    core::{HSTRING, IInspectable, Interface, PCWSTR},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastDuration {
    Short,
    Long,
}

impl ToastDuration {
    fn as_str(self) -> &'static str {
        match self {
            Self::Short => "short",
            Self::Long => "long",
        }
    }
}

#[derive(Debug, Clone)]
struct ToastAction {
    content: String,
    arguments: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Toast {
    text1: Option<String>,
    text2: Option<String>,
    app_logo: Option<(PathBuf, String)>,
    launch: Option<String>,
    duration: Option<ToastDuration>,
    actions: Vec<ToastAction>,
}

impl Toast {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn text1(&mut self, text: impl Into<String>) -> &mut Self {
        self.text1 = Some(text.into());
        self
    }

    pub(crate) fn text2(&mut self, text: impl Into<String>) -> &mut Self {
        self.text2 = Some(text.into());
        self
    }

    pub(crate) fn app_logo(&mut self, path: PathBuf, alt: impl Into<String>) -> &mut Self {
        self.app_logo = Some((path, alt.into()));
        self
    }

    pub(crate) fn launch(&mut self, launch: impl Into<String>) -> &mut Self {
        self.launch = Some(launch.into());
        self
    }

    pub(crate) fn duration(&mut self, duration: ToastDuration) -> &mut Self {
        self.duration = Some(duration);
        self
    }

    pub(crate) fn protocol_action(
        &mut self,
        content: impl Into<String>,
        arguments: impl Into<String>,
    ) -> &mut Self {
        self.actions.push(ToastAction {
            content: content.into(),
            arguments: arguments.into(),
        });
        self
    }
}

pub(crate) fn register(aum_id: &str, display_name: &str, icon_path: Option<&Path>) -> Result<()> {
    let subkey = format!(r"SOFTWARE\Classes\AppUserModelId\{aum_id}");
    let subkey_wide = encode_wide_nul(subkey.as_ref());
    let display_name_name = encode_wide_nul("DisplayName".as_ref());
    let display_name_wide = encode_wide_nul(display_name.as_ref());

    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_wide.as_ptr()),
            PCWSTR(display_name_name.as_ptr()),
            REG_SZ.0,
            Some(display_name_wide.as_ptr() as *const c_void),
            (display_name_wide.len() * size_of::<u16>()) as u32,
        )
    };
    if status != ERROR_SUCCESS {
        bail!("failed to write AppUserModelId DisplayName: {status:?}");
    }

    let icon_uri_name = encode_wide_nul("IconUri".as_ref());
    if let Some(icon_path) = icon_path {
        if !icon_path.is_absolute() {
            bail!("toast icon path must be absolute: {}", icon_path.display());
        }
        // Windows expects a raw filesystem path in AppUserModelId\...\IconUri, not a file:// URL.
        let icon_wide = encode_wide_nul(icon_path.as_os_str());
        let status = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_wide.as_ptr()),
                PCWSTR(icon_uri_name.as_ptr()),
                REG_SZ.0,
                Some(icon_wide.as_ptr() as *const c_void),
                (icon_wide.len() * size_of::<u16>()) as u32,
            )
        };
        if status != ERROR_SUCCESS {
            bail!("failed to write AppUserModelId IconUri: {status:?}");
        }
    } else {
        let status = unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_wide.as_ptr()),
                PCWSTR(icon_uri_name.as_ptr()),
            )
        };
        if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND && status != ERROR_NOT_FOUND {
            bail!("failed to delete AppUserModelId IconUri: {status:?}");
        }
    }

    Ok(())
}

pub(crate) fn show(
    aum_id: &str,
    toast: &Toast,
    mut on_activated: impl FnMut(Option<String>) + Send + 'static,
) -> Result<()> {
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(aum_id))
        .context("create toast notifier")?;
    let doc = build_toast_xml(toast).context("build toast XML")?;
    let notification =
        ToastNotification::CreateToastNotification(&doc).context("create toast notification")?;

    notification
        .Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_sender, args| {
                let arguments = args
                    .as_ref()
                    .and_then(|arg| arg.cast::<ToastActivatedEventArgs>().ok())
                    .and_then(|activated| activated.Arguments().ok())
                    .map(|value| value.to_string_lossy());
                on_activated(arguments);
                Ok(())
            },
        ))
        .context("register toast Activated callback")?;

    notifier
        .Show(&notification)
        .context("show toast notification")?;
    Ok(())
}

fn encode_wide_nul(value: &std::ffi::OsStr) -> Vec<u16> {
    value.encode_wide().chain(once(0)).collect()
}

fn percent_encode_segment(segment: &str, out: &mut String) {
    use std::fmt::Write as _;

    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

fn append_encoded_segments(tail: &str, out: &mut String) {
    let mut first = true;
    for segment in tail.split(['\\', '/']).filter(|s| !s.is_empty()) {
        if !first {
            out.push('/');
        }
        first = false;
        percent_encode_segment(segment, out);
    }
}

fn file_url_from_path(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let raw = path.to_str()?;

    // Extended-length UNC path: \\?\UNC\server\share\...
    if raw.len() >= 8 && raw[..8].eq_ignore_ascii_case(r"\\?\UNC\") {
        let rest = &raw[8..];
        let (host, tail) = rest.split_once(['\\', '/']).unwrap_or((rest, ""));
        if host.is_empty() {
            return None;
        }
        let mut url = format!("file://{host}/");
        append_encoded_segments(tail, &mut url);
        return Some(url);
    }

    // Standard UNC path: \\server\share\...
    if let Some(rest) = raw.strip_prefix(r"\\") {
        let rest = rest.strip_prefix(r"?\").unwrap_or(rest);
        let bytes = rest.as_bytes();
        if bytes.len() >= 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes.len() == 2 || matches!(bytes[2], b'\\' | b'/'))
        {
            let drive = &rest[..1];
            let tail = rest.get(2..).unwrap_or("");
            let mut url = format!("file:///{drive}:/");
            append_encoded_segments(tail, &mut url);
            return Some(url);
        }

        // Only treat the original raw \\server\share path as UNC when it wasn't a \\?\ prefix.
        if !raw.starts_with(r"\\?\") {
            let (host, tail) = rest.split_once(['\\', '/']).unwrap_or((rest, ""));
            if host.is_empty() {
                return None;
            }
            let mut url = format!("file://{host}/");
            append_encoded_segments(tail, &mut url);
            return Some(url);
        }

        return None;
    }

    // Standard drive path: C:\... or C:/...
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || matches!(bytes[2], b'\\' | b'/'))
    {
        let drive = &raw[..1];
        let tail = raw.get(2..).unwrap_or("");
        let mut url = format!("file:///{drive}:/");
        append_encoded_segments(tail, &mut url);
        return Some(url);
    }

    None
}

fn build_toast_xml(toast: &Toast) -> windows::core::Result<XmlDocument> {
    let doc = XmlDocument::new()?;
    let toast_el = doc.CreateElement(&HSTRING::from("toast"))?;
    doc.AppendChild(&toast_el)?;

    if let Some(launch) = &toast.launch {
        toast_el.SetAttribute(&HSTRING::from("launch"), &HSTRING::from(launch.as_str()))?;
    }
    if let Some(duration) = toast.duration {
        toast_el.SetAttribute(&HSTRING::from("duration"), &HSTRING::from(duration.as_str()))?;
    }

    let visual_el = doc.CreateElement(&HSTRING::from("visual"))?;
    toast_el.AppendChild(&visual_el)?;

    let binding_el = doc.CreateElement(&HSTRING::from("binding"))?;
    visual_el.AppendChild(&binding_el)?;
    binding_el.SetAttribute(&HSTRING::from("template"), &HSTRING::from("ToastGeneric"))?;

    if let Some(text1) = &toast.text1 {
        let el = doc.CreateElement(&HSTRING::from("text"))?;
        binding_el.AppendChild(&el)?;
        el.SetAttribute(&HSTRING::from("id"), &HSTRING::from("1"))?;
        el.SetInnerText(&HSTRING::from(text1.as_str()))?;
    }
    if let Some(text2) = &toast.text2 {
        let el = doc.CreateElement(&HSTRING::from("text"))?;
        binding_el.AppendChild(&el)?;
        el.SetAttribute(&HSTRING::from("id"), &HSTRING::from("2"))?;
        el.SetInnerText(&HSTRING::from(text2.as_str()))?;
    }
    if let Some((path, alt)) = &toast.app_logo
        && let Some(src) = file_url_from_path(path)
    {
        let el = doc.CreateElement(&HSTRING::from("image"))?;
        binding_el.AppendChild(&el)?;
        el.SetAttribute(&HSTRING::from("id"), &HSTRING::from("1"))?;
        el.SetAttribute(&HSTRING::from("src"), &HSTRING::from(src.as_str()))?;
        el.SetAttribute(
            &HSTRING::from("placement"),
            &HSTRING::from("appLogoOverride"),
        )?;
        el.SetAttribute(&HSTRING::from("alt"), &HSTRING::from(alt.as_str()))?;
    }

    if !toast.actions.is_empty() {
        let actions_el = doc.CreateElement(&HSTRING::from("actions"))?;
        toast_el.AppendChild(&actions_el)?;
        for action in &toast.actions {
            let el = doc.CreateElement(&HSTRING::from("action"))?;
            actions_el.AppendChild(&el)?;
            el.SetAttribute(
                &HSTRING::from("content"),
                &HSTRING::from(action.content.as_str()),
            )?;
            el.SetAttribute(
                &HSTRING::from("arguments"),
                &HSTRING::from(action.arguments.as_str()),
            )?;
            el.SetAttribute(&HSTRING::from("type"), &HSTRING::from("button"))?;
            el.SetAttribute(
                &HSTRING::from("activationType"),
                &HSTRING::from("protocol"),
            )?;
        }
    }

    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
        let slice = bytes.get(offset..offset + 2)?;
        Some(u16::from_le_bytes([slice[0], slice[1]]))
    }

    fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
        let slice = bytes.get(offset..offset + 4)?;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn parse_pe_imports(bytes: &[u8]) -> Result<Vec<String>> {
        if read_u16_le(bytes, 0) != Some(0x5A4D) {
            bail!("missing MZ signature");
        }
        let pe_offset = read_u32_le(bytes, 0x3C).context("read PE header offset")? as usize;
        if read_u32_le(bytes, pe_offset) != Some(0x0000_4550) {
            bail!("missing PE signature");
        }

        let coff = pe_offset + 4;
        let num_sections = read_u16_le(bytes, coff + 2).context("read section count")? as usize;
        let size_of_opt =
            read_u16_le(bytes, coff + 16).context("read optional header size")? as usize;
        let opt = coff + 20;
        let opt_end = opt.checked_add(size_of_opt).context("optional header overflow")?;
        if opt_end > bytes.len() {
            bail!("optional header truncated");
        }

        let (num_rva_offset, import_dir_offset) = match read_u16_le(bytes, opt) {
            Some(0x10B) => (opt + 92, opt + 104),  // PE32
            Some(0x20B) => (opt + 108, opt + 120), // PE32+
            other => bail!("unsupported PE optional header magic: {other:?}"),
        };
        if import_dir_offset + 8 > opt_end {
            bail!("import data directory outside optional header");
        }
        if read_u32_le(bytes, num_rva_offset).unwrap_or(0) < 2 {
            return Ok(Vec::new());
        }

        let import_rva = read_u32_le(bytes, import_dir_offset).context("read import RVA")?;
        if import_rva == 0 {
            return Ok(Vec::new());
        }

        struct Section {
            virtual_address: u32,
            virtual_size: u32,
            raw_size: u32,
            raw_ptr: u32,
        }

        let mut sections = Vec::with_capacity(num_sections);
        for i in 0..num_sections {
            let sec = opt_end + i * 40;
            sections.push(Section {
                virtual_size: read_u32_le(bytes, sec + 8).context("read VirtualSize")?,
                virtual_address: read_u32_le(bytes, sec + 12).context("read VirtualAddress")?,
                raw_size: read_u32_le(bytes, sec + 16).context("read SizeOfRawData")?,
                raw_ptr: read_u32_le(bytes, sec + 20).context("read PointerToRawData")?,
            });
        }

        let rva_to_offset = |rva: u32| -> Option<usize> {
            for sec in &sections {
                let span = sec.virtual_size.max(sec.raw_size);
                if let Some(delta) = rva.checked_sub(sec.virtual_address)
                    && delta < span
                    && delta < sec.raw_size
                {
                    return (sec.raw_ptr as usize).checked_add(delta as usize);
                }
            }
            None
        };

        let mut desc = rva_to_offset(import_rva).context("map import directory RVA")?;
        let mut dlls = Vec::new();
        while desc + 20 <= bytes.len() {
            let orig_first_thunk = read_u32_le(bytes, desc).unwrap_or(0);
            let time_date_stamp = read_u32_le(bytes, desc + 4).unwrap_or(0);
            let forwarder_chain = read_u32_le(bytes, desc + 8).unwrap_or(0);
            let name_rva = read_u32_le(bytes, desc + 12).unwrap_or(0);
            let first_thunk = read_u32_le(bytes, desc + 16).unwrap_or(0);
            if orig_first_thunk == 0
                && time_date_stamp == 0
                && forwarder_chain == 0
                && name_rva == 0
                && first_thunk == 0
            {
                break;
            }
            if name_rva != 0 {
                let name_off = rva_to_offset(name_rva).context("map imported DLL name RVA")?;
                let end = bytes[name_off..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| name_off + p)
                    .context("unterminated imported DLL name")?;
                dlls.push(String::from_utf8_lossy(&bytes[name_off..end]).to_ascii_lowercase());
            }
            desc += 20;
        }

        Ok(dlls)
    }

    #[test]
    fn file_url_handles_windows_paths() {
        assert_eq!(
            file_url_from_path(Path::new(r"C:\Program Files\silence\app.png")).as_deref(),
            Some("file:///C:/Program%20Files/silence/app.png")
        );
        assert_eq!(
            file_url_from_path(Path::new(r"D:\a%b#c?d&e\icon.png")).as_deref(),
            Some("file:///D:/a%25b%23c%3Fd%26e/icon.png")
        );
        assert_eq!(
            file_url_from_path(Path::new(r"C:\Users\Тест\app.png")).as_deref(),
            Some("file:///C:/Users/%D0%A2%D0%B5%D1%81%D1%82/app.png")
        );
        assert_eq!(
            file_url_from_path(Path::new(r"\\?\C:\silence\app.png")).as_deref(),
            Some("file:///C:/silence/app.png")
        );
        assert_eq!(
            file_url_from_path(Path::new(r"\\server\share\dir name\app.png")).as_deref(),
            Some("file://server/share/dir%20name/app.png")
        );
        assert_eq!(
            file_url_from_path(Path::new(r"\\?\UNC\server\share\dir name\app.png")).as_deref(),
            Some("file://server/share/dir%20name/app.png")
        );
        assert_eq!(
            file_url_from_path(Path::new(r"\\?\unc\server\share\app.png")).as_deref(),
            Some("file://server/share/app.png")
        );
        assert_eq!(file_url_from_path(Path::new(r"assets\app.png")), None);
    }

    #[test]
    fn build_toast_xml_escapes_content_and_emits_expected_structure() {
        let mut toast = Toast::new();
        toast
            .text1("A & B <C> \"D\"")
            .text2("Line > 2 & more")
            .app_logo(PathBuf::from(r"C:\Program Files\silence\app.png"), "silence!")
            .launch("view-update")
            .duration(ToastDuration::Long)
            .protocol_action("What's new", "silence://whats-new");

        let xml = build_toast_xml(&toast)
            .expect("build toast XML")
            .GetXml()
            .expect("serialize toast XML")
            .to_string_lossy();

        assert!(xml.contains("launch=\"view-update\""), "xml: {xml}");
        assert!(xml.contains("duration=\"long\""), "xml: {xml}");
        assert!(xml.contains("template=\"ToastGeneric\""), "xml: {xml}");
        assert!(
            xml.contains("<text id=\"1\">A &amp; B &lt;C&gt; \"D\"</text>"),
            "xml: {xml}"
        );
        assert!(
            xml.contains("<text id=\"2\">Line &gt; 2 &amp; more</text>"),
            "xml: {xml}"
        );
        assert!(
            xml.contains("src=\"file:///C:/Program%20Files/silence/app.png\""),
            "xml: {xml}"
        );
        assert!(xml.contains("placement=\"appLogoOverride\""), "xml: {xml}");
        assert!(xml.contains("alt=\"silence!\""), "xml: {xml}");
        assert!(xml.contains("content=\"What's new\""), "xml: {xml}");
        assert!(xml.contains("arguments=\"silence://whats-new\""), "xml: {xml}");
        assert!(xml.contains("type=\"button\""), "xml: {xml}");
        assert!(xml.contains("activationType=\"protocol\""), "xml: {xml}");
    }

    #[test]
    fn current_exe_does_not_import_vertdll() {
        let exe = std::env::current_exe().expect("locate current executable");
        let bytes = std::fs::read(&exe).expect("read current executable");
        let imports = parse_pe_imports(&bytes).expect("parse PE import table");

        assert!(
            imports.iter().any(|dll| dll == "kernel32.dll"),
            "sanity check failed: kernel32.dll not found in imports: {imports:?}"
        );
        assert!(
            !imports.iter().any(|dll| dll == "vertdll.dll"),
            "executable {} must not import vertdll.dll (rust-lang/rust#165915)",
            exe.display()
        );
    }
}
