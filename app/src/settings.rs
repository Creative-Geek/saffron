//! User settings, kept as a small JSON file. Anything missing, damaged or unknown falls back to
//! its default, so an old or hand-edited file never keeps Saffron from starting.

use std::io;
use std::path::{Path, PathBuf};

use saffron_engine::SortKey;
use saffron_engine::compress::{Backend, Codec, DEFAULT_EXCLUDES};
use serde_json::{Map, Value, json};

use crate::state::{Basis, DepthMode};

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub check_updates: bool,
    /// Windows: ask for administrator rights at startup, for the fast scan of whole drives.
    pub elevate: bool,
    /// Windows: "Scan with Saffron" in Explorer's right-click menu.
    pub explorer_menu: bool,
    pub show_map: bool,
    pub show_types: bool,
    pub basis: Basis,
    pub depth: DepthMode,
    pub sort: SortKey,
    pub codec_windows: Codec,
    pub codec_btrfs: Codec,
    /// Name patterns never compressed.
    pub excludes: String,
    pub protect_games: bool,
    /// btrfs: files added to a compressed folder later are compressed too.
    pub compress_new_files: bool,
    /// Windows: compress tasks running at the same time on one drive.
    pub tasks_ssd: usize,
    pub tasks_hdd: usize,
}

/// Most compress tasks at once on one drive.
pub const MAX_TASKS: usize = 5;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            check_updates: false,
            elevate: true,
            explorer_menu: false,
            show_map: true,
            show_types: true,
            basis: Basis::Allocated,
            depth: DepthMode::All,
            sort: SortKey::Size,
            codec_windows: Codec::Lzx,
            codec_btrfs: Codec::Zstd,
            excludes: DEFAULT_EXCLUDES.to_string(),
            protect_games: true,
            compress_new_files: false,
            tasks_ssd: 5,
            tasks_hdd: 2,
        }
    }
}

/// Orders offered for the folder list, with their stable names.
pub const SORTS: [(SortKey, &str, &str); 4] = [
    (SortKey::Size, "size", "Size"),
    (SortKey::Allocated, "allocated", "Allocated"),
    (SortKey::Name, "name", "Name"),
    (SortKey::Modified, "modified", "Modified"),
];

pub const DEPTHS: [DepthMode; 5] = [
    DepthMode::One,
    DepthMode::Two,
    DepthMode::Three,
    DepthMode::Four,
    DepthMode::All,
];

impl Settings {
    pub fn codec(&self, backend: Backend) -> Codec {
        match backend {
            Backend::Wof => self.codec_windows,
            Backend::Btrfs { .. } => self.codec_btrfs,
        }
    }

    pub fn set_codec(&mut self, codec: Codec) {
        if Codec::WINDOWS.contains(&codec) {
            self.codec_windows = codec;
        } else {
            self.codec_btrfs = codec;
        }
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .map(|value: Value| Self::from_json(&value))
            .unwrap_or_default()
    }

    fn from_json(value: &Value) -> Self {
        let d = Settings::default();
        let flag = |key: &str, default: bool| value[key].as_bool().unwrap_or(default);
        let tasks = |key: &str, default: usize| {
            let n = value[key].as_u64().map_or(default, |n| n as usize);
            n.clamp(1, MAX_TASKS)
        };
        let word = |key: &str| value[key].as_str().unwrap_or_default();
        let codec = |key: &str, allowed: &[Codec], default: Codec| {
            Codec::from_id(word(key))
                .filter(|c| allowed.contains(c))
                .unwrap_or(default)
        };
        Settings {
            check_updates: flag("check_updates", d.check_updates),
            elevate: flag("elevate", d.elevate),
            explorer_menu: flag("explorer_menu", d.explorer_menu),
            show_map: flag("show_map", d.show_map),
            show_types: flag("show_types", d.show_types),
            basis: match word("map_size") {
                "logical" => Basis::Logical,
                _ => Basis::Allocated,
            },
            depth: DEPTHS
                .into_iter()
                .find(|m| m.label() == word("map_depth"))
                .unwrap_or(d.depth),
            sort: SORTS
                .into_iter()
                .find(|(_, id, _)| *id == word("sort"))
                .map_or(d.sort, |(key, _, _)| key),
            codec_windows: codec("compression", &Codec::WINDOWS, d.codec_windows),
            codec_btrfs: codec("compression_btrfs", &Codec::BTRFS, d.codec_btrfs),
            excludes: value["never_compress"]
                .as_str()
                .map_or(d.excludes, str::to_string),
            protect_games: flag("protect_directstorage_games", d.protect_games),
            compress_new_files: flag("compress_new_files", d.compress_new_files),
            tasks_ssd: tasks("compress_tasks_ssd", d.tasks_ssd),
            tasks_hdd: tasks("compress_tasks_hdd", d.tasks_hdd),
        }
    }

