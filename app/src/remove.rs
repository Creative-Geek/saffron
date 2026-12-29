//! Moving files and folders to the OS trash/recycle bin, and permanently deleting them.
//!
//! Operations never follow symbolic links for the entry itself: deleting or trashing a symlink
//! removes/moves the link, not its target. Empty paths, missing paths, and filesystem roots are
//! rejected with a human-readable error instead of touching the filesystem.

use std::fs;
use std::path::{Component, Path, PathBuf};

use saffron_engine::jobs::{Control, JobProgress};

/// Move a file or folder to the OS trash/recycle bin. Returns Err with a human message on failure
/// and Ok(false) when `control` stopped it, with the entry left in place.
///
/// Blocks for as long as it takes, so call it from a worker thread.
pub fn move_to_trash(
    path: &str,
    control: &Control,
    progress: &JobProgress,
) -> Result<bool, String> {
    let _ = (control, progress);
    let p = validated_path(path)?;
    fs::symlink_metadata(&p).map_err(|e| format!("Cannot move \"{path}\" to trash: {e}"))?;

    #[cfg(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        let data_home = freedesktop_data_home()?;
        trash_into(&p, &data_home, control, progress)
    }

    #[cfg(target_os = "macos")]
    {
        trash_macos(&p).map(|()| true)
    }

    #[cfg(windows)]
    {
        trash_windows(&p).map(|()| true)
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly",
        target_os = "macos",
        windows
    )))]
    {
        Err("moving to trash is not supported on this platform".to_string())
    }
}

/// Permanently delete a file or folder (no trash). Keeps going past entries that cannot be
/// deleted and reports them as Err; Ok(false) means `control` stopped it partway.
pub fn delete_permanently(
    path: &str,
    control: &Control,
    progress: &JobProgress,
) -> Result<bool, String> {
    let p = validated_path(path)?;
    let report = saffron_engine::delete::delete(&p, control, progress);
    match report.failures.first() {
        None => Ok(report.removed),
        Some((failed, e)) if report.failed == 1 => {
            Err(format!("Could not delete \"{failed}\": {e}"))
        }
        Some((failed, e)) => Err(format!(
            "{} entries could not be deleted. The first: \"{failed}\": {e}",
            report.failed
        )),
    }
}

/// Validate a user-supplied path string and convert it to a PathBuf.
fn validated_path(path: &str) -> Result<PathBuf, String> {
    if path.trim().is_empty() {
        return Err("no path was provided".to_string());
    }
    if path.contains('\0') {
        return Err("path contains an invalid NUL character".to_string());
    }
    let p = PathBuf::from(path);
    ensure_not_root(&p)?;
    Ok(p)
}

/// Refuse filesystem roots, drive roots, parentless paths, and paths that resolve to a root.
fn ensure_not_root(path: &Path) -> Result<(), String> {
    if is_root_like(path) || resolved_entry_path(path).is_some_and(|p| is_root_like(&p)) {
        return Err("refusing to remove a filesystem root".to_string());
    }
    Ok(())
}

/// True for `/`, Windows drive roots such as `C:\`, UNC roots, and other parentless/root-only paths.
fn is_root_like(path: &Path) -> bool {
    if path.parent().is_none() {
        return true;
    }
    !path
        .components()
        .any(|component| matches!(component, Component::Normal(_)))
}

/// Resolve where an entry actually lives without following a symlink in the final component.
///
/// The parent is canonicalized (which also resolves any `..`), then the final normal component is
/// appended unchanged. For paths ending in `..`, `.`, or a root, the whole path is canonicalized so
/// that root checks cannot be bypassed with `some/dir/../..`.
fn resolved_entry_path(path: &Path) -> Option<PathBuf> {
    let raw_abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    match raw_abs.components().next_back() {
        Some(Component::Normal(name)) => {
            let parent = raw_abs.parent()?;
            let mut resolved = fs::canonicalize(parent).ok()?;
            resolved.push(name);
            Some(clean_absolute(&resolved))
        }
        _ => fs::canonicalize(&raw_abs)
            .ok()
            .map(|resolved| clean_absolute(&resolved)),
    }
}

/// Lexically remove `.` and resolve `..` in an absolute path (without touching the filesystem).
fn clean_absolute(path: &Path) -> PathBuf {
    let absolute = path.is_absolute();
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !absolute {
                    out.push(component.as_os_str());
                }
            }
            _ => out.push(component.as_os_str()),
        }
    }
    out
}

