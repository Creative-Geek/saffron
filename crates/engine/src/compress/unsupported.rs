//! Systems without per-file compression support in Saffron.

use std::path::{Path, PathBuf};

use super::{Backend, Context, FileResult, Operation, Plan, Storage};

pub fn support(_path: &Path) -> Result<Backend, String> {
    Err("Compression is not available on this system".into())
}

pub fn free_space(_path: &Path) -> Option<u64> {
    None
}

pub fn size_on_disk(_path: &Path) -> Option<u64> {
    None
}

pub fn prepare_folders(_plan: &Plan, _operation: Operation, _control: &crate::jobs::Control) {}

pub fn drive(_path: &Path) -> (String, Storage) {
    (String::new(), Storage::OneTask)
}

pub fn worker_count(_roots: &[PathBuf], _operation: Operation) -> usize {
    1
}

pub fn process(_path: &Path, _context: &Context) -> FileResult {
    FileResult::Fatal("Compression is not available on this system".into())
}
