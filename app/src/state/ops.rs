//! Tasks (delete, compress), the compress dialog, settings and closing the window.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};

use rune::{CloseResponse, TextEdit, Tx};
use saffron_engine::compress::{
    self, Backend, Codec, Estimate, Excludes, Operation, Plan, PlanOptions,
};
use saffron_engine::{CancelToken, Tree};

use super::{DeleteItem, Install, ScanSource, State};
use crate::jobs::{End, Job, Kind, Outcome, Poll, Status, Task, Work};
use crate::settings::Settings;
use crate::util::*;

/// Whether this system has file compression Saffron can use at all.
pub const CAN_COMPRESS: bool = cfg!(any(windows, target_os = "linux"));

/// Longest the prediction in the compress dialog may take.
const ESTIMATE_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

enum DialogNews {
    Backend(Result<Backend, String>),
    Plan(Arc<Plan>),
    Estimate(Option<Estimate>),
}

/// The Compress dialog. Looking through the files runs on a worker; `None` fields are still
/// being worked out.
pub struct CompressDialog {
    pub items: Vec<DeleteItem>,
    pub name: String,
    pub uncompress: bool,
    /// Chosen strength; the setting applies until the user picks one here.
    pub codec: Option<Codec>,
    pub new_files: bool,
    pub include_games: bool,
    pub backend: Option<Result<Backend, String>>,
    pub plan: Option<Arc<Plan>>,
    pub estimate: Option<Option<Estimate>>,
    /// The worker died.
    pub failed: bool,
    rx: Option<mpsc::Receiver<DialogNews>>,
    cancel: CancelToken,
}

impl Drop for CompressDialog {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl CompressDialog {
    pub fn ready(&self) -> bool {
        matches!(&self.backend, Some(Ok(b)) if !self.uncompress || b.can_uncompress())
            && self.plan.as_ref().is_some_and(|p| p.file_count() > 0)
    }

