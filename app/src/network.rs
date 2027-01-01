//! Network drives.
//!
//! Windows keeps drive letters apart for normal and administrator programs, so the elevated
//! Saffron does not see letters like `Z:`. The address behind a letter (`\\server\share`) works
//! in both, so the letters are only names here: everything is scanned by its address.

use std::io;
use std::path::Path;

/// A drive letter and the address it stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetDrive {
    pub letter: char,
    /// Like `\\server\share`, with no backslash at the end.
    pub address: String,
}

/// Hands the letters over to the elevated Saffron. One argument, so that older versions and
/// everything else that reads the arguments skip it as an unknown flag.
const ARG: &str = "--net-drives=";

impl NetDrive {
    fn new(letter: char, address: &str) -> Option<Self> {
        let address = address.trim_end_matches('\\');
        (letter.is_ascii_alphabetic() && is_network(address)).then(|| NetDrive {
            letter: letter.to_ascii_uppercase(),
            address: address.to_string(),
        })
    }

    /// Like `[Z:] Movies (192.168.1.80)`.
    pub fn label(&self) -> String {
        let mut parts = self.address[2..].split('\\');
        let server = parts.next().unwrap_or_default();
        match parts.next_back() {
            Some(share) => format!("[{}:] {share} ({server})", self.letter),
            None => format!("[{}:] {server}", self.letter),
        }
    }
}

