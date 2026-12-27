//! In-app updates: download a signed manifest from the release, fetch the small patch from the
//! running version (or the whole compressed program), check it, swap the executable.
//!
//! Saffron often runs elevated, so nothing is installed unless the manifest carries a valid
//! Ed25519 signature from the release key, names a newer version, and the resulting program
//! matches the size and SHA-256 written in it.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::update::{self, CURRENT_VERSION, REPO};

/// Public half of the release signing key; the private half is a CI secret.
pub const PUBLIC_KEY: &[u8; 32] = include_bytes!("../assets/update-key.pub");

/// Name of this build in the manifest, or `None` where no builds are published.
pub const PLATFORM: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("windows-x86_64")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("linux-x86_64")
} else {
    None
};

const MANIFEST: &str = "update.json";
const SIGNATURE: &str = "update.json.sig";
/// Nothing Saffron publishes comes near this; it bounds what a bad server can make us hold.
const MAX_BYTES: u64 = 400 << 20;

/// Bytes received and expected for the file being downloaded.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub done: Arc<AtomicU64>,
    pub total: Arc<AtomicU64>,
}

/// Reads the release file `name`, at most `limit` bytes.
pub type Fetch<'a> = dyn Fn(&str, u64) -> Result<Vec<u8>, String> + 'a;

struct Download {
    name: String,
    size: u64,
}

fn download(v: &Value) -> Option<Download> {
    let name = v.get("name")?.as_str()?;
    let size = v.get("size")?.as_u64()?;
    (size <= MAX_BYTES && !name.contains(['/', '\\'])).then(|| Download {
        name: name.to_string(),
        size,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn verified_manifest(fetch: &Fetch, key: &[u8; 32]) -> Result<Value, String> {
    let body = fetch(MANIFEST, 1 << 20)?;
    let signature = fetch(SIGNATURE, 64)?;
    let signature = Signature::from_slice(&signature)
        .map_err(|_| "The update signature is malformed".to_string())?;
    VerifyingKey::from_bytes(key)
        .and_then(|k| k.verify_strict(&body, &signature))
        .map_err(|_| "The update is not signed by Saffron's release key".to_string())?;
    serde_json::from_slice(&body).map_err(|e| format!("Invalid update manifest: {e}"))
}

/// Decompress `packed` (against `old` when it is a patch) into at most `size` bytes.
fn unpack(packed: &[u8], old: Option<&[u8]>, size: u64) -> Result<Vec<u8>, String> {
    let fail = |e: std::io::Error| format!("Could not unpack the update: {e}");
    let mut decoder = zstd::stream::read::Decoder::with_ref_prefix(packed, old.unwrap_or_default())
        .map_err(fail)?;
    decoder.window_log_max(29).map_err(fail)?;
    let mut out = Vec::with_capacity(size as usize);
    decoder.take(size + 1).read_to_end(&mut out).map_err(fail)?;
    Ok(out)
}

/// Build the new program from the release `version`, using `current` (the running program)
/// for the patch route. Returns the verified bytes.
pub fn prepare(
    fetch: &Fetch,
    key: &[u8; 32],
    platform: &str,
    running: &str,
    version: &str,
    current: &[u8],
) -> Result<Vec<u8>, String> {
    let manifest = verified_manifest(fetch, key)?;
    let signed = manifest["version"].as_str().unwrap_or_default();
    if signed != version.trim_start_matches(['v', 'V']) || !update::is_newer(signed, running) {
        return Err(format!(
            "The update manifest is for version {signed:?}, not {version}"
        ));
    }
    let entry = &manifest["assets"][platform];
    let (Some(size), Some(hash)) = (entry["size"].as_u64(), entry["sha256"].as_str()) else {
        return Err("This release has no in-app update for this system".into());
    };
    if size > MAX_BYTES {
        return Err("The update is implausibly large".into());
    }
    let attempt = |file: &Value, old: Option<&[u8]>| -> Result<Vec<u8>, String> {
        let file = download(file).ok_or("Invalid update manifest")?;
        let packed = fetch(&file.name, file.size)?;
        let new = unpack(&packed, old, size)?;
        if new.len() as u64 != size || sha256_hex(&new) != hash {
            return Err("The downloaded update does not match its checksum".into());
        }
        Ok(new)
    };
    let have = sha256_hex(current);
    let patch = entry["patches"]
        .as_array()
        .and_then(|p| p.iter().find(|p| p["from_sha256"] == have.as_str()));
    if let Some(patch) = patch {
        match attempt(patch, Some(current)) {
            Ok(new) => return Ok(new),
            Err(e) => crate::logging::log_line("WARN", &format!("patch failed, using full: {e}")),
        }
    }
    attempt(&entry["full"], None)
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    exe.with_file_name(name)
}

/// Replace the program at `exe` with `new`, leaving `exe` as it was on failure.
pub fn install(exe: &Path, new: &[u8]) -> Result<(), String> {
    let fail = |e: std::io::Error| {
        format!(
            "Could not replace {}: {e}. Download the new version from the release page instead.",
            exe.display()
        )
    };
    let staged = sibling(exe, ".new");
    let _ = fs::remove_file(&staged);
    let write = || -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        f.write_all(new)?;
        f.set_permissions(fs::metadata(exe)?.permissions())?;
        f.sync_all()
    };
    let swap = || -> std::io::Result<()> {
        // Windows will not overwrite a running program, but it will rename it.
        if cfg!(windows) {
            let old = sibling(exe, ".old");
            let _ = fs::remove_file(&old);
            fs::rename(exe, &old)?;
            fs::rename(&staged, exe).inspect_err(|_| {
                let _ = fs::rename(&old, exe);
            })
        } else {
            fs::rename(&staged, exe)
        }
    };
    write().and_then(|()| swap()).map_err(|e| {
        let _ = fs::remove_file(&staged);
        fail(e)
    })
}

/// Remove the previous program left behind by an update on Windows.
pub fn remove_leftovers() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = fs::remove_file(sibling(&exe, ".old"));
    }
}

