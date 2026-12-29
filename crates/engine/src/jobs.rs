//! Shared plumbing for long-running file operations: pause/stop control and progress counters.
//!
//! One [`Control`] is the single source of truth for a running operation. Workers call
//! [`Control::checkpoint`] between files; the UI only flips flags and reads [`Control::phase`],
//! so there is no second copy of the state that could disagree with what the workers do.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Running,
    /// Pause was requested; files already started are still finishing.
    Pausing,
    Paused,
    /// Stop was requested; files already started are still finishing.
    Stopping,
}

#[derive(Debug, Default)]
struct Flags {
    paused: bool,
    stopped: bool,
    workers: usize,
    parked: usize,
}

#[derive(Debug, Default)]
struct Inner {
    flags: Mutex<Flags>,
    changed: Condvar,
}

/// Pause/stop switch shared by the UI and the workers of one operation.
#[derive(Debug, Clone, Default)]
pub struct Control(Arc<Inner>);

impl Control {
    pub fn new() -> Self {
        Self::default()
    }

    fn flags(&self) -> MutexGuard<'_, Flags> {
        self.0.flags.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn pause(&self) {
        self.flags().paused = true;
    }

    pub fn resume(&self) {
        self.flags().paused = false;
        self.0.changed.notify_all();
    }

    /// Stop after the files being worked on. Also wakes paused workers; cannot be undone.
    pub fn stop(&self) {
        self.flags().stopped = true;
        self.0.changed.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        self.flags().stopped
    }

    pub fn phase(&self) -> Phase {
        let f = self.flags();
        if f.stopped {
            Phase::Stopping
        } else if !f.paused {
            Phase::Running
        } else if f.parked == f.workers {
            Phase::Paused
        } else {
            Phase::Pausing
        }
    }

    /// Register the calling thread as a worker until the guard is dropped.
    pub fn worker(&self) -> WorkerGuard {
        self.flags().workers += 1;
        WorkerGuard(self.clone())
    }

    /// Wait while paused. Returns false when the operation should stop.
    /// The caller must hold a [`WorkerGuard`].
    pub fn checkpoint(&self) -> bool {
        let mut f = self.flags();
        if f.paused && !f.stopped {
            f.parked += 1;
            f = self
                .0
                .changed
                .wait_while(f, |f| f.paused && !f.stopped)
                .unwrap_or_else(|e| e.into_inner());
            f.parked -= 1;
        }
        !f.stopped
    }
}

/// See [`Control::worker`].
#[derive(Debug)]
pub struct WorkerGuard(Control);

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.flags().workers -= 1;
    }
}

#[derive(Debug, Default)]
struct Counters {
    total_files: AtomicU64,
    total_bytes: AtomicU64,
    files: AtomicU64,
    bytes: AtomicU64,
    changed: AtomicU64,
    failed: AtomicU64,
    saved: AtomicI64,
    preparing: AtomicBool,
    current: Mutex<String>,
}

/// Live counters of one operation. Cloning yields another handle to the same counters.
#[derive(Debug, Clone, Default)]
pub struct JobProgress(Arc<Counters>);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct JobSnapshot {
    /// Expected totals; 0 when unknown.
    pub total_files: u64,
    pub total_bytes: u64,
    /// Files and logical bytes handled so far, including skipped ones.
    pub files: u64,
    pub bytes: u64,
    /// Files actually changed (compressed, uncompressed or deleted).
    pub changed: u64,
    pub failed: u64,
    /// On-disk bytes freed so far (negative when the operation uses more space).
    pub saved: i64,
    pub preparing: bool,
    pub current: String,
}

impl JobProgress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_totals(&self, files: u64, bytes: u64) {
        self.0.total_files.store(files, Ordering::Relaxed);
        self.0.total_bytes.store(bytes, Ordering::Relaxed);
    }

    pub fn set_preparing(&self, on: bool) {
        self.0.preparing.store(on, Ordering::Relaxed);
    }

    pub fn add(&self, files: u64, bytes: u64) {
        self.0.files.fetch_add(files, Ordering::Relaxed);
        self.0.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn add_changed(&self, saved: i64) {
        self.0.changed.fetch_add(1, Ordering::Relaxed);
        self.0.saved.fetch_add(saved, Ordering::Relaxed);
    }

    pub fn add_failed(&self) {
        self.0.failed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_current(&self, path: &str) {
        let mut current = self.0.current.lock().unwrap_or_else(|e| e.into_inner());
        current.clear();
        current.push_str(path);
    }

    pub fn snapshot(&self) -> JobSnapshot {
        let c = &*self.0;
        JobSnapshot {
            total_files: c.total_files.load(Ordering::Relaxed),
            total_bytes: c.total_bytes.load(Ordering::Relaxed),
            files: c.files.load(Ordering::Relaxed),
            bytes: c.bytes.load(Ordering::Relaxed),
            changed: c.changed.load(Ordering::Relaxed),
            failed: c.failed.load(Ordering::Relaxed),
            saved: c.saved.load(Ordering::Relaxed),
            preparing: c.preparing.load(Ordering::Relaxed),
            current: c.current.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }
}

impl JobSnapshot {
    /// Completed share, if the total is known.
    pub fn fraction(&self) -> Option<f32> {
        let share = |done: u64, total: u64| (done as f64 / total as f64).clamp(0.0, 1.0) as f32;
        if self.total_bytes > 0 {
            Some(share(self.bytes, self.total_bytes))
        } else if self.total_files > 0 {
            Some(share(self.files, self.total_files))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(control: &Control, phase: Phase) {
        let start = Instant::now();
        while control.phase() != phase {
            assert!(start.elapsed() < Duration::from_secs(5), "never {phase:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn pause_resume_and_stop_reach_every_worker() {
        let control = Control::new();
        let ticks = Arc::new(AtomicU64::new(0));
        let threads: Vec<_> = (0..3)
            .map(|_| {
                let (control, ticks) = (control.clone(), ticks.clone());
                let guard = control.worker();
                std::thread::spawn(move || {
                    let _guard = guard;
                    while control.checkpoint() {
                        ticks.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                })
            })
            .collect();
        control.pause();
        wait_for(&control, Phase::Paused);
        let before = ticks.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(ticks.load(Ordering::Relaxed), before);
        control.resume();
        assert_eq!(control.phase(), Phase::Running);
        while ticks.load(Ordering::Relaxed) == before {
            std::thread::yield_now();
        }
        // Stopping while paused must still end every worker.
        control.pause();
        wait_for(&control, Phase::Paused);
        control.stop();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(control.phase(), Phase::Stopping);
    }
}