/// Whether `path` is an address on another computer.
pub fn is_network(path: &str) -> bool {
    match path.strip_prefix(r"\\") {
        Some(rest) => {
            let special = rest.starts_with(r"?\") || rest.starts_with(r".\");
            (!special && !rest.is_empty() && !rest.starts_with('\\'))
                || rest
                    .get(..6)
                    .is_some_and(|p| p.eq_ignore_ascii_case(r"?\UNC\"))
        }
        None => false,
    }
}

/// The address for a path on one of `drives`, like `Z:\Movies`.
pub fn address_of(path: &str, drives: &[NetDrive]) -> Option<String> {
    let mut chars = path.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    if chars.next() != Some(':') {
        return None;
    }
    let rest = chars.as_str();
    if !rest.is_empty() && !rest.starts_with(['\\', '/']) {
        return None;
    }
    let drive = drives.iter().find(|d| d.letter == letter)?;
    let rest = rest.replace('/', "\\");
    Some(format!("{}{}", drive.address, rest.trim_end_matches('\\')))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn to_arg(drives: &[NetDrive]) -> Option<String> {
    let list: Vec<String> = drives
        .iter()
        // A share name can't contain this character.
        .map(|d| format!("{}{}", d.letter, d.address))
        .collect();
    (!list.is_empty()).then(|| format!("{ARG}{}", list.join("|")))
}

fn from_args(args: impl Iterator<Item = String>) -> Vec<NetDrive> {
    args.filter_map(|a| a.strip_prefix(ARG).map(str::to_string))
        .flat_map(|list| {
            list.split('|')
                .filter_map(|d| NetDrive::new(d.chars().next()?, d.get(1..)?))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The arguments for the elevated Saffron: the folder to scan in a form that it can find, and
/// the network drives it would not see. `absolute` completes a relative path.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn elevated_args(
    args: &[String],
    drives: &[NetDrive],
    absolute: impl Fn(&str) -> String,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut value_of = "";
    for arg in args {
        if arg.starts_with(ARG) {
            continue;
        }
        if value_of == "--method" || (arg.starts_with('-') && value_of != "--path") {
            out.push(arg.clone());
        } else {
            let path = absolute(arg);
            out.push(address_of(&path, drives).unwrap_or(path));
        }
        value_of = match arg.as_str() {
            "--path" | "--method" if value_of.is_empty() => arg,
            _ => "",
        };
    }
    out.extend(to_arg(drives));
    out.push("--elevated".to_string());
    out
}

/// The network drives of this user. Asks only Windows, never a server.
pub fn drives() -> Vec<NetDrive> {
    let mut all = imp::connected();
    all.extend(from_args(std::env::args()));
    // Those that reconnect at sign-in, for a Saffron that was started elevated.
    all.extend(imp::remembered());
    let mut out: Vec<NetDrive> = Vec::new();
    for d in all {
        if !out.iter().any(|o| o.letter == d.letter) {
            out.push(d);
        }
    }
    out.sort_by_key(|d| d.letter);
    out
}

/// Make sure the server lets us in, asking for the password if it has to. Does nothing for
/// local paths. Blocks while the server answers or Windows asks.
pub fn connect(path: &Path) -> io::Result<()> {
    if !is_network(&path.to_string_lossy()) {
        return Ok(());
    }
    match std::fs::read_dir(path) {
        Ok(_) => Ok(()),
        Err(e) if needs_sign_in(&e) => imp::sign_in(path),
        Err(e) => Err(e),
    }
}

/// The server answered, but not to this user.
pub fn needs_sign_in(e: &io::Error) -> bool {
    // Access denied, wrong password, sign-in failed, account restriction, disabled account.
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 86 | 1326 | 1327 | 1331))
}

/// Whether the server would let us delete this entry. Changes nothing. Anything but a clear no
/// counts as yes, and the deletion then tells what is wrong.
pub fn may_delete(path: &str) -> bool {
    imp::may_delete(path)
}

#[cfg(windows)]
mod imp {
    use std::fs::OpenOptions;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Component, Path};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_WRITE_PROTECT,
    };
    use windows_sys::Win32::NetworkManagement::WNet::{
        CONNECT_INTERACTIVE, NETRESOURCEW, RESOURCETYPE_DISK, WNetAddConnection3W,
        WNetGetConnectionW,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
    };
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    use super::NetDrive;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn text(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    pub fn connected() -> Vec<NetDrive> {
        const REMOTE: u32 = 4;
        ('A'..='Z')
            .filter_map(|letter| {
                let root = wide(&format!("{letter}:\\"));
                // SAFETY: NUL-terminated.
                if unsafe { GetDriveTypeW(root.as_ptr()) } != REMOTE {
                    return None;
                }
                let name = wide(&format!("{letter}:"));
                let mut buf = vec![0u16; 1024];
                let mut len = buf.len() as u32;
                // SAFETY: the buffer is writable for the length passed.
                let code = unsafe { WNetGetConnectionW(name.as_ptr(), buf.as_mut_ptr(), &mut len) };
                (code == 0)
                    .then(|| NetDrive::new(letter, &text(&buf)))
                    .flatten()
            })
            .collect()
    }

    pub fn remembered() -> Vec<NetDrive> {
        ('A'..='Z')
            .filter_map(|letter| {
                let key = wide(&format!(r"Network\{letter}"));
                let value = wide("RemotePath");
                let mut buf = vec![0u16; 1024];
                let mut bytes = (buf.len() * 2) as u32;
                // SAFETY: the strings are NUL-terminated and the buffer has the size passed.
                let code = unsafe {
                    RegGetValueW(
                        HKEY_CURRENT_USER,
                        key.as_ptr(),
                        value.as_ptr(),
                        RRF_RT_REG_SZ,
                        null_mut(),
                        buf.as_mut_ptr().cast(),
                        &mut bytes,
                    )
                };
                (code == 0)
                    .then(|| NetDrive::new(letter, &text(&buf)))
                    .flatten()
            })
            .collect()
    }

    /// Let Windows ask for a name and password, unless it has them saved.
    pub fn sign_in(path: &Path) -> io::Result<()> {
        let Some(Component::Prefix(share)) = path.components().next() else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let mut share: Vec<u16> = share.as_os_str().encode_wide().chain(Some(0)).collect();
        let resource = NETRESOURCEW {
            dwType: RESOURCETYPE_DISK,
            lpRemoteName: share.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: plain queries; the resource and its name outlive the call.
        let code = unsafe {
            // In front of Saffron's window, unless the user is in another program by now.
            let mut owner = GetForegroundWindow();
            let mut process = 0;
            GetWindowThreadProcessId(owner, &mut process);
            if process != std::process::id() {
                owner = null_mut();
            }
            WNetAddConnection3W(owner, &resource, null(), null(), CONNECT_INTERACTIVE)
        };
        match code {
            0 => std::fs::read_dir(path).map(drop),
            ERROR_CANCELLED => Err(io::Error::other("The sign-in was cancelled")),
            code => Err(io::Error::from_raw_os_error(code as i32)),
        }
    }

    pub fn may_delete(path: &str) -> bool {
        let opened = OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path);
        !opened.is_err_and(|e| {
            matches!(
                e.raw_os_error().map(|c| c as u32),
                Some(ERROR_ACCESS_DENIED | ERROR_WRITE_PROTECT)
            )
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    use std::path::Path;

    use super::NetDrive;

    pub fn connected() -> Vec<NetDrive> {
        Vec::new()
    }

    pub fn remembered() -> Vec<NetDrive> {
        Vec::new()
    }

    pub fn sign_in(_path: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn may_delete(_path: &str) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn letters_become_addresses() {
        let drives = [
            NetDrive::new('z', r"\\192.168.1.80\Z-Drive").unwrap(),
            NetDrive::new('N', r"\\nas\media\My Films\").unwrap(),
        ];
        assert_eq!(drives[0].label(), "[Z:] Z-Drive (192.168.1.80)");
        assert_eq!(drives[1].label(), "[N:] My Films (nas)");
        for (path, address) in [
            (r"Z:\", Some(r"\\192.168.1.80\Z-Drive")),
            ("z:", Some(r"\\192.168.1.80\Z-Drive")),
            (r"Z:\a b\c", Some(r"\\192.168.1.80\Z-Drive\a b\c")),
            ("N:/x/", Some(r"\\nas\media\My Films\x")),
            (r"C:\Users", None),
            ("Z:relative", None),
            ("/usr", None),
            ("", None),
        ] {
            assert_eq!(address_of(path, &drives).as_deref(), address, "{path}");
        }
        assert!(NetDrive::new('Z', "").is_none());
        for (path, network) in [
            (r"\\nas\media", true),
            (r"\\?\UNC\nas\media", true),
            (r"\\?\C:\x", false),
            (r"\\.\C:", false),
            (r"C:\x", false),
            ("/mnt", false),
            (r"\\", false),
            (r"\\é", true),
        ] {
            assert_eq!(is_network(path), network, "{path}");
        }
    }

    #[test]
    fn the_elevated_saffron_gets_the_drives_and_the_folder() {
        let drives = [
            NetDrive::new('Z', r"\\nas\z").unwrap(),
            NetDrive::new('Q', r"\\nas\My Films").unwrap(),
        ];
        let absolute = |p: &str| {
            if p.contains(':') {
                p.to_string()
            } else {
                format!(r"Z:\here\{p}")
            }
        };
        let args = elevated_args(
            &strings(&["--method", "walk", "--path", r"Z:\Movies"]),
            &drives,
            absolute,
        );
        assert_eq!(
            args,
            strings(&[
                "--method",
                "walk",
                "--path",
                r"\\nas\z\Movies",
                r"--net-drives=Z\\nas\z|Q\\nas\My Films",
                "--elevated",
            ])
        );
        assert_eq!(from_args(args.into_iter()), drives);
        // A plain folder, a relative one, and nothing at all.
        let first = |args: &[&str]| elevated_args(&strings(args), &drives, absolute)[0].clone();
        assert_eq!(first(&[r"C:\Users"]), r"C:\Users");
        assert_eq!(first(&["sub"]), r"\\nas\z\here\sub");
        assert_eq!(elevated_args(&[], &[], absolute), ["--elevated"]);
        assert!(from_args(strings(&["--net-drives=", "--net-drives=é|Zx"]).into_iter()).is_empty());
    }

    /// A share of this computer that only allows reading, as the CI machine can make one.
    #[cfg(windows)]
    #[test]
    fn a_read_only_share_can_be_scanned_but_not_changed() {
        if std::env::var_os("CI").is_none() {
            return;
        }
        let run = |program: &str, args: &[&str]| {
            let out = std::process::Command::new(program)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{program} {args:?}: {out:?}");
        };
        let dir = std::env::temp_dir().join(format!("saffron-share-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a.bin"), vec![1u8; 5000]).unwrap();
        let local = dir.to_string_lossy().into_owned();
        let shares = [("saffron-ro", "READ"), ("saffron-rw", "FULL")];
        for (name, right) in shares {
            run(
                "net",
                &[
                    "share",
                    &format!("{name}={local}"),
                    &format!("/GRANT:Everyone,{right}"),
                ],
            );
        }
        run("net", &["use", "Z:", r"\\localhost\saffron-ro"]);
        let drives = drives();
        let z = drives.iter().find(|d| d.letter == 'Z').unwrap();
        assert_eq!(z.address, r"\\localhost\saffron-ro");
        assert_eq!(z.label(), "[Z:] saffron-ro (localhost)");
        run("net", &["use", "Z:", "/delete", "/y"]);

        let root = &z.address;
        connect(Path::new(root)).unwrap();
        assert!(crate::drives::disk_info(root).is_some());
        let scan = saffron_engine::scan(root, &Default::default()).unwrap();
        assert_eq!(scan.tree.path(scan.tree.root), *root);
        let file = scan.tree.find(&format!(r"{root}\sub\a.bin")).unwrap();
        assert_eq!(scan.tree.node(file).size, 5000);
        assert_eq!(scan.tree.path(file), format!(r"{root}\sub\a.bin"));
        let reason = saffron_engine::compress::support(Path::new(root)).unwrap_err();
        assert!(reason.contains("network"), "{reason}");

        for entry in [r"sub", r"sub\a.bin"] {
            assert!(!may_delete(&format!(r"{root}\{entry}")), "{entry}");
            let writable = format!(r"\\localhost\saffron-rw\{entry}");
            assert!(may_delete(&writable), "{entry}");
        }
        assert!(dir.join("sub/a.bin").exists());
        assert!(connect(Path::new(r"\\localhost\saffron-none")).is_err());
        for (name, _) in shares {
            run("net", &["share", name, "/delete", "/y"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