    /// Write the file in one step, so a crash never leaves half of it. Keys written by another
    /// version of Saffron are kept.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut out: Map<String, Value> = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let sort = SORTS.iter().find(|(key, _, _)| *key == self.sort);
        for (key, value) in [
            ("check_updates", json!(self.check_updates)),
            ("elevate", json!(self.elevate)),
            ("explorer_menu", json!(self.explorer_menu)),
            ("show_map", json!(self.show_map)),
            ("show_types", json!(self.show_types)),
            (
                "map_size",
                json!(match self.basis {
                    Basis::Logical => "logical",
                    Basis::Allocated => "allocated",
                }),
            ),
            ("map_depth", json!(self.depth.label())),
            ("sort", json!(sort.map_or("size", |(_, id, _)| *id))),
            ("compression", json!(self.codec_windows.id())),
            ("compression_btrfs", json!(self.codec_btrfs.id())),
            ("never_compress", json!(self.excludes)),
            ("protect_directstorage_games", json!(self.protect_games)),
            ("compress_new_files", json!(self.compress_new_files)),
            ("compress_tasks_ssd", json!(self.tasks_ssd)),
            ("compress_tasks_hdd", json!(self.tasks_hdd)),
        ] {
            out.insert(key.to_string(), value);
        }
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(dir)?;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&temp, serde_json::to_vec_pretty(&out)?)?;
        std::fs::rename(&temp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// `None` when the system does not say where settings belong; they then last for one session.
pub fn settings_path() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        env_dir("APPDATA")?.join("Saffron")
    } else if cfg!(target_os = "macos") {
        env_dir("HOME")?.join("Library/Application Support/Saffron")
    } else {
        env_dir("XDG_CONFIG_HOME")
            .or_else(|| Some(env_dir("HOME")?.join(".config")))?
            .join("saffron")
    };
    Some(dir.join("settings.json"))
}

/// The list of files that did not get smaller (see [`saffron_engine::compress::Known`]).
pub fn known_path() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        env_dir("LOCALAPPDATA")?.join("Saffron")
    } else {
        env_dir("XDG_CACHE_HOME")
            .or_else(|| Some(env_dir("HOME")?.join(".cache")))?
            .join("saffron")
    };
    Some(dir.join("incompressible.dat"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_damage() {
        let dir = std::env::temp_dir().join(format!("saffron-settings-{}", std::process::id()));
        let path = dir.join("deep/settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        let changed = Settings {
            check_updates: true,
            elevate: false,
            explorer_menu: true,
            show_map: false,
            show_types: false,
            basis: Basis::Logical,
            depth: DepthMode::Two,
            sort: SortKey::Name,
            codec_windows: Codec::Xpress4k,
            codec_btrfs: Codec::Lzo,
            excludes: "*.zip".into(),
            protect_games: false,
            compress_new_files: true,
            tasks_ssd: 3,
            tasks_hdd: 1,
        };
        changed.save(&path).unwrap();
        assert_eq!(Settings::load(&path), changed);
        // Another version's key stays; wrong types and values fall back one by one.
        std::fs::write(
            &path,
            r#"{"future": 1, "check_updates": "yes", "compression": "zstd", "show_map": false}"#,
        )
        .unwrap();
        let mixed = Settings::load(&path);
        assert_eq!(
            mixed,
            Settings {
                show_map: false,
                ..Settings::default()
            }
        );
        mixed.save(&path).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("future"));
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        Settings::default().save(&path).unwrap();
        assert_eq!(std::fs::read_dir(dir.join("deep")).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