/// Return an absolute, lexically cleaned path (without following symlinks).
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn absolute_for_trash(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("cannot determine the current directory: {e}"))?
            .join(path)
    };
    Ok(clean_absolute(&abs))
}

/// Canonicalize a directory, or its nearest existing ancestor plus the missing suffix.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "macos"
))]
fn canonicalize_lenient(path: &Path) -> Option<PathBuf> {
    if let Ok(resolved) = fs::canonicalize(path) {
        return Some(clean_absolute(&resolved));
    }
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(resolved) = fs::canonicalize(&current) {
            let mut out = clean_absolute(&resolved);
            for part in missing.iter().rev() {
                out.push(part);
            }
            return Some(clean_absolute(&out));
        }
        let name = current.file_name()?.to_os_string();
        missing.push(name);
        if !current.pop() {
            return None;
        }
    }
}

/// Refuse when `path` is one of `protected_dirs` or an ancestor of one (symlink-aware).
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "macos"
))]
fn refuse_if_protected(
    path: &Path,
    protected_dirs: &[PathBuf],
    message: &str,
) -> Result<(), String> {
    let Some(candidate) = resolved_entry_path(path) else {
        return Ok(());
    };
    for dir in protected_dirs {
        if let Some(resolved_dir) = canonicalize_lenient(dir) {
            if candidate == resolved_dir || resolved_dir.starts_with(&candidate) {
                return Err(message.to_string());
            }
        }
    }
    Ok(())
}

/// Check whether a path exists without following a final symlink.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "macos"
))]
fn entry_exists_no_follow(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn freedesktop_data_home() -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os("XDG_DATA_HOME") {
        if !value.is_empty() {
            return Ok(PathBuf::from(value));
        }
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|home| PathBuf::from(home).join(".local").join("share"))
        .ok_or_else(|| {
            "cannot locate the trash folder: neither XDG_DATA_HOME nor HOME is set".to_string()
        })
}

