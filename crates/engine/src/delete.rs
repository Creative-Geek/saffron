//! Permanent deletion of files and folder trees with progress, pause and stop.
//!
//! Unlike `std::fs::remove_dir_all` this keeps going past entries that cannot be deleted and
//! reports them. Links are removed, never followed, even if another process swaps a folder for a
//! link while the deletion runs: Unix works relative to open directory descriptors, and Windows
//! keeps every folder on the current path open without delete sharing, so none can be replaced.

use std::io;
use std::path::Path;

use crate::jobs::{Control, JobProgress};

/// Most failures kept with their path in [`DeleteReport::failures`].
const FAILURE_LIMIT: usize = 100;

#[derive(Debug, Default)]
pub struct DeleteReport {
    pub failed: u64,
    pub failures: Vec<(String, io::Error)>,
    /// The entry itself is gone.
    pub removed: bool,
}

impl DeleteReport {
    fn fail(&mut self, progress: &JobProgress, path: &Path, error: io::Error) {
        progress.add_failed();
        self.failed += 1;
        if self.failures.len() < FAILURE_LIMIT {
            self.failures.push((shown(path).into_owned(), error));
        }
    }
}

/// The path as people write it.
fn shown(path: &Path) -> std::borrow::Cow<'_, str> {
    let text = path.to_string_lossy();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}").into();
    }
    match text.strip_prefix(r"\\?\") {
        Some(plain) => plain.to_string().into(),
        None => text,
    }
}

/// Delete `path` and, for a folder, everything in it. The caller must hold a worker guard on
/// `control` and is responsible for refusing filesystem roots.
pub fn delete(path: &Path, control: &Control, progress: &JobProgress) -> DeleteReport {
    #[cfg(windows)]
    let path = &*platform::verbatim(path);
    let mut report = DeleteReport::default();
    if !control.checkpoint() {
        return report;
    }
    progress.set_current(&shown(path));
    let result = std::fs::symlink_metadata(path).and_then(|meta| {
        if meta.is_dir() {
            platform::delete_dir(path, control, progress, &mut report)
        } else {
            platform::delete_link_or_file(path, &meta)?;
            progress.add(1, 0);
            Ok(true)
        }
    });
    match result {
        Ok(removed) => report.removed = removed,
        Err(e) => report.fail(progress, path, e),
    }
    report
}

#[cfg(unix)]
mod platform {
    use std::ffi::{CStr, CString, OsStr};
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::{DeleteReport, shown};
    use crate::jobs::{Control, JobProgress};

    const DIR_FLAGS: libc::c_int =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    pub fn delete_link_or_file(path: &Path, _meta: &std::fs::Metadata) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    struct Dir(*mut libc::DIR);

    impl Drop for Dir {
        fn drop(&mut self) {
            // SAFETY: the stream was returned by fdopendir and is closed only here.
            unsafe { libc::closedir(self.0) };
        }
    }

    impl Dir {
        fn new(fd: OwnedFd) -> io::Result<Self> {
            // SAFETY: fd is an open directory; fdopendir takes it over on success.
            let dir = unsafe { libc::fdopendir(fd.as_raw_fd()) };
            if dir.is_null() {
                return Err(io::Error::last_os_error());
            }
            let _ = fd.into_raw_fd();
            Ok(Dir(dir))
        }

        fn fd(&self) -> RawFd {
            // SAFETY: the stream is open.
            unsafe { libc::dirfd(self.0) }
        }

        /// The next entry's name and `d_type`.
        fn next(&mut self) -> io::Result<Option<(CString, u8)>> {
            loop {
                clear_errno();
                // SAFETY: the stream is open; the entry is copied before the next call.
                let entry = unsafe { libc::readdir(self.0) };
                if entry.is_null() {
                    let error = io::Error::last_os_error();
                    return match error.raw_os_error() {
                        Some(0) | None => Ok(None),
                        _ => Err(error),
                    };
                }
                // SAFETY: d_name is NUL-terminated.
                let (name, kind) =
                    unsafe { (CStr::from_ptr((*entry).d_name.as_ptr()), (*entry).d_type) };
                if name.to_bytes() != b"." && name.to_bytes() != b".." {
                    return Ok(Some((name.to_owned(), kind)));
                }
            }
        }
    }

