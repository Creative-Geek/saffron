//! Embeds the Saffron app icon and version info into Windows executables when building on a
//! Windows host with the MSVC resource compiler available. No extra crate dependencies: the
//! script invokes the Windows SDK `rc.exe` directly and links the compiled `.res` into bins.
//! Skipped cleanly (with a warning, not an error) when rc.exe can't be located.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[allow(dead_code)]
fn find_rc() -> Option<PathBuf> {
    // 1. On PATH.
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    // 2. Windows 10/11 SDK under Program Files (x86)\Windows Kits\10\bin\<version>\x64\rc.exe.
    let pf = env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
    let kits = Path::new(&pf).join("Windows Kits").join("10").join("bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(&kits)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for v in versions.into_iter().rev() {
        for arch in ["x64", "x86", "arm64"] {
            let rc = v.join(arch).join("rc.exe");
            if rc.is_file() {
                return Some(rc);
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    #[cfg(windows)]
    {
        let Some(rc) = find_rc() else {
            println!("cargo:warning=rc.exe not found; skipping Windows exe icon/version resource");
            return;
        };
        let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
        let Some(ico) = fs::canonicalize("assets/app.ico").ok() else {
            println!("cargo:warning=assets/app.ico missing; skipping Windows exe resource");
            return;
        };
        let ico = ico.to_string_lossy().replace('\\', "\\\\");
        let script = format!(
            "1 ICON \"{ico}\"\n\
             1 VERSIONINFO\n\
             FILEVERSION 0,1,0,0\n\
             PRODUCTVERSION 0,1,0,0\n\
             BEGIN\n\
               BLOCK \"StringFileInfo\"\n\
               BEGIN\n\
                 BLOCK \"040904b0\"\n\
                 BEGIN\n\
                   VALUE \"ProductName\", \"Saffron\"\n\
                   VALUE \"FileDescription\", \"Saffron disk usage explorer\"\n\
                   VALUE \"FileVersion\", \"1.0.0\"\n\
                   VALUE \"ProductVersion\", \"1.0.0\"\n\
                   VALUE \"OriginalFilename\", \"saffron.exe\"\n\
                 END\n\
               END\n\
               BLOCK \"VarFileInfo\"\n\
               BEGIN\n\
                 VALUE \"Translation\", 0x409, 1200\n\
               END\n\
             END\n"
        );
        let rc_path = out.join("saffron.rc");
        let res_path = out.join("saffron.res");
        fs::write(&rc_path, script).expect("write rc script");
        let status = Command::new(&rc)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res_path)
            .arg(&rc_path)
            .status();
        match status {
            Ok(s) if s.success() && res_path.is_file() => {
                println!("cargo:rustc-link-arg-bins={}", res_path.display());
            }
            Ok(s) => println!(
                "cargo:warning=rc.exe failed ({s}); skipping Windows exe icon/version resource"
            ),
            Err(e) => {
                println!("cargo:warning=could not run rc.exe ({e}); skipping Windows exe resource")
            }
        }
    }
    // Cross-checking for Windows from a non-Windows host skips the exe resource silently.
}
