//! Cancellation token and lock-free scan progress counters, shared by the walkers and MFT
//! reader. The UI polls [`Progress::snapshot`] from its frame loop; workers only do relaxed
//! atomic adds.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

/// Cheap cloneable cancel flag. Workers check [`CancelToken::is_cancelled`] periodically and
/// stop descending; the scan returns its partial tree with `cancelled = true`.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Shared progress counters. Cloning yields another handle to the same counters.
#[derive(Clone, Debug)]
pub struct Progress(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    files: AtomicU64,
    dirs: AtomicU64,
    /// Logical bytes of files accounted so far (hard links counted once).
    bytes: AtomicU64,
    /// Allocated bytes accounted so far.
    allocated: AtomicU64,
    errors: AtomicU64,
    /// Raw bytes read so far (MFT chunks, etc.).
    io_bytes: AtomicU64,
    /// Total raw bytes expected for the current read (e.g. MFT stream length), or 0 when the
    /// backend cannot estimate it (directory walkers). Used for a determinate progress bar.
    total_io_bytes: AtomicU64,
    done: AtomicBool,
    started: Instant,
}

impl Default for Progress {
    fn default() -> Self {
        Self::new()
    }
}

impl Progress {
    pub fn new() -> Self {
        Progress(Arc::new(Inner {
            files: AtomicU64::new(0),
            dirs: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            allocated: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            io_bytes: AtomicU64::new(0),
            total_io_bytes: AtomicU64::new(0),
            done: AtomicBool::new(false),
            started: Instant::now(),
        }))
    }

    pub(crate) fn add_counts(&self, files: u64, dirs: u64, bytes: u64, allocated: u64) {
        if files != 0 {
            self.0.files.fetch_add(files, Ordering::Relaxed);
        }
        if dirs != 0 {
            self.0.dirs.fetch_add(dirs, Ordering::Relaxed);
        }
        if bytes != 0 {
            self.0.bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        if allocated != 0 {
            self.0.allocated.fetch_add(allocated, Ordering::Relaxed);
        }
    }

    pub(crate) fn add_errors(&self, n: u64) {
        if n != 0 {
            self.0.errors.fetch_add(n, Ordering::Relaxed);
        }
    }

    pub(crate) fn add_io_bytes(&self, n: u64) {
        if n != 0 {
            self.0.io_bytes.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// Set the expected raw I/O total when the backend knows it (MFT stream length).
    pub(crate) fn set_total_io_bytes(&self, n: u64) {
        self.0.total_io_bytes.store(n, Ordering::Relaxed);
    }

    /// Replace the live counters with exact final totals (called once the tree is built).
    pub(crate) fn set_counts(&self, files: u64, dirs: u64, bytes: u64, allocated: u64) {
        self.0.files.store(files, Ordering::Relaxed);
        self.0.dirs.store(dirs, Ordering::Relaxed);
        self.0.bytes.store(bytes, Ordering::Relaxed);
        self.0.allocated.store(allocated, Ordering::Relaxed);
    }

    pub(crate) fn finish(&self) {
        self.0.done.store(true, Ordering::Release);
    }

    /// A consistent-enough point-in-time reading for a status UI (each field is atomic).
    pub fn snapshot(&self) -> ProgressSnapshot {
        let i = &self.0;
        ProgressSnapshot {
            files: i.files.load(Ordering::Relaxed),
            dirs: i.dirs.load(Ordering::Relaxed),
            bytes: i.bytes.load(Ordering::Relaxed),
            allocated: i.allocated.load(Ordering::Relaxed),
            errors: i.errors.load(Ordering::Relaxed),
            io_bytes: i.io_bytes.load(Ordering::Relaxed),
            total_io_bytes: i.total_io_bytes.load(Ordering::Relaxed),
            elapsed_ms: i.started.elapsed().as_secs_f64() * 1000.0,
            done: i.done.load(Ordering::Acquire),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProgressSnapshot {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub allocated: u64,
    pub errors: u64,
    pub io_bytes: u64,
    /// Expected raw I/O bytes for a determinate bar; 0 means the total is unknown.
    pub total_io_bytes: u64,
    pub elapsed_ms: f64,
    pub done: bool,
}
