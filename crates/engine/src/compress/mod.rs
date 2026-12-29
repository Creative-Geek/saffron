//! Transparent file compression, done by the file system itself.
//!
//! - **Windows (NTFS):** the same per-file compression as `compact.exe /exe` (WOF).
//! - **Linux (btrfs):** rewriting files compressed through the defragment ioctl.
//!
//! Files stay readable by every program. On Windows a file that is opened for writing is
//! uncompressed again by the system, so this suits files that rarely change.
//!
//! A run works from a [`Plan`] made from a finished scan. Workers take files off that fixed list
//! with one shared counter: there is no queue to fill, drain or wait on, so stopping and pausing
//! always take effect after the files being worked on.
//!
//! The Windows part is adapted from Freaky/Compactor (MIT, see `THIRD_PARTY_NOTICES.md`).

mod estimate;
mod known;
mod plan;

#[cfg(target_os = "linux")]
#[path = "btrfs.rs"]
mod platform;
#[cfg(windows)]
#[path = "wof.rs"]
mod platform;
#[cfg(not(any(windows, target_os = "linux")))]
#[path = "unsupported.rs"]
mod platform;

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

pub use known::Known;
pub use plan::{DEFAULT_EXCLUDES, Excludes, Plan, PlanOptions, plan};

use crate::jobs::{Control, JobProgress};

/// Compression methods. Which ones apply depends on the [`Backend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    Xpress4k,
    Xpress8k,
    Xpress16k,
    Lzx,
    Lzo,
    Zstd,
}

impl Codec {
    pub const WINDOWS: [Codec; 4] = [
        Codec::Xpress4k,
        Codec::Xpress8k,
        Codec::Xpress16k,
        Codec::Lzx,
    ];
    pub const BTRFS: [Codec; 2] = [Codec::Lzo, Codec::Zstd];

    /// Stable name for settings files.
    pub fn id(self) -> &'static str {
        match self {
            Codec::Xpress4k => "xpress4k",
            Codec::Xpress8k => "xpress8k",
            Codec::Xpress16k => "xpress16k",
            Codec::Lzx => "lzx",
            Codec::Lzo => "lzo",
            Codec::Zstd => "zstd",
        }
    }

    pub fn from_id(id: &str) -> Option<Codec> {
        Self::WINDOWS
            .into_iter()
            .chain(Self::BTRFS)
            .find(|c| c.id() == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// NTFS on Windows 10 or later.
    Wof,
    /// btrfs. `uncompress` needs Linux 6.17 or later.
    Btrfs { uncompress: bool },
}

impl Backend {
    pub fn codecs(self) -> &'static [Codec] {
        match self {
            Backend::Wof => &Codec::WINDOWS,
            Backend::Btrfs { .. } => &Codec::BTRFS,
        }
    }

    pub fn can_uncompress(self) -> bool {
        !matches!(self, Backend::Btrfs { uncompress: false })
    }
}

/// What the file system holding `path` can do, or a short reason why it cannot compress.
pub fn support(path: &Path) -> Result<Backend, String> {
    platform::support(path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Compress {
        codec: Codec,
        /// btrfs: also have files created in these folders later compressed.
        new_files: bool,
    },
    Uncompress,
}

/// How well a drive takes several compress tasks at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Storage {
    Ssd,
    /// Also storage that does not say what it is.
    Hdd,
    /// btrfs: the kernel uses all cores for one task already, and what a task saved is read from
    /// the free space, which two tasks would share.
    OneTask,
}

/// The drive holding `path`: a name to compare, and its kind.
pub fn drive(path: &Path) -> (String, Storage) {
    platform::drive(path)
}

/// Files being compressed at the same time by all tasks together. More than the processor has
/// cores for makes nothing faster and the computer sluggish.
struct Slots {
    used: Mutex<usize>,
    freed: Condvar,
}

static SLOTS: Slots = Slots {
    used: Mutex::new(0),
    freed: Condvar::new(),
};

