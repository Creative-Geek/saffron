//! OS integration actions triggered only by explicit user commands (context menu, keyboard):
//! reveal/select in the system file manager, open a folder or file, and the exact Windows
//! Explorer command-line quoting (paths with spaces must be quoted individually).

use std::process::Command;

#[cfg(windows)]
use crate::network;

/// The argument passed to `explorer.exe` to select `path` in its parent folder.
/// Explorer expects the `/select,` switch followed by the quoted path — quoting the whole
/// argument (`"/select,C:\Users\Jane Doe\file"`) makes Explorer fall back to Documents when
/// the path contains spaces.
#[allow(dead_code)]
pub fn windows_reveal_arg(path: &str) -> String {
    // A drive root like `C:\` ends with a backslash; quoting it would let a Windows parser
    // treat the trailing `\"` as an escape, and it has no spaces anyway.
    if path.len() <= 3 && path.ends_with("\\") {
        format!("/select,{path}")
    } else {
        format!("/select,\"{path}\"")
    }
}

/// The argument passed to `explorer.exe` to open a folder.
#[allow(dead_code)]
pub fn windows_open_arg(path: &str) -> String {
    if path.len() <= 3 && path.ends_with("\\") {
        path.to_string()
    } else {
        format!("\"{path}\"")
    }
}

/// Quote one argument for a Windows child-process command line (CommandLineToArgvW rules).
#[allow(dead_code)]
pub fn windows_quote_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }
    if !arg.chars().any(|c| c.is_whitespace() || c == '"') {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    // Backslashes before the closing quote must be doubled.
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Build the `lpParameters` string for relaunching this app with the same arguments.
#[allow(dead_code)]
pub fn windows_relaunch_params(args: &[String]) -> String {
    args.iter()
        .map(|a| windows_quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The full path of Explorer. A bare `explorer.exe` would be looked up next to Saffron first,
/// so a planted file there would run with Saffron's administrator rights.
#[cfg(windows)]
fn explorer_exe() -> std::path::PathBuf {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;

    let mut buf = [0u16; 260];
    // SAFETY: the buffer is writable for the length passed.
    let len = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let dir = if len > 0 && len < buf.len() {
        std::ffi::OsString::from_wide(&buf[..len])
    } else {
        r"C:\Windows".into()
    };
    std::path::PathBuf::from(dir).join("explorer.exe")
}

/// Show an entry without opening it, for imported scans (recorded in tests).
pub fn reveal_entry(path: &str) -> bool {
    #[cfg(test)]
    {
        REVEALED.with_borrow_mut(|r| r.push(path.to_string()));
        true
    }
    #[cfg(not(test))]
    {
        reveal_in_file_manager(path)
    }
}

#[cfg(test)]
thread_local! {
    pub static REVEALED: std::cell::RefCell<Vec<String>> = Default::default();
}

/// Select a file/folder in the OS file manager. Never opens or deletes anything.
#[cfg_attr(test, allow(dead_code))]
pub fn reveal_in_file_manager(path: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        Command::new(explorer_exe())
            .raw_arg(windows_reveal_arg(path))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::Stdio;
        Command::new("open")
            .args(["-R", path])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::process::Stdio;
        let parent = std::path::Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new(path));
        Command::new("xdg-open")
            .arg(parent)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        false
    }
}

/// Open a folder in the file manager, or a file with its default application.
pub fn open_entry(path: &str, is_dir: bool) -> bool {
    // Tests record the request instead of launching anything on the host.
    #[cfg(test)]
    {
        OPENED.with_borrow_mut(|o| o.push((path.to_string(), is_dir)));
        true
    }
    #[cfg(not(test))]
    {
        if is_dir {
            open_folder_in_file_manager(path)
        } else {
            open_with_default(path)
        }
    }
}

#[cfg(test)]
thread_local! {
    pub static OPENED: std::cell::RefCell<Vec<(String, bool)>> = Default::default();
}

/// Open a folder in the system file manager.
#[cfg_attr(test, allow(dead_code))]
pub fn open_folder_in_file_manager(path: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        Command::new(explorer_exe())
            .raw_arg(windows_open_arg(path))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        open_with_default(path)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        open_with_default(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        false
    }
}

/// Open a file (or folder) with the OS default application.
pub fn open_with_default(path: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        // Saffron usually runs elevated. Going through Explorer hands the file to the normal
        // desktop shell, so what it launches does not inherit administrator rights.
        open_folder_in_file_manager(path)
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::Stdio;
        Command::new("open")
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::process::Stdio;
        Command::new("xdg-open")
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        false
    }
}

/// On Windows, always attempt to relaunch the app elevated (UAC) with the same arguments.
/// If the user grants elevation, the elevated instance takes over and this process exits.
/// If elevation is declined or unavailable, return so the app continues unelevated and the
/// engine falls back from MFT to the directory walker. `--elevated` marks the relaunched child
/// so it never loops; already-elevated processes return immediately.
#[cfg(windows)]
pub fn ensure_elevated_or_continue() {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &str) -> Vec<u16> {
        Path::new(s)
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.iter().any(|a| a == "--elevated") {
        return;
    }
    if unsafe { IsUserAnAdmin() } != 0 {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe_str = exe.to_string_lossy().into_owned();
    // The elevated Saffron does not see network drive letters.
    let drives = network::drives();
    let args = network::elevated_args(&args, &drives, |path| {
        std::path::absolute(path)
            .map_or_else(|_| path.to_string(), |p| p.to_string_lossy().into_owned())
    });
    let params = windows_relaunch_params(&args);
    let verb = wide("runas");
    let file = wide(&exe_str);
    let params_w = if params.is_empty() {
        None
    } else {
        Some(wide(&params))
    };
    let cwd_w = std::env::current_dir()
        .ok()
        .map(|d| d.to_string_lossy().into_owned())
        .map(|d| {
            if network::is_network(&d) || network::address_of(&d, &drives).is_some() {
                std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())
            } else {
                d
            }
        })
        .map(|d| wide(&d));
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            cwd_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    if (result as isize) > 32 {
        // Elevated instance is starting; hand over to it.
        std::process::exit(0);
    }
    // Permission denied / UAC cancelled / elevation unavailable: keep running unelevated.
}
