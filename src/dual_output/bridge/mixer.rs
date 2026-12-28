//! Detect the standalone mixer without collecting thread times and memory
//! statistics for every process on each two-second check.
use windows::{
    Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    core::{s, w},
};

pub(super) fn matches_name(name: &[u16]) -> bool {
    if !name
        .first()
        .is_some_and(|&c| c == u16::from(b'V') || c == u16::from(b'v'))
    {
        return false;
    }
    matches!(
        String::from_utf16_lossy(name).to_ascii_lowercase().as_str(),
        "voicemeeter.exe"
            | "voicemeeter_x64.exe"
            | "voicemeeterpro.exe"
            | "voicemeeterpro_x64.exe"
            | "voicemeeter8.exe"
            | "voicemeeter8x64.exe"
            | "voicemeeter8_x64.exe"
    )
}

// SYSTEM_BASICPROCESS_INFORMATION (Windows 11 26100.4770+). No process
// handles are opened. Older builds or unexpected layouts use Toolhelp.
#[repr(C)]
#[derive(Clone, Copy)]
struct BasicProcess {
    next: u32,
    pid: usize,
    parent: usize,
    sequence: u64,
    name_bytes: u16,
    max_bytes: u16,
    name_ptr: usize,
}

pub(super) fn basic_scan() -> Option<bool> {
    type Query = unsafe extern "system" fn(u32, *mut std::ffi::c_void, u32, *mut u32) -> i32;
    const SYSTEM_BASIC_PROCESS_INFORMATION: u32 = 252;
    let module = unsafe { GetModuleHandleW(w!("ntdll.dll")) }.ok()?;
    let proc = unsafe { GetProcAddress(module, s!("NtQuerySystemInformation")) }?;
    let query: Query = unsafe { std::mem::transmute(proc) };
    let mut buf = vec![0u64; 16384];
    let mut bytes = 0;
    let size = std::mem::size_of_val(buf.as_slice()) as u32;
    let status = unsafe {
        query(
            SYSTEM_BASIC_PROCESS_INFORMATION,
            buf.as_mut_ptr().cast(),
            size,
            &mut bytes,
        )
    };
    if status != 0 || bytes > size {
        return None;
    }
    // The name pointer is into this buffer. Validate the offsets and borrow
    // only from the original allocation, never dereference the returned address.
    let words =
        unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u16>(), bytes as usize / 2) };
    scan(words)
}

fn scan(words: &[u16]) -> Option<bool> {
    let mut remaining = words;
    let header = std::mem::size_of::<BasicProcess>();
    loop {
        if std::mem::size_of_val(remaining) < header {
            return None;
        }
        // All fields are integers and the full header is within the slice.
        let item = unsafe { remaining.as_ptr().cast::<BasicProcess>().read_unaligned() };
        if item.name_bytes > 0 {
            let start = item.name_ptr.checked_sub(words.as_ptr() as usize)?;
            if start % 2 != 0 || item.name_bytes % 2 != 0 || item.name_bytes > item.max_bytes {
                return None;
            }
            let end = start.checked_add(usize::from(item.name_bytes))?;
            if matches_name(words.get(start / 2..end / 2)?) {
                return Some(true);
            }
        }
        match item.next as usize {
            0 => return Some(false),
            n if n >= header && n % 2 == 0 => remaining = remaining.get(n / 2..)?,
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_match_mixer_executables() {
        for (exe, expected) in [
            ("Voicemeeter_X64.EXE", true),
            ("voicemeeter8x64.exe", true),
            ("VoicemeeterSetup.exe", false),
            ("voicemeeterRemote64.dll", false),
            ("", false),
        ] {
            assert_eq!(
                matches_name(&exe.encode_utf16().collect::<Vec<_>>()),
                expected
            );
        }
    }

    #[test]
    fn basic_scan_follows_links_and_checks_names() {
        let mut buf = [0u16; 96];
        let name: Vec<_> = "Voicemeeter.exe".encode_utf16().collect();
        buf[64..64 + name.len()].copy_from_slice(&name);
        // Write fields individually so all padding in the input stays initialized.
        buf[0] = 64;
        let name_ptr = buf[64..].as_ptr() as usize;
        let p = 32 + std::mem::offset_of!(BasicProcess, name_bytes) / 2;
        buf[p..p + 2].fill((name.len() * 2) as u16);
        let q = 32 + std::mem::offset_of!(BasicProcess, name_ptr) / 2;
        for (i, bytes) in name_ptr.to_ne_bytes().chunks_exact(2).enumerate() {
            buf[q + i] = u16::from_ne_bytes([bytes[0], bytes[1]]);
        }
        assert_eq!(scan(&buf), Some(true));
        buf[64] = b'X' as u16;
        assert_eq!(scan(&buf), Some(false));
        buf[q] |= 1;
        assert_eq!(scan(&buf), None);
    }

    #[test]
    fn invalid_basic_records_fall_back_to_toolhelp() {
        assert_eq!(scan(&[]), None);
        assert_eq!(scan(&[1; 32]), None);
        assert_eq!(scan(&[0; 32]), Some(false));
    }
}
