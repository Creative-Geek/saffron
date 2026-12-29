//! Long file operations in the background: the task list behind the button in the lower right.
//!
//! Each [`Job`] owns the [`Control`] its worker obeys. What a job is doing is always read from
//! that control and from [`Status`]; nothing keeps a second copy. A worker sends exactly one
//! result, and a worker that dies counts as a failed job, so a job can never stay "running".

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, OnceLock};

use rune::Waker;
use saffron_engine::compress::{
    self, Backend, Excludes, Known, Operation, Plan, PlanOptions, Storage,
};
use saffron_engine::jobs::{Control, JobProgress, JobSnapshot, Phase};
use saffron_engine::{CancelToken, Tree};

use crate::logging::log_line;
use crate::settings::Settings;
use crate::state::DeleteItem;
use crate::util::*;

/// A one-shot computation on a worker thread.
pub struct Task<T>(mpsc::Receiver<T>);

pub enum Poll<T> {
    Pending,
    Ready(T),
    /// The worker died without an answer.
    Lost,
}

impl<T: Send + 'static> Task<T> {
    pub fn spawn(waker: Option<Waker>, work: impl FnOnce() -> T + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let run = move || {
            if let Ok(value) = catch_unwind(AssertUnwindSafe(work)) {
                let _ = tx.send(value);
            }
            drop(tx);
            if let Some(wake) = waker {
                wake();
            }
        };
        // Without a thread the sender is dropped and the task reports `Lost`.
        let _ = std::thread::Builder::new().spawn(run);
        Task(rx)
    }

    pub fn poll(&self) -> Poll<T> {
        match self.0.try_recv() {
            Ok(value) => Poll::Ready(value),
            Err(TryRecvError::Empty) => Poll::Pending,
            Err(TryRecvError::Disconnected) => Poll::Lost,
        }
    }
}

/// Drop something big (a scan of millions of files) without holding up the window.
pub fn drop_later<T: Send + 'static>(value: T) {
    let _ = std::thread::Builder::new().spawn(move || drop(value));
}

pub enum Work {
    Delete {
        permanent: bool,
    },
    Compress {
        /// What to do, being worked out since the task was made.
        ready: mpsc::Receiver<Result<Option<Prepared>, String>>,
        /// Where to remember files that do not shrink.
        known: Option<PathBuf>,
    },
}

/// The files of a compress task and how to treat them.
pub struct Prepared {
    plan: Plan,
    operation: Operation,
    facts: Facts,
}

/// Kept from the plan for the result text.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts {
    /// Logical and on-disk size of everything selected, before the run.
    size: u64,
    on_disk: u64,
    already: u64,
    games: usize,
    planned: u64,
    excluded: u64,
    system_folders: bool,
}

/// The drives a compress task works on, once known.
pub type Drives = Arc<OnceLock<Vec<(String, Storage)>>>;

/// Work out what a compress task covers on a thread of its own, right away. A task that waits
/// for its turn then holds only the finished list, not the whole scan. The answer is `None` when
/// cancelled and an error when the drive can't do it.
pub fn prepare_compress(
    tree: Arc<Tree>,
    items: &[DeleteItem],
    uncompress: bool,
    settings: &Settings,
    cancel: &CancelToken,
    drives: &Drives,
    inline: bool,
) -> mpsc::Receiver<Result<Option<Prepared>, String>> {
    let (tx, rx) = mpsc::channel();
    let nodes: Vec<u32> = items.iter().map(|i| i.node).collect();
    let paths: Vec<String> = items.iter().map(|i| i.path.clone()).collect();
    let (settings, cancel, drives) = (settings.clone(), cancel.clone(), drives.clone());
    let work = move || {
        let _ = drives.set(drives_of(&paths));
        let backend = support_for(&paths)?;
        if uncompress && !backend.can_uncompress() {
            return Err("Uncompressing on btrfs needs Linux 6.17 or later".to_string());
        }
        let opts = PlanOptions {
            excludes: Excludes::parse(&settings.excludes).unwrap_or_default(),
            // DirectStorage is a Windows feature.
            include_direct_storage: !cfg!(windows) || !settings.protect_games,
            everything: uncompress,
        };
        let sum = |f: fn(&saffron_engine::Node) -> u64| -> u64 {
            nodes.iter().map(|&n| f(tree.node(n))).sum()
        };
        let (size, on_disk) = (sum(|n| n.size), sum(|n| n.allocated));
        let Some(plan) = compress::plan(&tree, &nodes, &opts, &cancel) else {
            return Ok(None);
        };
        Ok(Some(Prepared {
            facts: Facts {
                size,
                on_disk,
                already: plan.already.0,
                planned: plan.file_count(),
                excluded: plan.excluded.0,
                system_folders: plan.system_folders,
                games: if opts.include_direct_storage {
                    0
                } else {
                    plan.direct_storage.len()
                },
            },
            plan,
            operation: if uncompress {
                Operation::Uncompress
            } else {
                Operation::Compress {
                    codec: settings.codec(backend),
                    new_files: settings.compress_new_files,
                }
            },
        }))
    };
    let run = move || {
        // A panic drops the sender, which the task reports as a crash.
        let _ = tx.send(work());
    };
    if inline {
        run();
    } else {
        let _ = std::thread::Builder::new().spawn(run);
    }
    rx
}