struct Slot(&'static Slots);

impl Slots {
    /// Wait a moment for a slot. `None` lets the caller see a pause or stop before it goes on
    /// waiting.
    fn take(&'static self) -> Option<Slot> {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        // A core to spare keeps the computer usable, where there are enough of them.
        let max = if cpus > 4 { cpus - 1 } else { cpus };
        let used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        let (mut used, _) = self
            .freed
            .wait_timeout_while(used, Duration::from_millis(50), |used| *used >= max)
            .unwrap_or_else(|e| e.into_inner());
        if *used >= max {
            return None;
        }
        *used += 1;
        Some(Slot(self))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *self.0.used.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.freed.notify_one();
    }
}

/// What happened to one file.
#[derive(Debug)]
enum FileResult {
    /// On-disk size before and after; equal when the file system does not tell (btrfs).
    Changed {
        before: u64,
        after: u64,
    },
    /// Already in the wanted state.
    Already,
    Incompressible,
    /// Shares data with other files, so rewriting it could use more space.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Shared,
    /// Read-only, system, cloud-only and other files left alone on purpose.
    Special,
    InUse,
    Denied,
    /// Deleted or replaced since the scan.
    Gone,
    Failed(io::Error),
    /// Nothing else on this drive will work either (disk full, unsupported).
    Fatal(String),
}

/// How a run ended. Every planned file that was reached is counted in exactly one of the fields
/// from `changed` to `failed`.
#[derive(Debug, Default, Clone)]
pub struct Report {
    pub changed: u64,
    pub already: u64,
    pub incompressible: u64,
    pub shared: u64,
    pub special: u64,
    pub in_use: u64,
    pub denied: u64,
    pub gone: u64,
    pub failed: u64,
    pub first_error: Option<String>,
    /// Why the run gave up early.
    pub fatal: Option<String>,
    /// The user stopped it.
    pub stopped: bool,
    /// Change in on-disk use, positive when space was freed. On btrfs this is the change in the
    /// drive's free space, which other programs also affect.
    pub saved: i64,
    pub measured_from_free_space: bool,
    /// New on-disk sizes by tree node, where the file system tells them.
    pub updates: Vec<(u32, u64)>,
    /// Planned files found in another state than the scan saw: changed since then, or through
    /// another hard link in this run.
    stale: Vec<usize>,
}

impl Report {
    /// Files looked at, whatever the outcome.
    pub fn reached(&self) -> u64 {
        self.changed
            + self.already
            + self.incompressible
            + self.shared
            + self.special
            + self.in_use
            + self.denied
            + self.gone
            + self.failed
    }

    fn count(&mut self, plan_file: &plan::PlanFile, path: &Path, result: FileResult) {
        match result {
            FileResult::Changed { before, after } => {
                self.changed += 1;
                self.saved += before as i64 - after as i64;
                if before != after {
                    self.updates.push((plan_file.node, round_up(after)));
                }
            }
            FileResult::Already => self.already += 1,
            FileResult::Incompressible => self.incompressible += 1,
            FileResult::Shared => self.shared += 1,
            FileResult::Special => self.special += 1,
            FileResult::InUse => self.in_use += 1,
            FileResult::Denied => self.denied += 1,
            FileResult::Gone => self.gone += 1,
            FileResult::Failed(e) => {
                self.failed += 1;
                self.first_error
                    .get_or_insert_with(|| format!("{}: {e}", path.display()));
            }
            FileResult::Fatal(reason) => {
                self.failed += 1;
                self.fatal.get_or_insert(reason);
            }
        }
    }

    fn merge(&mut self, other: Report) {
        self.changed += other.changed;
        self.already += other.already;
        self.incompressible += other.incompressible;
        self.shared += other.shared;
        self.special += other.special;
        self.in_use += other.in_use;
        self.denied += other.denied;
        self.gone += other.gone;
        self.failed += other.failed;
        self.saved += other.saved;
        self.updates.extend(other.updates);
        self.stale.extend(other.stale);
        self.first_error = self.first_error.take().or(other.first_error);
        self.fatal = self.fatal.take().or(other.fatal);
    }
}

/// Everything one worker needs besides the file itself.
struct Context<'a> {
    operation: Operation,
    known: &'a Known,
    /// Hard-linked files already taken by a worker: (volume, file id).
    links: Mutex<std::collections::HashSet<(u64, u64)>>,
}

