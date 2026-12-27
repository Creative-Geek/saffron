//! Drive/mount enumeration and free-space queries for the Ready-to-Scan screen.

#[derive(Clone, Debug)]
pub struct DriveEntry {
    /// Root path to scan, e.g. `C:\` or `/`.
    pub path: String,
    /// Display label, e.g. `[C:] Local Disk` or `[/] Root filesystem`.
    pub label: String,
    pub total: u64,
    pub free: u64,
}

pub use saffron_engine::disk::{DiskInfo, disk_info};

/// Index of the drive selected by default: `C:\` when present, else the first entry.
pub fn default_drive(drives: &[DriveEntry]) -> usize {
    drives
        .iter()
        .position(|d| d.path.eq_ignore_ascii_case("C:\\"))
        .unwrap_or(0)
}

/// Ready local/removable/network drives (Windows) or the root filesystem (Unix).
pub fn list_drives() -> Vec<DriveEntry> {
    imp::list_drives()
}

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };

    use super::{DriveEntry, disk_info};

    fn wide(s: &str) -> Vec<u16> {
        Path::new(s)
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    pub fn list_drives() -> Vec<DriveEntry> {
        let mask = unsafe { GetLogicalDrives() };
        if mask == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let w = wide(&root);
            let dtype = unsafe { GetDriveTypeW(w.as_ptr()) };
            let kind = match dtype {
                2 => "Removable Disk",
                3 => "Local Disk",
                4 => "Network Drive",
                5 => "CD Drive",
                _ => continue,
            };
            let Some(info) = disk_info(&root) else {
                // Not ready (empty CD/removable, disconnected network drive).
                continue;
            };
            let mut vol = [0u16; 128];
            let mut fs = [0u16; 32];
            let ok = unsafe {
                GetVolumeInformationW(
                    w.as_ptr(),
                    vol.as_mut_ptr(),
                    vol.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    fs.as_mut_ptr(),
                    fs.len() as u32,
                )
            };
            let vol_label = if ok != 0 {
                let len = vol.iter().position(|&c| c == 0).unwrap_or(vol.len());
                String::from_utf16_lossy(&vol[..len])
            } else {
                String::new()
            };
            let name = if vol_label.trim().is_empty() {
                kind.to_string()
            } else {
                vol_label
            };
            out.push(DriveEntry {
                path: root,
                label: format!("[{letter}:] {name}"),
                total: info.total,
                free: info.free,
            });
        }
        out
    }
}

#[cfg(unix)]
mod imp {
    use super::{DriveEntry, disk_info};

    pub fn list_drives() -> Vec<DriveEntry> {
        let mut out = Vec::new();
        if let Some(info) = disk_info("/") {
            out.push(DriveEntry {
                path: "/".to_string(),
                label: "[/] Root filesystem".to_string(),
                total: info.total,
                free: info.free,
            });
        }
        out
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use super::DriveEntry;

    pub fn list_drives() -> Vec<DriveEntry> {
        Vec::new()
    }
}