    fn take_news(&mut self) -> bool {
        let Some(rx) = &self.rx else {
            return false;
        };
        let mut changed = false;
        loop {
            match rx.try_recv() {
                Ok(DialogNews::Backend(b)) => self.backend = Some(b),
                Ok(DialogNews::Plan(p)) => self.plan = Some(p),
                Ok(DialogNews::Estimate(e)) => self.estimate = Some(e),
                Err(TryRecvError::Empty) => return changed,
                Err(TryRecvError::Disconnected) => {
                    let can = !matches!(self.backend, Some(Err(_)));
                    self.failed = can && self.plan.is_none();
                    self.rx = None;
                    return true;
                }
            }
            changed = true;
        }
    }
}

/// Entries below `nodes` that no longer exist on disk, topmost only.
fn gone_from_disk(tree: &Tree, nodes: &[u32]) -> Vec<u32> {
    let mut gone = Vec::new();
    let mut stack: Vec<(u32, std::path::PathBuf)> = Vec::new();
    for &node in nodes {
        let path = std::path::PathBuf::from(tree.path(node));
        match std::fs::symlink_metadata(&path) {
            Ok(_) if tree.node(node).is_dir => stack.push((node, path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => gone.push(node),
            _ => {}
        }
    }
    while let Some((folder, path)) = stack.pop() {
        // One listing per folder instead of a lookup per file.
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        let names: std::collections::HashSet<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        for child in tree.children(folder) {
            let n = tree.node(child);
            if !names.contains(&*n.name) {
                gone.push(child);
            } else if n.is_dir {
                stack.push((child, path.join(&*n.name)));
            }
        }
    }
    gone
}

impl State {
    // ── tasks ───────────────────────────────────────────────────────────────────────────

    /// Queue a task unless something unfinished works on the same files.
    fn start_job(&mut self, job: Job) -> Option<u64> {
        let updating = self.installing.as_ref().is_some_and(|i| i.error.is_none());
        let problem = if updating || self.closing {
            Some("Saffron is about to close. Try again afterwards.".to_string())
        } else {
            self.jobs
                .conflict(job.items.iter().map(|i| i.path.as_str()))
                .map(|other| format!("Wait for this task first: {}", other.title()))
        };
        if let Some(problem) = problem {
            self.toast = Some((problem, self.now + 5.0));
            return None;
        }
        let id = self.jobs.add(job);
        self.poll_jobs();
        Some(id)
    }

    pub fn confirm_delete(&mut self) {
        let (Some(c), Some(tree)) = (self.confirm_delete.take(), &self.tree) else {
            return;
        };
        let mut items = vec![DeleteItem {
            node: c.node,
            path: c.path,
            is_dir: c.is_dir,
        }];
        items.extend(c.more);
        let files = items.iter().map(|i| tree.node(i.node).files).sum();
        let permanent = c.permanent;
        let kind = if permanent { Kind::Delete } else { Kind::Trash };
        let job = Job::new(kind, items, self.generation, Work::Delete { permanent });
        // The Recycle Bin gives no progress, so its bar only shows that work goes on.
        if permanent || !cfg!(windows) {
            job.progress.set_totals(files, 0);
        }
        self.start_job(job);
    }

    pub fn toggle_pause(&mut self, id: u64) {
        if let Some(job) = self.jobs.get(id) {
            match job.control.phase() {
                saffron_engine::jobs::Phase::Running => job.control.pause(),
                _ => job.control.resume(),
            }
        }
    }

    pub fn stop_job(&mut self, id: u64) {
        if let Some(job) = self.jobs.get(id) {
            job.control.stop();
        }
    }

    /// Advance all tasks and apply finished ones. Returns true when something visible changed.
    pub(super) fn poll_jobs(&mut self) -> bool {
        let (ended, mut changed) = self.jobs.poll(self.now, &self.waker, self.headless_sync);
        for (index, outcome) in ended {
            self.jobs.finish(index, &outcome);
            self.apply_outcome(index, outcome);
        }
        self.jobs.trim();
        for (generation, task) in std::mem::take(&mut self.gone_tasks) {
            match task.poll() {
                Poll::Pending => self.gone_tasks.push((generation, task)),
                Poll::Ready(gone) if generation == self.generation => {
                    self.mark_deleted(gone);
                    changed = true;
                }
                _ => {}
            }
        }
        changed | self.apply_new_sizes()
    }

    fn mark_deleted(&mut self, nodes: Vec<u32>) {
        if !nodes.is_empty() {
            self.deleted.extend(nodes);
            self.refresh_map_marks();
        }
    }

    fn apply_outcome(&mut self, index: usize, outcome: Outcome) {
        let job = &self.jobs.list[index];
        let same_scan = job.generation == self.generation;
        let Status::Ended { end, .. } = job.status else {
            return;
        };
        let mut message = format!("{}  ·  {}", job.title(), job.detail());
        let deleting = matches!(job.kind, Kind::Trash | Kind::Delete);
        if end == End::Done && (deleting || !same_scan) {
            message.push_str(" — press Scan to refresh");
        }
        let secs = if end == End::Done { 5.0 } else { 8.0 };
        let items: Vec<DeleteItem> = job.items.clone();
        self.toast = Some((message, self.now + secs));

        let (removed, left) = match outcome {
            Outcome::Delete { removed, left, .. } => (removed, left),
            Outcome::Crashed if deleting => (Vec::new(), items.iter().map(|i| i.node).collect()),
            Outcome::Crashed => return,
            Outcome::Compress(report) => {
                if same_scan && !report.updates.is_empty() {
                    self.new_sizes.push((self.generation, report.updates));
                }
                return;
            }
        };
        if self.scanning {
            // The running scan may have read these before they went.
            let paths = items.iter().map(|i| i.path.clone());
            self.gone_while_scanning.extend(paths);
        }
        if same_scan {
            self.mark_deleted(removed);
            if left.is_empty() {
                return;
            }
            let Some(tree) = self.tree.clone() else {
                return;
            };
            if self.headless_sync {
                self.mark_deleted(gone_from_disk(&tree, &left));
            } else {
                let task = Task::spawn(self.waker.clone(), move || gone_from_disk(&tree, &left));
                self.gone_tasks.push((self.generation, task));
            }
        } else {
            // Scanned again meanwhile: the new scan may have caught the entries before they went.
            self.check_gone(items.into_iter().map(|i| i.path).collect());
        }
    }

    /// Mark whatever at `paths` no longer exists, in the scan now on screen.
    pub(super) fn check_gone(&mut self, paths: Vec<String>) {
        let Some(tree) = self.tree.clone().filter(|_| !paths.is_empty()) else {
            return;
        };
        let work = move || {
            let found: Vec<u32> = paths
                .iter()
                .filter_map(|path| tree.find(path))
                .filter(|&id| id != tree.root)
                .collect();
            gone_from_disk(&tree, &found)
        };
        let task = Task::spawn(self.waker.clone(), work);
        self.gone_tasks.push((self.generation, task));
    }

    /// Put the on-disk sizes measured by a compress task into the scan. That needs the tree to
    /// itself, so it waits while a search or another worker is reading it.
    fn apply_new_sizes(&mut self) -> bool {
        let generation = self.generation;
        self.new_sizes.retain(|(g, _)| *g == generation);
        let Some(tree) = self.tree.as_mut().and_then(Arc::get_mut) else {
            return false;
        };
        if self.new_sizes.is_empty() {
            return false;
        }
        for (_, updates) in self.new_sizes.drain(..) {
            tree.set_allocated(&updates);
        }
        self.ext_cache.clear();
        self.schedule_extensions(self.cur_folder);
        self.rebuild_rows();
        if self.file_ready && self.file_sort == super::FileSort::Allocated {
            self.refresh_files();
        }
        self.map_dirty = true;
        self.rebuild_map_if_ready();
        true
    }

    #[cfg(test)]
    pub fn new_sizes_for_test(&mut self, updates: Vec<(u32, u64)>) {
        self.new_sizes.push((self.generation, updates));
    }

    // ── compress dialog ─────────────────────────────────────────────────────────────────

    /// Find out in the background whether the scanned drive can compress files, for the menu.
    pub(super) fn check_compress_support(&mut self) {
        self.compress_support = None;
        self.support_task = None;
        if !CAN_COMPRESS || self.tree_imported {
            return;
        }
        let path = self.source.primary_path();
        if self.headless_sync {
            self.compress_support = Some(compress::support(&path));
        } else {
            let work = move || compress::support(&path);
            self.support_task = Some(Task::spawn(self.waker.clone(), work));
        }
    }

    /// Why the menu entry is unavailable, or `None` when it can be used.
    pub fn compress_blocker(&self) -> Option<&str> {
        match &self.compress_support {
            Some(Err(reason)) => Some(reason),
            _ => None,
        }
    }

    /// Open the dialog for `node`, or for the whole selection when `node` is part of it.
    pub fn open_compress(&mut self, node: u32) {
        self.context_menu = None;
        if !CAN_COMPRESS || self.tree_imported || self.scanning {
            return;
        }
        let Some(tree) = &self.tree else {
            return;
        };
        let mut ids = if self.multi.as_ref().is_some_and(|m| m.contains(&node)) {
            self.selection_roots()
        } else {
            vec![node]
        };
        // Several folders scanned together hang below a root that is not a real folder.
        if matches!(self.source, ScanSource::Multiple(_)) && ids.contains(&tree.root) {
            ids = tree.children(tree.root).collect();
        }
        ids.retain(|&id| !self.is_deleted(id));
        let items: Vec<DeleteItem> = ids
            .iter()
            .map(|&node| DeleteItem {
                node,
                path: tree.path(node),
                is_dir: tree.node(node).is_dir,
            })
            .collect();
        let name = match items.as_slice() {
            [] => {
                self.toast = Some(("Already deleted".into(), self.now + 2.5));
                return;
            }
            [one] => file_label(&one.path),
            many => format!("{} items", fmt_thousands(many.len() as u64)),
        };
        self.properties_node = None;
        self.compress_dialog = Some(CompressDialog {
            items,
            name,
            uncompress: false,
            codec: None,
            new_files: false,
            // DirectStorage is a Windows feature.
            include_games: !cfg!(windows) || !self.settings.protect_games,
            backend: None,
            plan: None,
            estimate: None,
            failed: false,
            rx: None,
            cancel: CancelToken::new(),
        });
        self.prepare_compress(true);
    }

    pub fn close_compress(&mut self) {
        self.compress_dialog = None;
    }

    pub fn set_dialog_uncompress(&mut self, uncompress: bool) {
        if let Some(d) = &mut self.compress_dialog
            && d.uncompress != uncompress
        {
            d.uncompress = uncompress;
            self.prepare_compress(true);
        }
    }

    pub fn set_dialog_codec(&mut self, codec: Codec) {
        if let Some(d) = &mut self.compress_dialog
            && d.codec != Some(codec)
        {
            d.codec = Some(codec);
            self.prepare_compress(false);
        }
    }

    pub fn toggle_dialog_games(&mut self) {
        if let Some(d) = &mut self.compress_dialog {
            d.include_games = !d.include_games;
            self.prepare_compress(true);
        }
    }

    pub fn toggle_dialog_new_files(&mut self) {
        if let Some(d) = &mut self.compress_dialog {
            d.new_files = !d.new_files;
        }
    }

    /// (Re)start the worker that lists the files and predicts the saving.
    fn prepare_compress(&mut self, new_plan: bool) {
        let (Some(d), Some(tree)) = (&mut self.compress_dialog, self.tree.clone()) else {
            return;
        };
        d.cancel.cancel();
        d.cancel = CancelToken::new();
        d.estimate = None;
        d.failed = false;
        if new_plan {
            d.plan = None;
        }
        let (tx, rx) = mpsc::channel();
        d.rx = Some(rx);
        let (backend, old_plan, cancel) = (d.backend.clone(), d.plan.clone(), d.cancel.clone());
        let (uncompress, codec) = (d.uncompress, d.codec);
        let include_direct_storage = d.include_games;
        let nodes: Vec<u32> = d.items.iter().map(|i| i.node).collect();
        let paths: Vec<String> = d.items.iter().map(|i| i.path.clone()).collect();
        let settings = self.settings.clone();
        let work = move |wake: &dyn Fn()| {
            let send = |news| {
                let _ = tx.send(news);
                wake();
            };
            let backend = backend.unwrap_or_else(|| support_for(&paths));
            send(DialogNews::Backend(backend.clone()));
            let Ok(backend) = backend else {
                return;
            };
            let plan = match old_plan {
                Some(plan) => plan,
                None => {
                    let opts = PlanOptions {
                        excludes: Excludes::parse(&settings.excludes).unwrap_or_default(),
                        include_direct_storage,
                        everything: uncompress,
                    };
                    match compress::plan(&tree, &nodes, &opts, &cancel) {
                        Some(plan) => Arc::new(plan),
                        None => return,
                    }
                }
            };
            // Let go of the scan before the slow part, so sizes can be updated meanwhile.
            drop(tree);
            send(DialogNews::Plan(plan.clone()));
            if !uncompress {
                let codec = codec.unwrap_or(settings.codec(backend));
                let guess = compress::estimate(&plan, codec, ESTIMATE_LIMIT, &cancel);
                send(DialogNews::Estimate(guess));
            }
        };
        if self.headless_sync {
            work(&|| {});
            d.take_news();
            return;
        }
        let waker = self.waker.clone();
        // Without a thread the sender is dropped and the dialog says that it failed.
        let _ = std::thread::Builder::new().spawn(move || {
            let wake = || {
                if let Some(w) = &waker {
                    w();
                }
            };
            work(&wake);
            wake();
        });
    }

    pub(super) fn poll_compress(&mut self) -> bool {
        let mut changed = false;
        if let Some(task) = &self.support_task {
            match task.poll() {
                Poll::Pending => {}
                Poll::Ready(support) => {
                    self.compress_support = Some(support);
                    self.support_task = None;
                    changed = true;
                }
                Poll::Lost => self.support_task = None,
            }
        }
        changed
            | self
                .compress_dialog
                .as_mut()
                .is_some_and(CompressDialog::take_news)
    }

    /// Show the dialog as on a drive that supports it, for snapshots on any machine.
    pub fn fake_compress_backend(&mut self) {
        if let Some(d) = &mut self.compress_dialog {
            d.backend = Some(Ok(if cfg!(windows) {
                Backend::Wof
            } else {
                Backend::Btrfs { uncompress: true }
            }));
            self.prepare_compress(true);
        }
    }

    /// The strength the dialog would use now.
    pub fn dialog_codec(&self) -> Option<Codec> {
        let d = self.compress_dialog.as_ref()?;
        match (&d.backend, d.codec) {
            (_, Some(codec)) => Some(codec),
            (Some(Ok(backend)), None) => Some(self.settings.codec(*backend)),
            _ => None,
        }
    }

    pub fn start_compress(&mut self) {
        let codec = self.dialog_codec();
        let Some(d) = self.compress_dialog.as_ref().filter(|d| d.ready()) else {
            return;
        };
        let (Some(plan), Some(codec)) = (d.plan.clone(), codec) else {
            return;
        };
        let (kind, operation) = if d.uncompress {
            (Kind::Uncompress, Operation::Uncompress)
        } else {
            let new_files = d.new_files;
            (Kind::Compress, Operation::Compress { codec, new_files })
        };
        let known = crate::settings::known_path().filter(|_| !self.headless_sync);
        let work = Work::Compress {
            plan: plan.clone(),
            operation,
            known,
        };
        let job = Job::new(kind, d.items.clone(), self.generation, work);
        job.progress.set_totals(plan.file_count(), plan.bytes);
        if self.start_job(job).is_some() {
            self.compress_dialog = None;
            self.tasks_open = true;
        }
    }

    // ── settings and about ──────────────────────────────────────────────────────────────

    pub fn open_settings(&mut self) {
        self.close_popups();
        self.excludes_edit = TextEdit::new(self.settings.excludes.clone());
        self.settings_open = true;
    }

    pub fn open_about(&mut self) {
        self.close_popups();
        self.about_open = true;
    }

    fn close_popups(&mut self) {
        self.picker_open = false;
        self.context_menu = None;
        self.properties_node = None;
        self.search_open = false;
        self.tasks_open = false;
        self.about_open = false;
        self.close_settings();
    }

    /// Why the exclusion text cannot be used, if so.
    pub fn excludes_error(&self) -> Option<String> {
        Excludes::parse(&self.excludes_edit.text).err()
    }

    /// Close the settings, keeping the exclusion list only when it makes sense.
    pub fn close_settings(&mut self) {
        if !std::mem::take(&mut self.settings_open) {
            return;
        }
        let text = self.excludes_edit.text.trim().to_string();
        if let Some(error) = self.excludes_error() {
            self.toast = Some((
                format!("The “never compress” list was not changed: {error}"),
                self.now + 6.0,
            ));
        } else if text != self.settings.excludes {
            self.change_settings(|s| s.excludes = text);
        }
        // Opened from the compress dialog: the files it lists may be others now.
        self.prepare_compress(true);
    }

    /// Change settings, apply them to the open window and save them.
    pub fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        let old = self.settings.clone();
        change(&mut self.settings);
        self.apply_settings(Some(&old));
        if let Some(path) = &self.settings_file
            && let Err(e) = self.settings.save(path)
        {
            self.toast = Some((format!("Could not save the settings: {e}"), self.now + 6.0));
        }
    }

    pub fn reset_settings(&mut self) {
        self.change_settings(|s| *s = Settings::default());
        self.apply_settings(None);
        self.excludes_edit = TextEdit::new(self.settings.excludes.clone());
    }

    /// Bring the window in line with the settings: all of them, or those that differ from `old`,
    /// so that changing one keeps what the buttons in the window were set to.
    pub fn apply_settings(&mut self, old: Option<&Settings>) {
        let s = self.settings.clone();
        if old.is_none_or(|o| o.show_types != s.show_types) {
            self.show_types = s.show_types;
        }
        if old.is_none_or(|o| o.show_map != s.show_map) {
            self.set_show_map(s.show_map);
        }
        if old.is_none_or(|o| o.basis != s.basis) {
            self.set_basis(s.basis);
        }
        if old.is_none_or(|o| o.depth != s.depth) {
            self.set_depth(s.depth);
        }
        if old.is_none_or(|o| o.sort != s.sort) && self.sort_key != s.sort {
            self.set_sort(s.sort);
        }
        if let Some(d) = &mut self.compress_dialog
            && old.is_none_or(|o| o.protect_games != s.protect_games)
        {
            d.include_games = !cfg!(windows) || !s.protect_games;
        }
    }

    pub fn set_show_map(&mut self, show: bool) {
        if self.show_map != show {
            self.show_map = show;
            self.hover_tile = None;
            self.map_dirty = true;
            self.rebuild_map_if_ready();
        }
    }

    // ── closing ─────────────────────────────────────────────────────────────────────────

    /// The window was asked to close. Running tasks are never cut off without asking.
    pub fn close_requested(&mut self) -> CloseResponse {
        self.close_settings();
        if self.jobs.is_busy() {
            self.close_popups();
            self.confirm_delete = None;
            self.compress_dialog = None;
            self.confirm_close = true;
            CloseResponse::Defer
        } else {
            CloseResponse::Close
        }
    }

    pub fn keep_open(&mut self) {
        // Once stopping has begun it cannot be taken back.
        if !self.closing {
            self.confirm_close = false;
        }
    }

    pub fn stop_and_close(&mut self) {
        self.closing = true;
        self.jobs.stop_all();
    }

    /// Close the window once the last task has ended.
    pub fn poll_close(&mut self, tx: &mut Tx) {
        if !self.jobs.is_busy() && self.confirm_close {
            self.confirm_close = false;
            if self.closing {
                tx.close_window();
            }
        }
    }

    /// Something waits for `tick` without a worker that would wake the window.
    pub fn needs_poll(&self) -> bool {
        !self.new_sizes.is_empty()
    }

    /// A dialog that takes over the keyboard is open.
    pub fn modal_open(&self) -> bool {
        self.confirm_close
            || self.confirm_delete.is_some()
            || self.compress_dialog.is_some()
            || self.update_dialog_open
            || self.settings_open
            || self.about_open
            || self.properties_node.is_some()
    }

    /// Escape: close the topmost dialog or popup. False when there was none.
    pub fn dismiss_top(&mut self) -> bool {
        if self.confirm_close {
            self.keep_open();
        } else if self.update_dialog_open {
            self.close_update_dialog();
        } else if self.confirm_delete.is_some() {
            self.close_delete_confirm();
        } else if self.settings_open {
            self.close_settings();
        } else if self.about_open {
            self.about_open = false;
        } else if self.compress_dialog.is_some() {
            self.close_compress();
        } else if self.context_menu.is_some() {
            self.close_context_menu();
        } else if self.properties_node.is_some() {
            self.close_properties();
        } else if self.tasks_open {
            self.tasks_open = false;
        } else {
            return false;
        }
        true
    }

    /// Refuse to replace the running program under unfinished tasks.
    pub(super) fn update_blocked(&mut self) -> bool {
        if self.jobs.is_busy() {
            let mut install = Install::new(Default::default(), None);
            install.error = Some(
                "Saffron restarts to update. Let the running tasks finish or stop them first."
                    .into(),
            );
            self.installing = Some(install);
            return true;
        }
        false
    }
}

fn support_for(paths: &[String]) -> Result<Backend, String> {
    let mut found = Err("Nothing to check".to_string());
    let mut checked = std::collections::HashSet::new();
    for path in paths {
        let path = Path::new(path);
        // Entries of one folder are on one drive, except for a drive root itself.
        if checked.insert(path.parent()) || path.parent().is_none() {
            found = Ok(compress::support(path)?);
        }
    }
    found
}

fn file_label(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or(path.to_string(), |n| n.to_string_lossy().into_owned())
}