/// One path for each folder that entries are in: they are on one drive, except for a drive root.
fn one_per_folder(paths: &[String]) -> impl Iterator<Item = &Path> {
    let mut checked = HashSet::new();
    paths
        .iter()
        .map(Path::new)
        .filter(move |p| p.parent().is_none() || checked.insert(p.parent()))
}

fn support_for(paths: &[String]) -> Result<Backend, String> {
    let mut found = Err("Nothing to do".to_string());
    for path in one_per_folder(paths) {
        found = Ok(compress::support(path)?);
    }
    found
}

fn drives_of(paths: &[String]) -> Vec<(String, Storage)> {
    let mut drives: Vec<(String, Storage)> = Vec::new();
    for path in one_per_folder(paths) {
        let drive = compress::drive(path);
        if !drives.contains(&drive) {
            drives.push(drive);
        }
    }
    drives
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Trash,
    Delete,
    Compress,
    Uncompress,
}

impl Kind {
    fn compresses(self) -> bool {
        matches!(self, Kind::Compress | Kind::Uncompress)
    }

    pub fn can_pause(self) -> bool {
        self != Kind::Trash
    }

    fn doing(self) -> &'static str {
        match self {
            Kind::Trash if cfg!(windows) => "Moving to Recycle Bin",
            Kind::Trash => "Moving to Trash",
            Kind::Delete => "Deleting",
            Kind::Compress => "Compressing",
            Kind::Uncompress => "Uncompressing",
        }
    }
}

/// What a worker reports back when it is done.
pub enum Outcome {
    Delete {
        /// Selected entries that are gone.
        removed: Vec<u32>,
        /// Selected entries still there, although parts of them may be gone.
        left: Vec<u32>,
        stopped: bool,
        error: Option<String>,
    },
    Compress(compress::Report, Facts),
    /// Nothing was touched, for this reason.
    Refused(String),
    /// The worker died.
    Crashed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Done,
    Stopped,
    /// Finished, but not everything worked.
    Partly,
    Failed,
}

pub enum Status {
    Queued(Work),
    Running(mpsc::Receiver<Outcome>),
    Ended { end: End, text: String },
}

pub struct Job {
    pub id: u64,
    pub kind: Kind,
    /// What is worked on, such as `“cache”` or `12 items`.
    pub what: String,
    pub items: Vec<DeleteItem>,
    /// The scan the item nodes belong to.
    pub generation: u64,
    pub control: Control,
    /// Ends the preparation of a compress task.
    pub cancel: CancelToken,
    /// For a compress task: where it works, which decides what it waits for.
    pub drives: Drives,
    pub progress: JobProgress,
    pub status: Status,
    /// Last counters read for display.
    pub shown: JobSnapshot,
    shown_phase: Phase,
    /// Seconds spent working, without pauses.
    active: f64,
    last_tick: Option<f64>,
}