impl Context<'_> {
    /// True the first time a hard-linked file comes up.
    fn claim(&self, id: (u64, u64)) -> bool {
        self.links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id)
    }
}

/// Compress or uncompress every file of `plan`. Blocks until done or stopped. Never panics on a
/// single bad file; the returned report always covers all files that were changed.
pub fn run(
    plan: &Plan,
    operation: Operation,
    known: &Known,
    control: &Control,
    progress: &JobProgress,
) -> Report {
    progress.set_totals(plan.files.len() as u64, plan.bytes);
    let mut report = Report::default();
    let Some(root) = plan.roots.first() else {
        return report;
    };
    let worker = control.worker();
    if control.is_stopped() {
        report.stopped = true;
        return report;
    }
    let free_before = platform::free_space(root);
    platform::prepare_folders(plan, operation, control);

    let context = Context {
        operation,
        known,
        links: Mutex::default(),
    };
    let next = AtomicUsize::new(0);
    let fatal: OnceLock<()> = OnceLock::new();
    let work = || {
        let mut report = Report::default();
        let mut dir = plan::DirPath::default();
        while fatal.get().is_none() && control.checkpoint() {
            let Some(_slot) = SLOTS.take() else {
                continue;
            };
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(file) = plan.files.get(index) else {
                break;
            };
            let path = plan.path(file, &mut dir);
            progress.set_current(&path.to_string_lossy());
            let result = catch_unwind(AssertUnwindSafe(|| platform::process(&path, &context)))
                .unwrap_or_else(|_| FileResult::Failed(io::Error::other("internal error")));
            match &result {
                FileResult::Changed { before, after } => {
                    progress.add_changed(*before as i64 - *after as i64)
                }
                FileResult::Failed(_) => progress.add_failed(),
                FileResult::Fatal(_) => {
                    let _ = fatal.set(());
                    progress.add_failed();
                }
                FileResult::Already if file.done == (operation == Operation::Uncompress) => {
                    report.stale.push(index)
                }
                _ => {}
            }
            report.count(file, &path, result);
            progress.add(1, file.size);
        }
        report
    };
    let workers = platform::worker_count(&plan.roots, operation);
    #[cfg(test)]
    let workers = tests::forced_workers().unwrap_or(workers);
    let workers = workers.min(plan.files.len());
    std::thread::scope(|scope| {
        let extra: Vec<_> = (1..workers)
            .map(|_| {
                let guard = control.worker();
                scope.spawn(|| {
                    let _guard = guard;
                    work()
                })
            })
            .collect();
        report.merge(work());
        // Only waiting from here on, which must not count as a file still being finished.
        drop(worker);
        for thread in extra {
            if let Ok(part) = thread.join() {
                report.merge(part);
            }
        }
    });
    known.save();
    // Looked up last, when every hard link has its final size.
    let mut dir = plan::DirPath::default();
    for index in std::mem::take(&mut report.stale) {
        let file = &plan.files[index];
        if let Some(size) = platform::size_on_disk(&plan.path(file, &mut dir)) {
            report.updates.push((file.node, round_up(size)));
        }
    }
    report.stopped = control.is_stopped() && report.reached() < plan.files.len() as u64;
    if let (Some(before), Some(after)) = (free_before, platform::free_space(root)) {
        report.saved = after as i64 - before as i64;
        report.measured_from_free_space = true;
    }
    report
}

/// Sizes on disk count whole clusters, as scans do.
fn round_up(size: u64) -> u64 {
    size.div_ceil(4096) * 4096
}

/// Whether sampled parts of the file shrink by more than 5 percent.
fn worth_compressing(file: &std::fs::File, len: u64) -> io::Result<bool> {
    Ok(estimate::sample_file(file, len)? < 0.95)
}

#[cfg(test)]
mod tests;
