//! Put files and folders on the OS clipboard (Copy / Cut) so the file manager can paste them.
//! Saffron never moves anything itself: a cut is only carried out by whoever pastes it.

use std::path::PathBuf;

use rune::ClipboardOffer;

/// Returns false when the OS clipboard could not be written.
pub fn put_files(paths: &[PathBuf], cut: bool, tx: &mut rune::Tx) -> bool {
    // Rune cannot set Explorer's "Preferred DropEffect", so Windows writes the clipboard itself.
    // Tests go through Rune's in-memory clipboard on every platform.
    #[cfg(all(windows, not(test)))]
    {
        let _ = tx;
        native::write(paths, cut)
    }
    #[cfg(not(all(windows, not(test))))]
    {
        tx.copy_formats(offer(paths, cut));
        true
    }
}

/// Plain paths, a `text/uri-list`, and the cut/copy markers GNOME, MATE (Caja) and KDE file
/// managers read.
#[cfg_attr(all(windows, not(test)), allow(dead_code))]
fn offer(paths: &[PathBuf], cut: bool) -> ClipboardOffer {
    let files = ClipboardOffer::new().files(paths.to_vec());
    let uris = files.resolve("text/uri-list").unwrap_or_default();
    let mut gnome = String::from(if cut { "cut" } else { "copy" });
    for uri in String::from_utf8_lossy(&uris)
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        gnome.push('\n');
        gnome.push_str(uri);
    }
    let text: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
    files
        .text(text.join("\n"))
        .mime("x-special/mate-copied-files", gnome.clone().into_bytes())
        .mime("x-special/gnome-copied-files", gnome.into_bytes())
        .mime(
            "application/x-kde-cutselection",
            if cut { "1" } else { "0" }.as_bytes().to_vec(),
        )
}

/// A `CF_HDROP` payload: the `DROPFILES` header followed by a double-NUL terminated UTF-16 list.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn hdrop_bytes(paths: &[Vec<u16>]) -> Vec<u8> {
    const HEADER: u32 = 20;
    let mut out = Vec::new();
    out.extend(HEADER.to_le_bytes()); // pFiles: offset of the list
    out.extend([0u8; 12]); // drop point and fNC, unused for clipboard data
    out.extend(1u32.to_le_bytes()); // fWide
    for path in paths {
        for unit in path.iter().chain(&[0]) {
            out.extend(unit.to_le_bytes());
        }
    }
    out.extend([0u8; 2]);
    out
}

#[cfg(all(windows, not(test)))]
mod native {
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{GlobalFree, HWND};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };

    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    const DROPEFFECT_COPY: u32 = 1;
    const DROPEFFECT_MOVE: u32 = 2;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Hand one format to the open clipboard, which takes ownership of the memory on success.
    fn set(format: u32, bytes: &[u8]) -> bool {
        // SAFETY: the block is `bytes.len()` long, written only while locked, and freed here
        // only if the clipboard refused it.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if block.is_null() {
                return false;
            }
            let dst = GlobalLock(block);
            if dst.is_null() {
                GlobalFree(block);
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast::<u8>(), bytes.len());
            GlobalUnlock(block);
            if SetClipboardData(format, block).is_null() {
                GlobalFree(block);
                return false;
            }
        }
        true
    }

    fn open(owner: HWND) -> bool {
        for _ in 0..5 {
            // SAFETY: `owner` is a live window created by this thread.
            if unsafe { OpenClipboard(owner) } != 0 {
                return true;
            }
            // Another process is holding the clipboard.
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    pub fn write(paths: &[PathBuf], cut: bool) -> bool {
        let list: Vec<Vec<u16>> = paths
            .iter()
            .map(|p| p.as_os_str().encode_wide().collect())
            .collect();
        let text: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
        let text: Vec<u8> = wide(&text.join("\r\n"))
            .iter()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let effect = if cut {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        let class = wide("STATIC");
        let effect_name = wide("Preferred DropEffect");

        // SAFETY: both strings are NUL-terminated and outlive the calls. The message-only
        // window exists only to own the clipboard data, which survives its destruction.
        unsafe {
            let owner = CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if owner.is_null() {
                return false;
            }
            let mut ok = false;
            if open(owner) {
                let format = RegisterClipboardFormatW(effect_name.as_ptr());
                ok = EmptyClipboard() != 0
                    && format != 0
                    && set(format, &effect.to_le_bytes())
                    && set(CF_HDROP, &super::hdrop_bytes(&list))
                    && set(CF_UNICODETEXT, &text);
                CloseClipboard();
            }
            DestroyWindow(owner);
            ok
        }
    }
}