impl Job {
    pub fn new(kind: Kind, items: Vec<DeleteItem>, generation: u64, work: Work) -> Self {
        let what = match items.as_slice() {
            [one] => {
                let name = Path::new(&one.path).file_name();
                name.map_or(one.path.clone(), |n| n.to_string_lossy().into_owned())
            }
            many => format!("{} items", fmt_thousands(many.len() as u64)),
        };
        Job {
            id: 0,
            kind,
            what,
            items,
            generation,
            control: Control::new(),
            cancel: CancelToken::new(),
            drives: Drives::default(),
            progress: JobProgress::new(),
            status: Status::Queued(work),
            shown: JobSnapshot::default(),
            shown_phase: Phase::Running,
            active: 0.0,
            last_tick: None,
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.status, Status::Ended { .. })
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, Status::Running(_))
    }

    pub fn stop(&self) {
        self.control.stop();
        self.cancel.cancel();
    }

    pub fn title(&self) -> String {
        match &self.status {
            Status::Ended { end, .. } => {
                let verb = match (self.kind, end) {
                    (_, End::Stopped) => return format!("Stopped: {} {}", self.doing(), self.what),
                    (Kind::Trash, End::Failed) => "Could not move",
                    (Kind::Delete, End::Failed) => "Could not delete",
                    (Kind::Compress, End::Failed) => "Could not compress",
                    (Kind::Uncompress, End::Failed) => "Could not uncompress",
                    (Kind::Trash, End::Partly) => "Partly moved",
                    (Kind::Delete, End::Partly) => "Partly deleted",
                    (Kind::Compress, End::Partly) => "Partly compressed",
                    (Kind::Uncompress, End::Partly) => "Partly uncompressed",
                    (Kind::Trash, End::Done) => "Moved",
                    (Kind::Delete, End::Done) => "Deleted",
                    (Kind::Compress, End::Done) => "Compressed",
                    (Kind::Uncompress, End::Done) => "Uncompressed",
                };
                match self.kind {
                    Kind::Trash => format!("{verb} to {}: {}", trash_label(), self.what),
                    _ => format!("{verb} {}", self.what),
                }
            }
            _ => format!("{} {}", self.doing(), self.what),
        }
    }

    fn doing(&self) -> &'static str {
        self.kind.doing()
    }

    /// The line under the progress bar.
    pub fn detail(&self) -> String {
        if let Status::Ended { text, .. } = &self.status {
            return text.clone();
        }
        let phase = self.control.phase();
        if matches!(self.status, Status::Queued(_)) {
            return match phase {
                Phase::Stopping => "Stopping…".into(),
                _ => "Waiting for its turn".into(),
            };
        }
        let p = &self.shown;
        let mut parts = Vec::new();
        match phase {
            Phase::Running => {}
            Phase::Pausing => parts.push("Pausing…".to_string()),
            Phase::Paused => parts.push("Paused".to_string()),
            Phase::Stopping => parts.push("Stopping…".to_string()),
        }
        if matches!(self.kind, Kind::Compress | Kind::Uncompress) {
            if p.total_files == 0 && phase == Phase::Running {
                parts.push("Looking through the files…".into());
            }
            if p.saved > 0 {
                parts.push(format!("{} saved", fmt_bytes(p.saved as u64)));
            }
        } else if p.total_files > 0 {
            parts.push(format!(
                "{} of {} files",
                fmt_thousands(p.files.min(p.total_files)),
                fmt_thousands(p.total_files)
            ));
        } else if p.files > 0 {
            parts.push(files(p.files));
        }
        if p.failed > 0 {
            parts.push(format!("{} failed", fmt_thousands(p.failed)));
        }
        if phase == Phase::Running
            && let Some(left) = self.time_left()
        {
            parts.push(format!("{left} left"));
        }
        if parts.is_empty() {
            parts.push("Working…".into());
        }
        parts.join("  ·  ")
    }

    fn time_left(&self) -> Option<String> {
        let done = f64::from(self.shown.fraction()?);
        if self.active < 5.0 || done < 0.01 {
            return None;
        }
        let secs = self.active * (1.0 - done) / done;
        Some(if secs < 60.0 {
            "less than a minute".into()
        } else if secs < 3600.0 {
            format!("about {} min", (secs / 60.0).round())
        } else {
            format!("about {:.1} h", secs / 3600.0)
        })
    }

    fn start(&mut self, waker: Option<Waker>, inline: bool) {
        let Status::Queued(_) = &self.status else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let Status::Queued(work) = std::mem::replace(&mut self.status, Status::Running(rx)) else {
            unreachable!("checked above");
        };
        log_line("INFO", &format!("task start: {}", self.title()));
        let (control, progress) = (self.control.clone(), self.progress.clone());
        let items = self.items.clone();
        let run = move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                perform(work, &items, &control, &progress)
            }))
            .unwrap_or(Outcome::Crashed);
            let _ = tx.send(outcome);
            if let Some(wake) = waker {
                wake();
            }
        };
        if inline {
            run();
        } else {
            // Without a thread the sender is dropped, which `poll` reports as a crash.
            let _ = std::thread::Builder::new().name("task".into()).spawn(run);
        }
    }
}

