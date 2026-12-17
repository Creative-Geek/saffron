//! Lightweight file logging and the panic/crash handler.
//!
//! Logs live under a per-user directory (overridable with `SAFFRON_LOG_DIR`):
//! - Windows: `%LOCALAPPDATA%\Saffron\logs`
//! - macOS: `~/Library/Logs/Saffron`
//! - Linux/BSD: `$XDG_STATE_HOME/saffron/logs` or `~/.local/state/saffron/logs`
//! - fallback: `<temp>/saffron-logs`
//!
//! `saffron.log` holds short session/scan/delete/update lines (rotated to `saffron.prev.log`
//! past 2 MiB). On a panic the hook writes a full `crash-<time>-<pid>.log` report (version, OS,
//! thread, location, message, forced backtrace) and, for an interactive Windows build, shows a
//! native message box with the crash message and the report path.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Directory for Saffron logs/crash reports.
pub fn resolve_log_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("SAFFRON_LOG_DIR")
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(p) = std::env::var("LOCALAPPDATA")
            && !p.trim().is_empty()
        {
            return PathBuf::from(p).join("Saffron").join("logs");
        }
        if let Ok(p) = std::env::var("APPDATA")
            && !p.trim().is_empty()
        {
            return PathBuf::from(p).join("Saffron").join("logs");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Logs")
                .join("Saffron");
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(p) = std::env::var("XDG_STATE_HOME")
            && !p.trim().is_empty()
        {
            return PathBuf::from(p).join("saffron").join("logs");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("saffron")
                .join("logs");
        }
    }
    std::env::temp_dir().join("saffron-logs")
}

fn utc_now() -> (i64, u32, u32, u32, u32, u32, u32) {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = d.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { y + 1 } else { y };
    (
        year,
        month,
        day,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
        d.subsec_millis(),
    )
}

/// Human-readable UTC timestamp, e.g. `2026-12-17 09:41:12 UTC`.
pub fn timestamp_utc() -> String {
    let (y, m, d, h, mi, s, _) = utc_now();
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

fn file_timestamp() -> String {
    let (y, m, d, h, mi, s, ms) = utc_now();
    format!("{y:04}{m:02}{d:02}-{h:02}{mi:02}{s:02}-{ms:03}")
}

/// Append one line to `<dir>/saffron.log`, rotating past 2 MiB.
pub fn append_line_in(dir: &Path, line: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("saffron.log");
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.len() > 2 * 1024 * 1024
    {
        let _ = std::fs::rename(&path, dir.join("saffron.prev.log"));
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(file, "{line}")
}

/// Append a log line when logging has been initialized by [`init`]. No-op in unit tests
/// (which never call `main`) so test runs do not touch the user's log directory.
pub fn log_line(level: &str, msg: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let dir = resolve_log_dir();
    let line = format!("{} {:<5} {}", timestamp_utc(), level, msg);
    let _ = append_line_in(&dir, &line);
}

/// Build the detailed crash report text written on panic.
pub fn format_crash_report(message: &str, location: &str, thread: &str, backtrace: &str) -> String {
    let bt = backtrace.trim_end();
    format!(
        "Saffron crash report\n\
         =====================\n\
         Version: v{}\n\
         OS: {} {}\n\
         Time: {}\n\
         Pid: {}\n\
         Thread: {}\n\
         Location: {}\n\
         Message: {}\n\
         \n\
         Backtrace:\n\
         {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        timestamp_utc(),
        std::process::id(),
        thread,
        location,
        message,
        if bt.is_empty() { "(unavailable)" } else { bt }
    )
}

/// Write a crash report into `dir` and return its path.
pub fn write_crash_report_in(dir: &Path, report: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!(
        "crash-{}-{}.log",
        file_timestamp(),
        std::process::id()
    ));
    std::fs::write(&path, report)?;
    Ok(path)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn show_error_box(title: &str, body: &str) {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    fn wide(s: &str) -> Vec<u16> {
        Path::new(s)
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect()
    }
    let title_w = wide(title);
    let body_w = wide(body);
    unsafe {
        let _ = MessageBoxW(
            std::ptr::null_mut(),
            body_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Install the crash/panic hook and write the session start line. Call once at startup.
/// `interactive` controls whether Windows shows a native error box on panic (false for
/// headless snapshot/tooling/CLI runs).
pub fn init(interactive: bool) {
    ENABLED.store(true, Ordering::Relaxed);
    let dir = resolve_log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let args: Vec<String> = std::env::args().skip(1).take(16).collect();
    log_line(
        "INFO",
        &format!(
            "Saffron v{} starting ({} {}, pid {}, log dir {}, args {:?})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::process::id(),
            dir.display(),
            args
        ),
    );

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed thread")
            .to_string();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let report = format_crash_report(&payload, &location, &thread, &backtrace);
        let dir = resolve_log_dir();
        let saved_path = write_crash_report_in(&dir, &report).ok();
        let saved = saved_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(could not write crash report)".to_string());
        log_line(
            "ERROR",
            &format!("PANIC at {location}: {payload} — crash report: {saved}"),
        );
        let _ = writeln!(
            io::stderr(),
            "\nSaffron crashed: {payload}\nCrash report saved to: {saved}\n{report}"
        );
        #[cfg(windows)]
        if interactive {
            let msg = format!(
                "Saffron encountered an unexpected error and needs to close.\n\n{payload}\n{location}\n\nA crash report was saved to:\n{saved}\n\nPlease include this file when reporting the problem."
            );
            show_error_box("Saffron — Unexpected Error", &msg);
        }
        #[cfg(not(windows))]
        let _ = interactive;
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_report_and_log_files_are_written() {
        let dir = std::env::temp_dir().join(format!(
            "saffron-logging-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let report = format_crash_report(
            "boom message",
            "app/src/main.rs:42:7",
            "main",
            "0: backtrace line",
        );
        assert!(report.contains("Version: v"));
        assert!(report.contains("boom message"));
        assert!(report.contains("app/src/main.rs:42:7"));
        assert!(report.contains("Thread: main"));
        assert!(report.contains("0: backtrace line"));
        assert!(report.contains(&format!("Pid: {}", std::process::id())));

        let crash = write_crash_report_in(&dir, &report).unwrap();
        assert!(crash.starts_with(&dir));
        let name = crash.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("crash-") && name.ends_with(".log"));
        assert_eq!(std::fs::read_to_string(&crash).unwrap(), report);

        append_line_in(&dir, "2026-01-01 00:00:00 UTC INFO  first").unwrap();
        append_line_in(&dir, "2026-01-01 00:00:01 UTC INFO  second").unwrap();
        let log = std::fs::read_to_string(dir.join("saffron.log")).unwrap();
        assert!(log.contains("first") && log.contains("second"));
        assert!(timestamp_utc().ends_with(" UTC"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