/// Move an entry into the freedesktop trash rooted at `<data_home>/Trash`.
///
/// Writes `info/<name>.trashinfo` and renames the entry into `files/<name>`, choosing a unique name
/// (`name`, `name.2`, ...) when either file already exists. On EXDEV, recursively copies the entry
/// into `files/` (preserving symlinks as symlinks), removes the original, and cleans up on failure.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub(crate) fn trash_into(
    path: &Path,
    data_home: &Path,
    control: &Control,
    progress: &JobProgress,
) -> Result<bool, String> {
    use std::fs::OpenOptions;
    use std::io::Write;

    if path.as_os_str().is_empty() {
        return Err("no path was provided".to_string());
    }
    if data_home.as_os_str().is_empty() {
        return Err("cannot locate the trash folder: data home is empty".to_string());
    }
    ensure_not_root(path)?;

    // Check existence/type without following symlinks before creating anything.
    fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot move \"{}\" to trash: {e}", path.display()))?;

    let trash_dir = data_home.join("Trash");
    let files_dir = trash_dir.join("files");
    let info_dir = trash_dir.join("info");

    let original_abs = absolute_for_trash(path)?;
    let trash_abs = absolute_for_trash(&trash_dir)?;
    let files_abs = trash_abs.join("files");
    let info_abs = trash_abs.join("info");
    refuse_if_protected(
        path,
        &[trash_abs, files_abs, info_abs],
        "refusing to move the trash folder or one of its parents",
    )?;

    let base_name = path
        .file_name()
        .ok_or_else(|| {
            format!(
                "Cannot move \"{}\" to trash: path has no file name",
                path.display()
            )
        })?
        .to_os_string();

    fs::create_dir_all(&files_dir).map_err(|e| {
        format!(
            "Cannot create trash folder \"{}\": {e}",
            files_dir.display()
        )
    })?;
    fs::create_dir_all(&info_dir).map_err(|e| {
        format!(
            "Cannot create trash info folder \"{}\": {e}",
            info_dir.display()
        )
    })?;

    let info_contents = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode_path(&original_abs),
        trash_timestamp_now()
    );

    let mut counter: u64 = 1;
    loop {
        if counter > 100_000 {
            return Err(format!(
                "Could not find an available name in \"{}\" for \"{}\"",
                files_dir.display(),
                path.display()
            ));
        }

        let dest_name = if counter == 1 {
            base_name.clone()
        } else {
            let mut candidate = base_name.clone();
            candidate.push(format!(".{counter}"));
            candidate
        };
        counter += 1;

        let dest_entry = files_dir.join(&dest_name);
        let mut info_file_name = dest_name.clone();
        info_file_name.push(".trashinfo");
        let info_path = info_dir.join(info_file_name);

        if entry_exists_no_follow(&dest_entry) || entry_exists_no_follow(&info_path) {
            continue;
        }

        // Reserve the info file name atomically so concurrent trash operations do not reuse it.
        let mut info_writer = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Could not create trash info file \"{}\": {e}",
                    info_path.display()
                ));
            }
        };
        if let Err(e) = info_writer
            .write_all(info_contents.as_bytes())
            .and_then(|_| info_writer.flush())
        {
            drop(info_writer);
            let _ = fs::remove_file(&info_path);
            return Err(format!(
                "Could not write trash info file \"{}\": {e}",
                info_path.display()
            ));
        }
        drop(info_writer);

        match fs::rename(path, &dest_entry) {
            Ok(()) => return Ok(true),
            // EXDEV (errno 18 on Linux and the BSDs): trash is on a different filesystem.
            Err(e) if e.raw_os_error() == Some(18) => {
                if let Err(copy_err) = copy_entry_no_follow(path, &dest_entry, control, progress) {
                    cleanup_trash_artifacts(&dest_entry, &info_path);
                    if control.is_stopped() {
                        return Ok(false);
                    }
                    return Err(format!(
                        "Could not move \"{}\" to trash across filesystems: {copy_err}",
                        path.display()
                    ));
                }
                // The copy is complete: from here on stopping would leave two halves.
                if let Err(remove_err) = remove_entry_no_follow(path) {
                    // Keep the completed trash copy and its info file: deleting them here could
                    // lose data if removing the original directory failed partway through.
                    return Err(format!(
                        "Copied \"{}\" into the trash but could not remove the original: {remove_err}",
                        path.display()
                    ));
                }
                return Ok(true);
            }
            Err(e) => {
                let _ = fs::remove_file(&info_path);
                return Err(format!(
                    "Could not move \"{}\" to trash: {e}",
                    path.display()
                ));
            }
        }
    }
}

/// Percent-encode path bytes for a trashinfo `Path=` value (RFC 3986 path style).
///
/// Unreserved characters (`A-Z a-z 0-9 - . _ ~`) and `/` pass through; all other bytes, including
/// UTF-8 continuation bytes, become uppercase `%XX`.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn percent_encode_path(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;

    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

/// Current UTC time formatted as `YYYY-MM-DDTHH:MM:SS`.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn trash_timestamp_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
}

/// Convert days since 1970-01-01 to a proleptic Gregorian `(year, month, day)`.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// Copy a file, directory tree, or symlink without following symlinks.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn copy_entry_no_follow(
    src: &Path,
    dst: &Path,
    control: &Control,
    progress: &JobProgress,
) -> Result<(), String> {
    use std::os::unix::fs::symlink;

    if !control.checkpoint() {
        return Err("stopped".into());
    }

    let meta =
        fs::symlink_metadata(src).map_err(|e| format!("cannot read \"{}\": {e}", src.display()))?;
    let file_type = meta.file_type();

    if file_type.is_symlink() {
        let target = fs::read_link(src)
            .map_err(|e| format!("cannot read symlink \"{}\": {e}", src.display()))?;
        symlink(&target, dst)
            .map_err(|e| format!("cannot create symlink \"{}\": {e}", dst.display()))?;
        return Ok(());
    }

    if file_type.is_dir() {
        fs::create_dir(dst)
            .map_err(|e| format!("cannot create folder \"{}\": {e}", dst.display()))?;
        let entries = fs::read_dir(src)
            .map_err(|e| format!("cannot read folder \"{}\": {e}", src.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|e| format!("cannot read an entry in \"{}\": {e}", src.display()))?;
            copy_entry_no_follow(
                &entry.path(),
                &dst.join(entry.file_name()),
                control,
                progress,
            )?;
        }
        fs::set_permissions(dst, meta.permissions())
            .map_err(|e| format!("cannot preserve permissions on \"{}\": {e}", dst.display()))?;
        return Ok(());
    }

    if file_type.is_file() {
        progress.set_current(&src.to_string_lossy());
        copy_file(src, dst, &meta, control, progress)
            .map_err(|e| format!("cannot copy \"{}\": {e}", src.display()))?;
        progress.add(1, 0);
        return Ok(());
    }

    Err(format!(
        "cannot move special file \"{}\" to trash",
        src.display()
    ))
}