    fn clear_errno() {
        #[cfg(target_os = "linux")]
        // SAFETY: errno is a valid thread-local.
        unsafe {
            *libc::__errno_location() = 0;
        }
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
        // SAFETY: errno is a valid thread-local.
        unsafe {
            *libc::__error() = 0;
        }
    }

    fn check(rc: libc::c_int) -> io::Result<()> {
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn open(parent: RawFd, name: &CStr) -> io::Result<OwnedFd> {
        // SAFETY: name is NUL-terminated; a non-negative result is a fresh descriptor.
        unsafe {
            let fd = libc::openat(parent, name.as_ptr(), DIR_FLAGS);
            if fd < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(OwnedFd::from_raw_fd(fd))
            }
        }
    }

    fn device(fd: RawFd) -> io::Result<libc::dev_t> {
        // SAFETY: fd is open and st is a plain C struct.
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            check(libc::fstat(fd, &mut st))?;
            Ok(st.st_dev)
        }
    }

    /// Whether something is mounted at an open folder; true when the system can't tell.
    #[cfg(target_os = "linux")]
    fn is_mount(fd: RawFd) -> bool {
        const MOUNT_ROOT: u64 = 0x2000;
        // SAFETY: fd is open, the path is an empty C string and st is a plain C struct.
        unsafe {
            let mut st: libc::statx = std::mem::zeroed();
            let rc = libc::statx(fd, c"".as_ptr(), libc::AT_EMPTY_PATH, 0, &mut st);
            rc != 0
                || st.stx_attributes_mask & MOUNT_ROOT == 0
                || st.stx_attributes & MOUNT_ROOT != 0
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn is_mount(_fd: RawFd) -> bool {
        true
    }

    fn is_dir(parent: RawFd, name: &CStr, kind: u8) -> bool {
        if kind != libc::DT_UNKNOWN {
            return kind == libc::DT_DIR;
        }
        // SAFETY: as above.
        unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            libc::fstatat(parent, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) == 0
                && st.st_mode & libc::S_IFMT == libc::S_IFDIR
        }
    }

    pub fn delete_dir(
        path: &Path,
        control: &Control,
        progress: &JobProgress,
        report: &mut DeleteReport,
    ) -> io::Result<bool> {
        let name = CString::new(path.as_os_str().as_bytes())?;
        let fd = open(libc::AT_FDCWD, &name)?;
        let dev = device(fd.as_raw_fd())?;
        let empty = clear_dir(fd, dev, path, control, progress, report)?;
        if empty {
            // rmdir refuses links and non-empty folders.
            std::fs::remove_dir(path)?;
        }
        Ok(empty)
    }

    /// Delete the contents of an open folder. False when something is left in it.
    fn clear_dir(
        fd: OwnedFd,
        dev: libc::dev_t,
        path: &Path,
        control: &Control,
        progress: &JobProgress,
        report: &mut DeleteReport,
    ) -> io::Result<bool> {
        let mut dir = Dir::new(fd)?;
        let fd = dir.fd();
        progress.set_current(&shown(path));
        let mut empty = true;
        while let Some((name, kind)) = dir.next()? {
            if !control.checkpoint() {
                return Ok(false);
            }
            let child = || path.join(OsStr::from_bytes(name.to_bytes()));
            let result = if is_dir(fd, &name, kind) {
                open(fd, &name).and_then(|sub| {
                    let sub_dev = device(sub.as_raw_fd())?;
                    // A btrfs subvolume also has its own device number but is an ordinary folder.
                    if sub_dev != dev && is_mount(sub.as_raw_fd()) {
                        return Err(io::Error::other("another drive is mounted here"));
                    }
                    let child = child();
                    if !clear_dir(sub, sub_dev, &child, control, progress, report)? {
                        return Ok(false);
                    }
                    progress.set_current(&shown(path));
                    // SAFETY: fd is open and name is NUL-terminated.
                    check(unsafe { libc::unlinkat(fd, name.as_ptr(), libc::AT_REMOVEDIR) })?;
                    Ok(true)
                })
            } else {
                // SAFETY: as above.
                check(unsafe { libc::unlinkat(fd, name.as_ptr(), 0) }).map(|()| {
                    progress.add(1, 0);
                    true
                })
            };
            match result {
                Ok(true) => {}
                Ok(false) => empty = false,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    empty = false;
                    report.fail(progress, &child(), e);
                }
            }
        }
        Ok(empty)
    }
}

