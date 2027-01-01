//! Drive/mount enumeration and free-space queries for the Ready-to-Scan screen.

#[derive(Clone, Debug)]
pub struct DriveEntry {
    /// Root path to scan, e.g. `C:\` or `/`.
    pub path: String,
    /// Display label, e.g. `[C:] Local Disk` or `[/] Root filesystem`.
    pub label: String,
    pub space: Space,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Known(DiskInfo),
    /// A network drive whose server has not answered yet.
    Asking,
    /// The server wants a name and password.
    SignIn,
    Offline,
}

impl DriveEntry {
    pub fn info(&self) -> Option<DiskInfo> {
        match self.space {
            Space::Known(info) => Some(info),
            _ => None,
        }
    }

    pub fn is_network(&self) -> bool {
        network::is_network(&self.path)
    }
}

/// How full a network drive is. Waits for the server, which takes long when it is off.
pub fn ask_space(path: &str) -> Space {
    if let Some(info) = disk_info(path) {
        return Space::Known(info);
    }
    match std::fs::read_dir(path) {
        Err(e) if network::needs_sign_in(&e) => Space::SignIn,
        _ => Space::Offline,
    }
}

/// Like [`disk_info`], but leaves out network paths, so that the window never waits for one.
pub fn local_disk_info(path: &str) -> Option<DiskInfo> {
    if network::is_network(path) {
        return None;
    }
    disk_info(path)
}

use crate::network;

pub use saffron_engine::disk::{DiskInfo, disk_info};

/// Index of the drive selected by default: `C:\` when present, else the first entry.
pub fn default_drive(drives: &[DriveEntry]) -> usize {
    drives
        .iter()
        .position(|d| d.path.eq_ignore_ascii_case("C:\\"))
        .unwrap_or(0)
}

/// Ready local and removable drives and all network drives (Windows), or the root filesystem
/// (Unix). Does not wait for servers: see [`Space::Asking`].
pub fn list_drives() -> Vec<DriveEntry> {
    let mut all = imp::list_drives();
    for drive in network::drives() {
        let label = drive.label();
        // Seen by its letter, like in `[C:]`.
        if !all.iter().any(|d| d.label[..4] == label[..4]) {
            all.push(DriveEntry {
                path: drive.address,
                label,
                space: Space::Asking,
            });
        }
    }
    all.sort_by(|a, b| a.label.cmp(&b.label));
    all
}

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };

    use super::{DriveEntry, Space, disk_info};
    use crate::network;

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
                // Listed by its address, unless Windows does not tell that.
                4 if !network::drives().iter().any(|d| d.letter == letter) => "Network Drive",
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
                space: Space::Known(info),
            });
        }
        out
    }
}

#[cfg(unix)]
mod imp {
    use super::{DriveEntry, Space, disk_info};

    pub fn list_drives() -> Vec<DriveEntry> {
        let mut out = Vec::new();
        if let Some(info) = disk_info("/") {
            out.push(DriveEntry {
                path: "/".to_string(),
                label: "[/] Root filesystem".to_string(),
                space: Space::Known(info),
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