/// Copy one file with its permissions and dates, stopping between blocks when asked to.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn copy_file(
    src: &Path,
    dst: &Path,
    meta: &fs::Metadata,
    control: &Control,
    progress: &JobProgress,
) -> std::io::Result<()> {
    use std::io::{Read, Write};

    let mut from = fs::File::open(src)?;
    let mut to = fs::File::create_new(dst)?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if !control.checkpoint() {
            return Err(std::io::Error::other("stopped"));
        }
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n])?;
        progress.add(0, n as u64);
    }
    let mut times = fs::FileTimes::new();
    if let Ok(t) = meta.modified() {
        times = times.set_modified(t);
    }
    if let Ok(t) = meta.accessed() {
        times = times.set_accessed(t);
    }
    let _ = to.set_times(times);
    to.set_permissions(meta.permissions())
}

/// Remove an entry without following symlinks.
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn remove_entry_no_follow(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn cleanup_trash_artifacts(dest_entry: &Path, info_path: &Path) {
    let _ = remove_entry_no_follow(dest_entry);
    let _ = fs::remove_file(info_path);
}

#[cfg(target_os = "macos")]
fn trash_macos(path: &Path) -> Result<(), String> {
    use std::process::Command;

    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "cannot locate the Trash folder: HOME is not set".to_string())?;
    let trash_dir = PathBuf::from(home).join(".Trash");

    if let (Some(candidate), Some(resolved_trash)) =
        (resolved_entry_path(path), canonicalize_lenient(&trash_dir))
    {
        if candidate.starts_with(&resolved_trash) {
            return Err(format!("\"{}\" is already in the Trash", path.display()));
        }
    }
    let trash_abs = clean_absolute(&trash_dir);
    refuse_if_protected(
        path,
        std::slice::from_ref(&trash_abs),
        "refusing to move the Trash folder or one of its parents",
    )?;

    let base_name = path
        .file_name()
        .ok_or_else(|| {
            format!(
                "Cannot move \"{}\" to Trash: path has no file name",
                path.display()
            )
        })?
        .to_os_string();

    fs::create_dir_all(&trash_dir).map_err(|e| {
        format!(
            "Cannot create Trash folder \"{}\": {e}",
            trash_dir.display()
        )
    })?;

    let mut counter: u64 = 1;
    let dest = loop {
        if counter > 100_000 {
            return Err(format!(
                "Could not find an available name in \"{}\" for \"{}\"",
                trash_dir.display(),
                path.display()
            ));
        }
        let candidate_name = if counter == 1 {
            base_name.clone()
        } else {
            let mut candidate = base_name.clone();
            candidate.push(format!(".{counter}"));
            candidate
        };
        counter += 1;
        let candidate = trash_dir.join(candidate_name);
        if !entry_exists_no_follow(&candidate) {
            break candidate;
        }
    };

    match fs::rename(path, &dest) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            let path_str = path.to_str().ok_or_else(|| {
                format!(
                    "Could not move \"{}\" to Trash: path is not valid Unicode (rename failed: {rename_err})",
                    path.display()
                )
            })?;
            let script = format!(
                "tell application \"Finder\" to delete POSIX file {}",
                applescript_string(path_str)
            );
            match Command::new("osascript").arg("-e").arg(&script).output() {
                Ok(output) if output.status.success() => Ok(()),
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let detail = if stderr.trim().is_empty() {
                        "osascript exited with an error"
                    } else {
                        stderr.trim()
                    };
                    Err(format!(
                        "Could not move \"{}\" to Trash (rename failed: {rename_err}; Finder fallback failed: {detail})",
                        path.display()
                    ))
                }
                Err(e) => Err(format!(
                    "Could not move \"{}\" to Trash (rename failed: {rename_err}; could not run osascript: {e})",
                    path.display()
                )),
            }
        }
    }
}

