//! Capacity and free space of the disk holding a path.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiskInfo {
    pub total: u64,
    pub free: u64,
}

impl DiskInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }
    pub fn used_pct(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.used() as f64 * 100.0 / self.total as f64
        }
    }
    pub fn free_pct(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.free as f64 * 100.0 / self.total as f64
        }
    }
}

/// Free/total bytes for a drive root or folder path.
pub fn disk_info(path: &str) -> Option<DiskInfo> {
    if path.is_empty() {
        return None;
    }
    imp(path)
}

#[cfg(windows)]
fn imp(path: &str) -> Option<DiskInfo> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = std::path::Path::new(path)
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: `wide` is NUL-terminated and the three outputs are valid for writes.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    (ok != 0 && total > 0).then_some(DiskInfo { total, free })
}

#[cfg(unix)]
fn imp(path: &str) -> Option<DiskInfo> {
    let c = std::ffi::CString::new(path).ok()?;
    // SAFETY: `c` is NUL-terminated and `st` is a zeroed statvfs the call fills in.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let unit = if st.f_frsize > 0 {
        st.f_frsize as u64
    } else {
        st.f_bsize as u64
    };
    let total = (st.f_blocks as u64).saturating_mul(unit);
    let free = (st.f_bavail as u64).saturating_mul(unit);
    (total > 0).then_some(DiskInfo { total, free })
}

#[cfg(not(any(windows, unix)))]
fn imp(_path: &str) -> Option<DiskInfo> {
    None
}