fn http_fetch(tag: &str, progress: &Progress) -> impl Fn(&str, u64) -> Result<Vec<u8>, String> {
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    let agent = ureq::AgentBuilder::new()
        .https_only(true)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .user_agent(&format!("Saffron/{CURRENT_VERSION}"))
        .build();
    move |name, limit| {
        let response = agent
            .get(&format!("{base}/{name}"))
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(404, _) => {
                    "This release has no in-app update. Use the release page.".to_string()
                }
                e => format!("Download failed: {e}"),
            })?;
        progress.done.store(0, Ordering::Relaxed);
        progress.total.store(limit, Ordering::Relaxed);
        let mut reader = response.into_reader().take(limit + 1);
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let n = reader
                .read(&mut chunk)
                .map_err(|e| format!("Download failed: {e}"))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
            progress.done.store(out.len() as u64, Ordering::Relaxed);
        }
        if out.len() as u64 > limit {
            return Err("Download is larger than the release says".into());
        }
        Ok(out)
    }
}

/// Download release `tag` and put it in place of the running program. Blocking. Returns the
/// program's path, ready to be started again.
pub fn update_to(tag: &str, progress: &Progress) -> Result<PathBuf, String> {
    let platform = PLATFORM.ok_or("In-app updates are not available for this system")?;
    let exe = std::env::current_exe().map_err(|e| format!("Cannot locate Saffron: {e}"))?;
    let current = fs::read(&exe).map_err(|e| format!("Cannot read {}: {e}", exe.display()))?;
    let new = prepare(
        &http_fetch(tag, progress),
        PUBLIC_KEY,
        platform,
        CURRENT_VERSION,
        tag,
        &current,
    )?;
    install(&exe, &new)?;
    Ok(exe)
}