fn perform(work: Work, items: &[DeleteItem], control: &Control, progress: &JobProgress) -> Outcome {
    match work {
        Work::Delete { permanent } => {
            let _worker = control.worker();
            let (mut removed, mut left) = (Vec::new(), Vec::new());
            let mut error = None;
            for item in items {
                if !control.checkpoint() {
                    // Not touched at all.
                    break;
                }
                progress.set_current(&item.path);
                let result = if permanent {
                    crate::remove::delete_permanently(&item.path, control, progress)
                } else {
                    crate::remove::move_to_trash(&item.path, control, progress)
                };
                match result {
                    Ok(true) => removed.push(item.node),
                    Ok(false) => left.push(item.node),
                    Err(e) => {
                        log_line(
                            "ERROR",
                            &format!("delete failed: path={} error={e}", item.path),
                        );
                        left.push(item.node);
                        error.get_or_insert(e);
                    }
                }
            }
            Outcome::Delete {
                stopped: control.is_stopped() && removed.len() < items.len(),
                removed,
                left,
                error,
            }
        }
        Work::Compress { ready, known } => match ready.recv() {
            Ok(Ok(Some(p))) => {
                let known = known.map_or_else(Known::default, |path| Known::load(&path));
                let report = compress::run(&p.plan, p.operation, &known, control, progress);
                Outcome::Compress(report, p.facts)
            }
            Ok(Ok(None)) => {
                let mut report = compress::Report::default();
                report.stopped = true;
                Outcome::Compress(report, Facts::default())
            }
            Ok(Err(reason)) => Outcome::Refused(reason),
            Err(_) => Outcome::Crashed,
        },
    }
}

#[derive(Default)]
pub struct Jobs {
    pub list: Vec<Job>,
    next_id: u64,
    /// Compress tasks at once on an SSD and on a hard disk.
    pub limits: (usize, usize),
}

/// Finished tasks kept in the list.
const KEEP: usize = 20;

impl Jobs {
    pub fn active(&self) -> impl Iterator<Item = &Job> {
        self.list.iter().filter(|j| j.is_active())
    }

    pub fn is_busy(&self) -> bool {
        self.active().next().is_some()
    }

