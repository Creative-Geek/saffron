//! Long file operations in the background: the task list behind the button in the lower right.
//!
//! Each [`Job`] owns the [`Control`] its worker obeys. What a job is doing is always read from
//! that control and from [`Status`]; nothing keeps a second copy. A worker sends exactly one
//! result, and a worker that dies counts as a failed job, so a job can never stay "running".

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};

use rune::Waker;
use saffron_engine::compress::{self, Known, Operation, Plan};
use saffron_engine::jobs::{Control, JobProgress, JobSnapshot, Phase};

use crate::logging::log_line;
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
        plan: Arc<Plan>,
        operation: Operation,
        /// Where to remember files that do not shrink.
        known: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Trash,
    Delete,
    Compress,
    Uncompress,
}

impl Kind {
    /// Jobs that would fight over the disk or the same files wait for each other.
    fn lane(self) -> u8 {
        match self {
            Kind::Trash | Kind::Delete => 0,
            Kind::Compress | Kind::Uncompress => 1,
        }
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
    Compress(compress::Report),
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
                _ => "Waiting for the task before it".into(),
            };
        }
        let p = &self.shown;
        let mut parts = Vec::new();
        match phase {
            Phase::Running => {}
            Phase::Pausing => parts.push("Pausing after the current files…".to_string()),
            Phase::Paused => parts.push("Paused".to_string()),
            Phase::Stopping => parts.push("Stopping after the current files…".to_string()),
        }
        if p.total_bytes > 0 {
            parts.push(format!(
                "{} of {}",
                fmt_bytes(p.bytes.min(p.total_bytes)),
                fmt_bytes(p.total_bytes)
            ));
        }
        if p.total_files > 0 {
            parts.push(format!(
                "{} of {} files",
                fmt_thousands(p.files.min(p.total_files)),
                fmt_thousands(p.total_files)
            ));
        } else if p.files > 0 {
            parts.push(format!("{} files", fmt_thousands(p.files)));
        }
        if p.saved > 0 {
            parts.push(format!("{} saved", fmt_bytes(p.saved as u64)));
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
        Work::Compress {
            plan,
            operation,
            known,
        } => {
            let known = known.map_or_else(Known::default, |path| Known::load(&path));
            Outcome::Compress(compress::run(&plan, operation, &known, control, progress))
        }
    }
}

#[derive(Default)]
pub struct Jobs {
    pub list: Vec<Job>,
    next_id: u64,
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
            job.control.stop();
        }
    }

    pub fn clear_ended(&mut self) {
        self.list.retain(Job::is_active);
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
                let lane = job.kind.lane();
                let waits = self.list[..i]
                    .iter()
                    .any(|other| other.is_active() && other.kind.lane() == lane);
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
        Outcome::Crashed => (
            End::Failed,
            "Something went wrong inside Saffron. Press Scan to see what was done.".into(),
        ),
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
        Outcome::Compress(r) => {
            let mut parts = Vec::new();
            let space = r.saved.unsigned_abs();
            let compressing = job.kind == Kind::Compress;
            if r.changed > 0 && space > 0 {
                parts.push(match (compressing, r.saved > 0) {
                    (true, true) => format!("Saved {}", fmt_bytes(space)),
                    (false, false) => format!("Now uses {} more", fmt_bytes(space)),
                    // Something else on the drive changed more than this did.
                    _ if r.measured_from_free_space => String::new(),
                    (true, false) => format!("Uses {} more", fmt_bytes(space)),
                    (false, true) => format!("Uses {} less", fmt_bytes(space)),
                });
            }
            parts.push(match (r.changed, compressing) {
                (0, _) => "Nothing to change".into(),
                (n, true) => format!("{} compressed", files(n)),
                (n, false) => format!("{} uncompressed", files(n)),
            });
            for (n, why) in [
                (
                    r.already,
                    if compressing {
                        "already compressed"
                    } else {
                        "not compressed"
                    },
                ),
                (r.incompressible, "wouldn't shrink"),
                (r.in_use, "in use"),
                (r.shared, "shared with a snapshot or copy"),
                (r.special, "read-only or system"),
                (r.denied, "no permission"),
                (r.gone, "gone"),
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
