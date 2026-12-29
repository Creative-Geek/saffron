//! Remembers files that did not shrink, so running again over a big folder skips them without
//! reading them. An entry covers one version of a file (path, size, modification time), so an
//! edited file is tried again.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use super::Codec;

/// Entries written at once while running, so a crash loses little.
const BATCH: usize = 256;

#[derive(Debug, Default)]
struct Inner {
    path: Option<PathBuf>,
    seen: HashSet<u128>,
    unsaved: Vec<u128>,
}

#[derive(Debug, Default)]
pub struct Known(Mutex<Inner>);

impl Known {
    /// Load the list from `path`; a missing or unreadable file just means nothing is known yet.
    pub fn load(path: &Path) -> Self {
        let mut seen = HashSet::new();
        let mut bytes = Vec::new();
        if let Ok(mut file) = File::open(path) {
            let _ = file.lock_shared();
            let _ = file.read_to_end(&mut bytes);
        }
        for entry in bytes.chunks_exact(16) {
            seen.insert(u128::from_le_bytes(entry.try_into().expect("16 bytes")));
        }
        Known(Mutex::new(Inner {
            path: Some(path.to_owned()),
            seen,
            unsaved: Vec::new(),
        }))
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn contains(&self, path: &Path, size: u64, modified: u64, codec: Codec) -> bool {
        self.inner()
            .seen
            .contains(&key(path, size, modified, codec))
    }

    pub(super) fn insert(&self, path: &Path, size: u64, modified: u64, codec: Codec) {
        let key = key(path, size, modified, codec);
        let mut inner = self.inner();
        if inner.seen.insert(key) {
            inner.unsaved.push(key);
            if inner.unsaved.len() >= BATCH {
                let _ = inner.save();
            }
        }
    }

    pub fn save(&self) {
        let _ = self.inner().save();
    }
}

impl Inner {
    fn save(&mut self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if self.unsaved.is_empty() {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        // Another Saffron window may be appending too.
        file.lock()?;
        let end = file.metadata()?.len();
        // Overwrite a partial entry left by a crash.
        file.seek(SeekFrom::Start(end - end % 16))?;
        let bytes: Vec<u8> = self.unsaved.iter().flat_map(|k| k.to_le_bytes()).collect();
        file.write_all(&bytes)?;
        self.unsaved.clear();
        Ok(())
    }
}

/// 128-bit FNV-1a: stable across versions and good enough to tell files apart.
fn key(path: &Path, size: u64, modified: u64, codec: Codec) -> u128 {
    let mut hash = 0x6c62272e07bb014262b821756295c58d_u128;
    let mut add = |bytes: &[u8]| {
        for &b in bytes {
            hash = (hash ^ u128::from(b)).wrapping_mul(0x0000000001000000000000000000013b);
        }
    };
    add(path.as_os_str().as_encoded_bytes());
    add(&[0]);
    add(&size.to_le_bytes());
    add(&modified.to_le_bytes());
    add(codec.id().as_bytes());
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn remembers_one_version_of_a_file_and_survives_a_torn_write() {
        let temp = TempDir::new("known");
        let store = temp.path().join("sub/known.dat");
        let file = Path::new("/a/b.bin");
        let known = Known::load(&store);
        known.insert(file, 10, 20, Codec::Zstd);
        known.save();
        OpenOptions::new()
            .append(true)
            .open(&store)
            .unwrap()
            .write_all(b"torn")
            .unwrap();
        let known = Known::load(&store);
        assert!(known.contains(file, 10, 20, Codec::Zstd));
        assert!(!known.contains(file, 10, 21, Codec::Zstd));
        assert!(!known.contains(file, 10, 20, Codec::Lzo));
        known.insert(file, 10, 21, Codec::Zstd);
        known.save();
        let known = Known::load(&store);
        assert!(known.contains(file, 10, 20, Codec::Zstd));
        assert!(known.contains(file, 10, 21, Codec::Zstd));
        assert_eq!(std::fs::metadata(&store).unwrap().len(), 32);
    }
}
