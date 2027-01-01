//! "Scan with Saffron" in Explorer's right-click menu, for the current Windows user.

/// The command Explorer runs. `%V` is the folder; `\.` keeps the backslash of a drive like
/// `C:\` from swallowing the closing quote.
#[cfg_attr(not(windows), allow(dead_code))]
fn command(exe: &str) -> String {
    format!(r#""{exe}" --path "%V\.""#)
}

/// Add or remove the entry. Adding it again corrects it after Saffron was moved.
pub fn set(enabled: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    return imp::set(r"Software\Classes", enabled);
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
    };

    /// Folders, the empty space inside one, and drives.
    const PLACES: [&str; 3] = ["Directory", r"Directory\Background", "Drive"];

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn check(code: u32) -> io::Result<()> {
        match code {
            0 => Ok(()),
            code => Err(io::Error::from_raw_os_error(code as i32)),
        }
    }

    fn write(key: &str, values: &[(&str, &str)]) -> io::Result<()> {
        let mut handle: HKEY = null_mut();
        // SAFETY: the name is NUL-terminated and the handle is written on success.
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(key).as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                null(),
                &mut handle,
                null_mut(),
            )
        })?;
        let result = values.iter().try_for_each(|(name, value)| {
            let (name, value) = (wide(name), wide(value));
            // SAFETY: the handle is open and the size is that of the value in bytes.
            check(unsafe {
                RegSetValueExW(
                    handle,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    value.as_ptr().cast(),
                    (value.len() * 2) as u32,
                )
            })
        });
        // SAFETY: opened above.
        unsafe { RegCloseKey(handle) };
        result
    }

    pub fn set(classes: &str, enabled: bool) -> io::Result<()> {
        for place in PLACES {
            let key = format!(r"{classes}\{place}\shell\Saffron");
            if enabled {
                let exe = std::env::current_exe()?;
                let exe = exe.to_string_lossy();
                let values = [
                    ("", "Scan with Saffron"),
                    ("Icon", &format!("\"{exe}\"")),
                    // One window at a time; each would ask for administrator rights.
                    ("MultiSelectModel", "Single"),
                ];
                write(&key, &values)?;
                write(&format!(r"{key}\command"), &[("", &super::command(&exe))])?;
            } else {
                // SAFETY: the name is NUL-terminated.
                match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&key).as_ptr()) } {
                    ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => {}
                    code => check(code)?,
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn entries_are_added_and_removed() {
            let base = format!(r"Software\SaffronTest-{}", std::process::id());
            let query = |key: &str| {
                let out = std::process::Command::new("reg")
                    .args(["query", &format!(r"HKCU\{key}"), "/s"])
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).into_owned()
            };
            // Removing what is not there is fine.
            set(&base, false).unwrap();
            set(&base, true).unwrap();
            set(&base, true).unwrap();
            let all = query(&base);
            assert_eq!(all.matches("Scan with Saffron").count(), 3, "{all}");
            assert_eq!(all.matches(r#"--path "%V\.""#).count(), 3, "{all}");
            set(&base, false).unwrap();
            assert!(!query(&base).contains("Saffron\\command"));
            // SAFETY: the name is NUL-terminated.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&base).as_ptr()) };
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn command_quotes_the_program_and_the_folder() {
        assert_eq!(
            super::command(r"D:\My Tools\saffron.exe"),
            r#""D:\My Tools\saffron.exe" --path "%V\.""#
        );
        // What Explorer makes of it for a drive, read back by Windows' own rules.
        #[cfg(windows)]
        assert_eq!(
            std::path::absolute(r"C:\\.").unwrap(),
            std::path::Path::new(r"C:\")
        );
    }
}