    /// An unfinished job that works on one of `paths`, or on something inside or around it.
    pub fn conflict<'a>(&self, paths: impl IntoIterator<Item = &'a str>) -> Option<&Job> {
        // Selections can hold many thousands of files, so no comparing of every pair.
        let paths: HashSet<&Path> = paths.into_iter().map(Path::new).collect();
        let around: HashSet<&Path> = paths.iter().flat_map(|p| p.ancestors()).collect();
        self.active().find(|job| {
            job.items.iter().any(|item| {
                let path = Path::new(&item.path);
                around.contains(path) || path.ancestors().any(|a| paths.contains(a))
            })
        })
    }

    pub fn add(&mut self, mut job: Job) -> u64 {
        self.next_id += 1;
        job.id = self.next_id;
        self.list.push(job);
        self.next_id
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.list.iter().find(|j| j.id == id)
    }

    pub fn stop_all(&self) {
        for job in self.active() {
            job.stop();
        }
    }

    pub fn clear_ended(&mut self) {
        self.list.retain(Job::is_active);
    }

    /// Whether the job at `index` has to wait for earlier ones. Deleting goes one after another.
    /// Compressing shares each drive with as many tasks as the settings allow.
    fn must_wait(&self, index: usize) -> bool {
        let job = &self.list[index];
        let earlier = || {
            self.list[..index]
                .iter()
                .filter(|o| o.is_active() && o.kind.compresses() == job.kind.compresses())
        };
        if !job.kind.compresses() {
            return earlier().next().is_some();
        }
        // A paused task leaves its place to others.
        let earlier = || earlier().filter(|o| o.control.phase() != Phase::Paused);
        let Some(drives) = job.drives.get() else {
            // Found out in a moment.
            return earlier().next().is_some();
        };
        drives.iter().any(|(name, storage)| {
            let limit = match storage {
                Storage::Ssd => self.limits.0,
                Storage::Hdd => self.limits.1,
                Storage::OneTask => 1,
            };
            let here = earlier().filter(|o| match o.drives.get() {
                Some(theirs) => theirs.iter().any(|(n, _)| n == name),
                None => true,
            });
            here.count() >= limit.max(1)
        })
    }

    /// Start waiting jobs, refresh the counters and collect results. Returns the jobs that ended
    /// in this call, by position in `list`, and whether anything visible changed.
    pub fn poll(
        &mut self,
        now: f64,
        waker: &Option<Waker>,
        inline: bool,
    ) -> (Vec<(usize, Outcome)>, bool) {
        let mut ended = Vec::new();
        let mut changed = false;
        for i in 0..self.list.len() {
            let job = &self.list[i];
            if matches!(job.status, Status::Queued(_)) {
                let waits = self.must_wait(i);
                // A stopped job still starts, so it ends the same way as any other.
                if !waits || job.control.is_stopped() {
                    self.list[i].start(waker.clone(), inline);
                    changed = true;
                }
            }
            let job = &mut self.list[i];
            let Status::Running(rx) = &job.status else {
                continue;
            };
            let outcome = match rx.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Outcome::Crashed),
            };
            let snapshot = job.progress.snapshot();
            let phase = job.control.phase();
            // A bar without a known share is animated.
            changed |=
                snapshot != job.shown || phase != job.shown_phase || snapshot.fraction().is_none();
            job.shown = snapshot;
            job.shown_phase = phase;
            let working = matches!(phase, Phase::Running | Phase::Pausing);
            if let Some(last) = job.last_tick.replace(now)
                && working
            {
                job.active += (now - last).max(0.0);
            }
            if let Some(outcome) = outcome {
                // Replaced with the real text by `finish`; this alone already ends the job.
                job.status = Status::Ended {
                    end: End::Failed,
                    text: String::new(),
                };
                ended.push((i, outcome));
                changed = true;
            }
        }
        (ended, changed)
    }

    /// Record how a job from [`Jobs::poll`] ended.
    pub fn finish(&mut self, index: usize, outcome: &Outcome) {
        let job = &mut self.list[index];
        let (end, text) = summarize(job, outcome);
        job.status = Status::Ended { end, text };
        let level = match end {
            End::Done | End::Stopped => "INFO",
            End::Partly | End::Failed => "ERROR",
        };
        log_line(
            level,
            &format!("task end: {}. {}", job.title(), job.detail()),
        );
    }

    /// Forget the oldest finished jobs.
    pub fn trim(&mut self) {
        let mut extra = self.list.iter().filter(|j| !j.is_active()).count();
        self.list.retain(|j| {
            let drop = extra > KEEP && !j.is_active();
            extra -= usize::from(drop);
            !drop
        });
    }
}

fn files(n: u64) -> String {
    format!("{} file{}", fmt_thousands(n), if n == 1 { "" } else { "s" })
}