/// Quote a string as an AppleScript string literal.
#[cfg(target_os = "macos")]
fn applescript_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Send an entry to the Windows Recycle Bin with SHFileOperationW.
#[cfg(windows)]
fn trash_windows(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };

    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.push(0);
    from.push(0); // SHFILEOPSTRUCTW requires a double-NUL-terminated string.

    // Windows deletes what does not fit in the Recycle Bin; the last flag makes it ask first.
    let flags =
        (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING)
            as u16;
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: flags,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // Shell extensions called along the way expect COM on this thread.
    let com = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    let result = unsafe { SHFileOperationW(&mut op) };
    if com >= 0 {
        unsafe { CoUninitialize() };
    }
    if result != 0 {
        return Err(format!(
            "Could not move \"{}\" to the Recycle Bin (Windows error {result})",
            path.display()
        ));
    }
    if op.fAnyOperationsAborted != 0 {
        return Err(format!(
            "Moving \"{}\" to the Recycle Bin was cancelled or aborted",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!(
                "saffron-remove-{label}-{}-{nanos}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn path_str(path: &Path) -> &str {
        path.to_str().expect("test paths are UTF-8")
    }

    #[test]
    fn permanent_delete_removes_file_and_directory() {
        let temp = TempDir::new("delete");
        let file = temp.path().join("file.txt");
        fs::write(&file, b"data").unwrap();
        delete_permanently(path_str(&file), &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&file).is_err());

        let dir = temp.path().join("folder");
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::write(dir.join("nested").join("child.txt"), b"child").unwrap();
        delete_permanently(path_str(&dir), &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&dir).is_err());
    }

    #[test]
    fn permanent_delete_rejects_empty_missing_and_roots() {
        let temp = TempDir::new("bad");
        let missing = temp.path().join("missing");

        assert!(delete_permanently("", &Control::new(), &JobProgress::new()).is_err());
        assert!(delete_permanently("   ", &Control::new(), &JobProgress::new()).is_err());
        assert!(move_to_trash("", &Control::new(), &JobProgress::new()).is_err());
        assert!(move_to_trash("   ", &Control::new(), &JobProgress::new()).is_err());
        assert!(
            delete_permanently(path_str(&missing), &Control::new(), &JobProgress::new()).is_err()
        );
        assert!(move_to_trash(path_str(&missing), &Control::new(), &JobProgress::new()).is_err());
        assert!(delete_permanently("/", &Control::new(), &JobProgress::new()).is_err());
        assert!(move_to_trash("/", &Control::new(), &JobProgress::new()).is_err());

        #[cfg(windows)]
        {
            assert!(delete_permanently("C:\\", &Control::new(), &JobProgress::new()).is_err());
            assert!(move_to_trash("C:\\", &Control::new(), &JobProgress::new()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn permanent_delete_removes_symlink_not_target() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new("delete-symlink");
        let target = temp.path().join("target");
        fs::create_dir_all(&target).unwrap();
        let kept = target.join("keep.txt");
        fs::write(&kept, b"keep").unwrap();

        let link = temp.path().join("link");
        symlink(&target, &link).unwrap();

        delete_permanently(path_str(&link), &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(fs::symlink_metadata(&target).unwrap().is_dir());
        assert_eq!(fs::read(&kept).unwrap(), b"keep");
    }

    #[cfg(target_os = "linux")]
    fn test_url_encode(path: &Path) -> String {
        let text = path.to_str().expect("test paths are UTF-8");
        let mut out = String::new();
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
                out.push(byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn freedesktop_trash_file_writes_info() {
        let temp = TempDir::new("trash-file");
        let data_home = temp.path().join("xdg-data");
        let source = temp.path().join("café 100% done.txt");
        fs::write(&source, b"payload").unwrap();

        trash_into(&source, &data_home, &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&source).is_err());

        let trashed = data_home
            .join("Trash")
            .join("files")
            .join("café 100% done.txt");
        assert_eq!(fs::read(&trashed).unwrap(), b"payload");

        let info = data_home
            .join("Trash")
            .join("info")
            .join("café 100% done.txt.trashinfo");
        let contents = fs::read_to_string(&info).unwrap();
        assert!(contents.ends_with('\n'));
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "[Trash Info]");
        assert_eq!(
            lines[1],
            format!("Path={}", test_url_encode(&clean_absolute(&source)))
        );

        let date = lines[2]
            .strip_prefix("DeletionDate=")
            .expect("DeletionDate line");
        assert_eq!(date.len(), 19);
        let bytes = date.as_bytes();
        assert_eq!(bytes[4], b'-');
        assert_eq!(bytes[7], b'-');
        assert_eq!(bytes[10], b'T');
        assert_eq!(bytes[13], b':');
        assert_eq!(bytes[16], b':');
        for (index, byte) in bytes.iter().enumerate() {
            if !matches!(index, 4 | 7 | 10 | 13 | 16) {
                assert!(byte.is_ascii_digit(), "non-digit in timestamp: {date}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn freedesktop_trash_directory_and_unique_names() {
        let temp = TempDir::new("trash-collision");
        let data_home = temp.path().join("xdg");
        let files_dir = data_home.join("Trash").join("files");
        let info_dir = data_home.join("Trash").join("info");

        let source = temp.path().join("folder");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("nested").join("child.txt"), b"child").unwrap();
        trash_into(&source, &data_home, &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&source).is_err());
        assert_eq!(
            fs::read(files_dir.join("folder").join("nested").join("child.txt")).unwrap(),
            b"child"
        );
        assert!(info_dir.join("folder.trashinfo").is_file());

        fs::create_dir(&source).unwrap();
        fs::write(source.join("second.txt"), b"second").unwrap();
        trash_into(&source, &data_home, &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&source).is_err());
        assert_eq!(
            fs::read(files_dir.join("folder.2").join("second.txt")).unwrap(),
            b"second"
        );
        assert!(info_dir.join("folder.2.trashinfo").is_file());
        assert_eq!(
            fs::read(files_dir.join("folder").join("nested").join("child.txt")).unwrap(),
            b"child"
        );
        assert!(info_dir.join("folder.trashinfo").is_file());

        fs::write(&source, b"third").unwrap();
        trash_into(&source, &data_home, &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&source).is_err());
        assert_eq!(fs::read(files_dir.join("folder.3")).unwrap(), b"third");
        assert!(info_dir.join("folder.3.trashinfo").is_file());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn freedesktop_trash_moves_symlink_without_following() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new("trash-symlink");
        let data_home = temp.path().join("xdg");
        let target = temp.path().join("real.txt");
        fs::write(&target, b"real data").unwrap();

        let link = temp.path().join("link.txt");
        symlink(&target, &link).unwrap();

        trash_into(&link, &data_home, &Control::new(), &JobProgress::new()).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"real data");

        let trashed_link = data_home.join("Trash").join("files").join("link.txt");
        let meta = fs::symlink_metadata(&trashed_link).unwrap();
        assert!(meta.file_type().is_symlink());
        assert_eq!(fs::read_link(&trashed_link).unwrap(), target);
        assert!(
            data_home
                .join("Trash")
                .join("info")
                .join("link.txt.trashinfo")
                .is_file()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn freedesktop_trash_refuses_trash_directory_and_ancestors() {
        let temp = TempDir::new("trash-guard");
        let data_home = temp.path().join("xdg");
        fs::create_dir_all(&data_home).unwrap();

        // data_home is an ancestor of data_home/Trash.
        assert!(trash_into(&data_home, &data_home, &Control::new(), &JobProgress::new()).is_err());
        assert!(fs::symlink_metadata(&data_home).unwrap().is_dir());

        let trash_dir = data_home.join("Trash");
        fs::create_dir_all(trash_dir.join("files")).unwrap();
        fs::create_dir_all(trash_dir.join("info")).unwrap();
        let marker = trash_dir.join("files").join("marker.txt");
        fs::write(&marker, b"marker").unwrap();

        // The Trash directory itself, its files subdirectory, and a root all fail.
        assert!(trash_into(&trash_dir, &data_home, &Control::new(), &JobProgress::new()).is_err());
        assert!(fs::symlink_metadata(&trash_dir).unwrap().is_dir());
        assert!(
            trash_into(
                &trash_dir.join("files"),
                &data_home,
                &Control::new(),
                &JobProgress::new()
            )
            .is_err()
        );
        assert_eq!(fs::read(&marker).unwrap(), b"marker");
        assert!(
            trash_into(
                Path::new("/"),
                &data_home,
                &Control::new(),
                &JobProgress::new()
            )
            .is_err()
        );
    }
}