#[cfg(windows)]
mod platform {
    use std::borrow::Cow;
    use std::fs::{self, Metadata, OpenOptions};
    use std::io;
    use std::os::windows::fs::{FileTypeExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::ERROR_DIR_NOT_EMPTY;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    use super::{DeleteReport, shown};
    use crate::jobs::{Control, JobProgress};

    /// Win32 drops dots and spaces at the end of names, so `a.` would mean its neighbour `a`.
    /// The `\\\\?\\` form takes every name as it is.
    pub fn verbatim(path: &Path) -> Cow<'_, Path> {
        use std::path::{Component, Prefix};
        let Some(text) = path.to_str() else {
            return path.into();
        };
        let plain = path
            .components()
            .all(|c| !matches!(c, Component::ParentDir | Component::CurDir));
        match path.components().next() {
            Some(Component::Prefix(p)) if plain && path.is_absolute() => {
                let text = text.replace('/', r"\");
                match p.kind() {
                    Prefix::Disk(_) => PathBuf::from(format!(r"\\?\{text}")).into(),
                    Prefix::UNC(..) => PathBuf::from(format!(r"\\?\UNC\{}", &text[2..])).into(),
                    _ => path.into(),
                }
            }
            _ => path.into(),
        }
    }

    pub fn delete_link_or_file(path: &Path, meta: &Metadata) -> io::Result<()> {
        if meta.file_type().is_symlink_dir() {
            remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    }

    fn remove_dir(path: &Path) -> io::Result<()> {
        let mut tries = 0;
        loop {
            match fs::remove_dir(path) {
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries == 0 => {
                    // A read-only folder cannot be removed until the attribute is cleared.
                    let mut permissions = fs::symlink_metadata(path)?.permissions();
                    if !permissions.readonly() {
                        return Err(e);
                    }
                    permissions.set_readonly(false);
                    fs::set_permissions(path, permissions)?;
                }
                // Files that a scanner still has open vanish a moment after they are deleted.
                Err(e) if e.raw_os_error() == Some(ERROR_DIR_NOT_EMPTY as i32) && tries < 10 => {
                    std::thread::sleep(Duration::from_millis(5 << tries.min(5)));
                }
                other => return other,
            }
            tries += 1;
        }
    }

    pub fn delete_dir(
        path: &Path,
        control: &Control,
        progress: &JobProgress,
        report: &mut DeleteReport,
    ) -> io::Result<bool> {
        // Held open without delete sharing: nobody can rename or replace this folder while its
        // contents are deleted by path.
        let pin = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if !pin.metadata()?.is_dir() {
            return Err(io::Error::other("it changed while it was being deleted"));
        }
        progress.set_current(&shown(path));
        let mut empty = true;
        for entry in fs::read_dir(path)? {
            if !control.checkpoint() {
                return Ok(false);
            }
            let entry = entry?;
            let child = entry.path();
            let result = entry.metadata().and_then(|meta| {
                if meta.is_dir() {
                    let removed = delete_dir(&child, control, progress, report)?;
                    progress.set_current(&shown(path));
                    Ok(removed)
                } else {
                    delete_link_or_file(&child, &meta)?;
                    progress.add(1, 0);
                    Ok(true)
                }
            });
            match result {
                Ok(true) => {}
                Ok(false) => empty = false,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    empty = false;
                    report.fail(progress, &child, e);
                }
            }
        }
        drop(pin);
        if empty {
            remove_dir(path)?;
        }
        Ok(empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::Phase;
    use crate::testutil::TempDir;
    use std::fs;

    fn run(path: &Path) -> (DeleteReport, JobProgress) {
        let (control, progress) = (Control::new(), JobProgress::new());
        let _worker = control.worker();
        (delete(path, &control, &progress), progress)
    }

    #[test]
    fn deletes_nested_folders_and_counts_files() {
        let temp = TempDir::new("delete");
        let dir = temp.path().join("a");
        for i in 0..5 {
            let sub = dir.join(format!("s{i}/deep"));
            fs::create_dir_all(&sub).unwrap();
            fs::write(sub.join("f.txt"), b"x").unwrap();
        }
        let mut perms = fs::metadata(dir.join("s0/deep/f.txt"))
            .unwrap()
            .permissions();
        perms.set_readonly(true);
        fs::set_permissions(dir.join("s0/deep/f.txt"), perms).unwrap();
        let (report, progress) = run(&dir);
        assert!(report.removed, "{:?}", report.failures);
        assert!(!dir.exists());
        assert_eq!(progress.snapshot().files, 5);

        let (report, _) = run(&dir);
        assert!(!report.removed);
        assert_eq!(report.failed, 1);
    }

    #[test]
    fn links_are_removed_without_touching_their_target() {
        let temp = TempDir::new("delete-links");
        let kept = temp.path().join("kept");
        fs::create_dir_all(&kept).unwrap();
        fs::write(kept.join("file"), b"keep").unwrap();
        let dir = temp.path().join("dir");
        fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&kept, dir.join("link")).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(dir.join("link"))
                .arg(&kept)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        let (report, _) = run(&dir);
        assert!(report.removed, "{:?}", report.failures);
        assert_eq!(fs::read(kept.join("file")).unwrap(), b"keep");
    }

    #[cfg(windows)]
    #[test]
    fn names_ending_in_a_dot_are_not_mixed_up() {
        let temp = TempDir::new("delete-dots");
        let dir = temp.path().join("dir");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("report"), b"x").unwrap();
        let dotted = platform::verbatim(&dir).join("report.");
        fs::write(&dotted, b"y").unwrap();
        // Selected on its own, only the dotted file goes.
        assert!(run(&dir.join("report.")).0.removed);
        assert_eq!(fs::read(dir.join("report")).unwrap(), b"x");
        fs::write(&dotted, b"y").unwrap();
        let (report, _) = run(&dir);
        assert!(report.removed, "{:?}", report.failures);
    }

    /// Runs when `SAFFRON_BTRFS` names a writable folder on btrfs.
    #[cfg(target_os = "linux")]
    #[test]
    fn btrfs_subvolumes_are_deleted_like_folders() {
        let Some(base) = std::env::var_os("SAFFRON_BTRFS") else {
            return;
        };
        let temp = TempDir::new_in(Path::new(&base), "delete-subvolume");
        let dir = temp.path().join("dir");
        fs::create_dir_all(&dir).unwrap();
        let made = std::process::Command::new("btrfs")
            .args(["subvolume", "create"])
            .arg(dir.join("sub"))
            .status()
            .unwrap();
        assert!(made.success());
        fs::write(dir.join("sub/file"), b"x").unwrap();
        let (report, _) = run(&dir);
        assert!(report.removed, "{:?}", report.failures);
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_file_is_reported_and_the_rest_is_deleted() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = TempDir::new("delete-locked");
        let dir = temp.path().join("dir");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/held"), b"x").unwrap();
        fs::write(dir.join("free"), b"x").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("sub/held"))
            .unwrap();
        let (report, _) = run(&dir);
        assert!(!report.removed);
        assert_eq!(report.failed, 1, "{:?}", report.failures);
        assert!(report.failures[0].0.ends_with("held"));
        assert!(!dir.join("free").exists());
        drop(held);
        assert!(run(&dir).0.removed);
    }

    #[test]
    fn stopping_leaves_the_rest_in_place() {
        let temp = TempDir::new("delete-stop");
        let dir = temp.path().join("dir");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..50 {
            fs::write(dir.join(format!("{i}")), b"x").unwrap();
        }
        let (control, progress) = (Control::new(), JobProgress::new());
        control.pause();
        let worker = control.worker();
        let thread = {
            let (dir, control, progress) = (dir.clone(), control.clone(), progress.clone());
            std::thread::spawn(move || {
                let _worker = worker;
                delete(&dir, &control, &progress)
            })
        };
        while control.phase() != Phase::Paused {
            std::thread::yield_now();
        }
        control.stop();
        let report = thread.join().unwrap();
        assert!(!report.removed);
        assert_eq!(report.failed, 0);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 50);
    }
}