fn summarize(job: &Job, outcome: &Outcome) -> (End, String) {
    match outcome {
        Outcome::Crashed => {
            let saved = match job.kind {
                Kind::Compress if job.shown.saved > 0 => {
                    format!("Saved {} this run", fmt_bytes(job.shown.saved as u64))
                }
                _ => String::new(),
            };
            let problem = "Something went wrong inside Saffron. Press Scan to see what was done.";
            (End::Failed, join([saved, problem.into()]))
        }
        Outcome::Refused(reason) => (End::Failed, reason.clone()),
        Outcome::Delete {
            removed,
            stopped,
            error,
            ..
        } => {
            let (done, all) = (removed.len(), job.items.len());
            // For the trash the counter only says how much was copied, not what is gone.
            let deleted = if job.kind == Kind::Delete {
                job.shown.files
            } else {
                0
            };
            let count = if all == 1 {
                match deleted {
                    0 => String::new(),
                    n => format!("{} deleted", files(n)),
                }
            } else {
                format!("{done} of {all} items done")
            };
            match (error, *stopped) {
                (Some(e), _) if done == 0 && deleted == 0 => (End::Failed, e.clone()),
                (Some(e), _) => (End::Partly, join([count, e.clone()])),
                (None, true) => (
                    End::Stopped,
                    join([count, "The rest was left alone".into()]),
                ),
                (None, false) => (
                    End::Done,
                    if all == 1 {
                        job.items[0].path.clone()
                    } else {
                        count
                    },
                ),
            }
        }
        Outcome::Compress(r, facts) => {
            let mut parts = Vec::new();
            let space = r.saved.unsigned_abs();
            let compressing = job.kind == Kind::Compress;
            if r.changed == 0 {
                let skipped = r.in_use + r.shared + r.denied + r.failed + r.special;
                let trouble = r.fatal.is_some() || skipped > 0;
                let already = facts.already + r.already > 0;
                parts.push(match compressing {
                    _ if r.stopped => "Nothing was changed".into(),
                    // What was in the way is said below.
                    true if trouble && already => {
                        "Nothing more saved, the rest was compressed already".into()
                    }
                    true if trouble => "Nothing saved this run".into(),
                    false if trouble => String::new(),
                    false => "Nothing here is compressed".into(),
                    true if already && r.incompressible == 0 => "Already compressed".into(),
                    true if already => "Nothing more to save".into(),
                    true if facts.games > 0 => String::new(),
                    true if facts.system_folders => "Windows' own folders are left alone".into(),
                    true if facts.planned == 0 && facts.excluded > 0 => {
                        "Settings say never to compress this".into()
                    }
                    true => "Nothing here gets smaller".into(),
                });
            } else if space > 0 {
                parts.push(match (compressing, r.saved > 0) {
                    (true, true) => format!("Saved {} this run", fmt_bytes(space)),
                    (false, false) => format!("Now uses {} more", fmt_bytes(space)),
                    // Something else on the drive changed more than this did.
                    (true, false) if r.measured_from_free_space => format!(
                        "{} compressed, saving unknown (other programs used the drive)",
                        files(r.changed)
                    ),
                    _ if r.measured_from_free_space => files(r.changed),
                    (true, false) => format!("Uses {} more", fmt_bytes(space)),
                    (false, true) => format!("Uses {} less", fmt_bytes(space)),
                });
                // btrfs does not say what files take up on disk.
                if compressing && !r.measured_from_free_space {
                    let now = (facts.on_disk as i64 - r.saved).max(0) as u64;
                    if now < facts.size {
                        parts.push(format!(
                            "{} now takes {}",
                            fmt_bytes(facts.size),
                            fmt_bytes(now)
                        ));
                    }
                }
            } else {
                parts.push(if compressing && !r.measured_from_free_space {
                    "Nothing saved this run".into()
                } else if compressing {
                    format!("{} compressed, saving unknown", files(r.changed))
                } else {
                    files(r.changed)
                });
            }
            if compressing && facts.games > 0 {
                parts.push(match facts.games {
                    1 => "1 DirectStorage game left alone".into(),
                    n => format!("{n} DirectStorage games left alone"),
                });
            }
            for (n, why) in [
                (r.in_use, "in use"),
                (r.shared, "shared with a snapshot or copy"),
                (r.denied, "no permission"),
                (r.special, "read-only, system or cloud-only"),
                (r.failed, "failed"),
            ] {
                if n > 0 {
                    parts.push(format!("{} {why}", fmt_thousands(n)));
                }
            }
            if let Some(reason) = r.fatal.as_ref().or(r.first_error.as_ref()) {
                parts.push(reason.clone());
            }
            let end = if r.fatal.is_some() && r.changed == 0 {
                End::Failed
            } else if r.fatal.is_some() || r.failed > 0 {
                End::Partly
            } else if r.stopped {
                End::Stopped
            } else {
                End::Done
            };
            (end, join(parts))
        }
    }
}

fn join(parts: impl IntoIterator<Item = String>) -> String {
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    parts.join("  ·  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compress_results_always_say_what_was_saved() {
        let job = Job::new(
            Kind::Compress,
            Vec::new(),
            0,
            Work::Delete { permanent: false },
        );
        let text = |set: &dyn Fn(&mut compress::Report, &mut Facts)| {
            let (mut r, mut f) = (compress::Report::default(), Facts::default());
            (f.size, f.on_disk, f.planned) = (10 << 30, 10 << 30, 5);
            set(&mut r, &mut f);
            summarize(&job, &Outcome::Compress(r, f)).1
        };
        // One file skipped, for any reason, does not hide the number.
        for set in [
            (|r| r.in_use = 1) as fn(&mut compress::Report),
            |r| r.denied = 1,
            |r| r.special = 1,
            |r| r.failed = 1,
            |r| r.fatal = Some("The drive is full".into()),
            |r| r.stopped = true,
        ] {
            let t = text(&|r, _| {
                (r.changed, r.saved) = (4, 1 << 30);
                set(r);
            });
            assert!(t.starts_with("Saved 1.00 GB this run"), "{t}");
        }
        let t = text(&|r, _| r.in_use = 1);
        assert!(t.starts_with("Nothing saved this run  ·  1 in use"), "{t}");
        let t = text(&|r, f| (r.in_use, f.already) = (1, 9));
        assert!(t.starts_with("Nothing more saved"), "{t}");
        assert_eq!(text(&|_, f| f.already = 9), "Already compressed");
        assert_eq!(text(&|r, _| r.changed = 2), "Nothing saved this run");
        let t = text(&|r, _| (r.changed, r.measured_from_free_space) = (2, true));
        assert!(t.contains("2 files compressed, saving unknown"), "{t}");
    }

    #[test]
    fn compress_tasks_share_a_drive_up_to_the_limit() {
        let mut jobs = Jobs {
            limits: (3, 1),
            ..Default::default()
        };
        let mut senders = Vec::new();
        let mut add = |jobs: &mut Jobs, name: &str, storage| {
            let (tx, ready) = mpsc::channel();
            senders.push(tx);
            let work = Work::Compress { ready, known: None };
            let job = Job::new(Kind::Compress, Vec::new(), 0, work);
            job.drives.set(vec![(name.to_string(), storage)]).unwrap();
            jobs.add(job)
        };
        for _ in 0..4 {
            add(&mut jobs, "c", Storage::Ssd);
        }
        for _ in 0..2 {
            add(&mut jobs, "d", Storage::Hdd);
        }
        for _ in 0..2 {
            add(&mut jobs, "btrfs", Storage::OneTask);
        }
        jobs.poll(0.0, &None, false);
        let running = |jobs: &Jobs| jobs.list.iter().map(Job::is_running).collect::<Vec<_>>();
        let (y, n) = (true, false);
        assert_eq!(running(&jobs), [y, y, y, n, y, n, y, n]);
        // A higher limit counts at once.
        jobs.limits = (5, 2);
        jobs.poll(0.0, &None, false);
        assert_eq!(running(&jobs), [y, y, y, y, y, y, y, n]);
        // All end once the preparation is gone.
        senders.clear();
        let start = std::time::Instant::now();
        while jobs.is_busy() {
            assert!(start.elapsed().as_secs() < 10);
            jobs.poll(0.0, &None, false);
        }
    }
}
