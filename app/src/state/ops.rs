//! Tasks (delete, compress), settings and closing the window.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use rune::{CloseResponse, TextEdit, Tx};
use saffron_engine::compress::{self, Excludes};
use saffron_engine::{CancelToken, Tree};

use super::{DeleteItem, Install, ScanSource, State};
use crate::drives::{self, DiskInfo, Space};
use crate::explorer_menu;
use crate::jobs::{Drives, End, Job, Kind, Outcome, Poll, Status, Task, Work, prepare_compress};
use crate::network;
use crate::settings::Settings;

/// Whether this system has file compression Saffron can use at all.
pub const CAN_COMPRESS: bool = cfg!(any(windows, target_os = "linux"));

/// How long the icon of a new task takes from its folder to the task button, and how long the
/// button lights up afterwards.
pub const FLY_SECS: f64 = 0.7;
pub const GLOW_SECS: f64 = 0.5;

/// The icon of a new task on its way to the task button.
pub struct Flight {
    pub kind: Kind,
    pub from: (f32, f32),
    pub start: Option<f64>,
}

/// Seconds between looks at the drive, and while tasks change it.
const WATCH_SECS: f64 = 5.0;
const WATCH_BUSY_SECS: f64 = 1.5;
/// Listed entries looked up at a time.
const WATCH_ROWS: usize = 1000;

/// Keeps what is on screen in line with the drive, whoever changes it.
#[derive(Default)]
pub struct Watch {
    task: Option<Task<Seen>>,
    due: f64,
    /// Where in the list the next look starts.
    from: usize,
    /// Entries of this scan found on the drive before. Only these can disappear: a whole-drive
    /// scan also lists names that Windows never shows.
    present: HashSet<u32>,
}

/// What one look at the drive found.
struct Seen {
    generation: u64,
    /// The drive bar's path, and its space.
    path: String,
    disk: Option<DiskInfo>,
    present: Vec<u32>,
    missing: Vec<u32>,
    secs: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    View,
    Compression,
    About,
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

    /// Queue a task unless something unfinished works on the same files. `from` is where in the
    /// window it was asked for.
    fn start_job(&mut self, job: Job, from: (f32, f32)) -> Option<u64> {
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
        self.flight = Some(Flight {
            kind: job.kind,
            from,
            start: None,
        });
        let id = self.jobs.add(job);
        self.poll_jobs();
        Some(id)
    }

    pub fn confirm_delete(&mut self) {
        // Not before the server has said yes.
        if self
            .confirm_delete
            .as_ref()
            .is_none_or(|c| c.allowed != Some(true))
        {
            return;
        }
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
        // From the middle, where the question was just answered.
        self.start_job(job, (self.win_w / 2.0, self.win_h / 2.0));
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
            job.stop();
        }
    }

    /// Advance all tasks and apply finished ones. Returns true when something visible changed.
    pub(super) fn poll_jobs(&mut self) -> bool {
        self.jobs.limits = (self.settings.tasks_ssd, self.settings.tasks_hdd);
        let (ended, mut changed) = self.jobs.poll(self.now, &self.waker, self.headless_sync);
        for (index, outcome) in ended {
            self.watch_soon();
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
        changed | self.apply_changes()
    }

    pub fn mark_deleted(&mut self, nodes: Vec<u32>) {
        if !nodes.is_empty() {
            self.to_remove.extend(&nodes);
            self.deleted.extend(nodes);
            self.refresh_map_marks();
        }
    }

    /// The scan these belong to is gone.
    pub(super) fn forget_removed(&mut self) {
        self.to_remove.clear();
        self.lost = Arc::default();
        self.watch.present.clear();
        self.watch.from = 0;
    }

    /// Look at the drive as soon as possible.
    pub(super) fn watch_soon(&mut self) {
        self.watch.due = 0.0;
    }

    /// There is a drive to look at, not just an imported scan.
    fn has_watch(&self) -> bool {
        self.drive_info.is_some() || (self.tree.is_some() && !self.tree_imported)
    }

    /// When the next look at the drive is due, for waking the window.
    pub fn next_watch(&self) -> Option<f64> {
        (self.watch.task.is_none() && self.has_watch())
            .then(|| (self.watch.due - self.now).max(0.05))
    }

    /// Refresh the free space, and cross out listed entries that were deleted elsewhere.
    pub(super) fn poll_watch(&mut self) -> bool {
        let mut changed = false;
        if let Some(task) = &self.watch.task {
            match task.poll() {
                Poll::Pending => return false,
                Poll::Ready(seen) => changed = self.apply_seen(seen),
                Poll::Lost => self.watch.due = self.now + WATCH_SECS,
            }
            self.watch.task = None;
        }
        if !self.has_watch() || self.now < self.watch.due {
            return changed;
        }
        let path = self.target_input.text.trim().trim_matches('"').to_string();
        let tree = self
            .tree
            .clone()
            .filter(|_| !self.tree_imported && !self.scanning);
        let mut nodes = Vec::new();
        if let Some(tree) = &tree {
            let count = if self.view_mode == super::ViewMode::Files {
                self.file_rows.len()
            } else {
                self.rows.len()
            };
            let from = if self.watch.from < count {
                self.watch.from
            } else {
                0
            };
            let to = (from + WATCH_ROWS).min(count);
            self.watch.from = to;
            for i in from..to {
                let id = if self.view_mode == super::ViewMode::Files {
                    self.file_rows[i]
                } else if self.rows[i].kind == super::RowKind::FilesGroup {
                    continue;
                } else {
                    self.rows[i].node
                };
                if id != tree.root && !self.is_deleted(id) {
                    nodes.push((id, tree.path(id)));
                }
            }
        }
        let root = tree.map(|t| t.path(t.root));
        let generation = self.generation;
        let work = move || {
            let start = Instant::now();
            let (mut present, mut missing) = (Vec::new(), Vec::new());
            for (id, path) in nodes {
                match std::fs::symlink_metadata(&path) {
                    Ok(_) => present.push(id),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing.push(id),
                    Err(_) => {}
                }
            }
            // An unplugged drive did not lose its files.
            if !root.is_some_and(|r| std::fs::read_dir(r).is_ok()) {
                missing.clear();
            }
            Seen {
                generation,
                disk: drives::disk_info(&path),
                path,
                present,
                missing,
                secs: start.elapsed().as_secs_f64(),
            }
        };
        self.watch.due = f64::INFINITY;
        if self.headless_sync {
            changed |= self.apply_seen(work());
        } else {
            self.watch.task = Some(Task::spawn(self.waker.clone(), work));
        }
        changed
    }

    fn apply_seen(&mut self, seen: Seen) -> bool {
        let pause = if self.jobs.is_busy() {
            WATCH_BUSY_SECS
        } else {
            WATCH_SECS
        };
        // Slow drives are left in peace for longer. `watch_soon` during the look wins.
        if self.watch.due > 0.0 {
            self.watch.due = self.now + pause.max(seen.secs * 20.0);
        }
        let mut changed = false;
        let shown = self.target_input.text.trim().trim_matches('"') == seen.path;
        // How full a network drive is may not be known before this look.
        let wanted = self.drive_info.is_some()
            || (network::is_network(&seen.path)
                && matches!(
                    self.start_source.as_ref().unwrap_or(&self.source),
                    ScanSource::Directory(_)
                ));
        if shown && wanted && seen.disk.is_some() && self.drive_info != seen.disk {
            self.drive_info = seen.disk;
            changed = true;
        }
        if seen.generation == self.generation && !self.scanning {
            let known = &self.watch.present;
            let gone: Vec<u32> = seen
                .missing
                .into_iter()
                .filter(|id| known.contains(id) && !self.is_deleted(*id))
                .collect();
            self.watch.present.extend(seen.present);
            if !gone.is_empty() {
                self.mark_deleted(gone);
                changed |= self.apply_changes() | true;
            }
        }
        changed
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
            Outcome::Crashed | Outcome::Refused(_) => return,
            Outcome::Compress(report, _) => {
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
    /// Deleted entries leave the folder totals in the same way.
    fn apply_changes(&mut self) -> bool {
        let generation = self.generation;
        self.new_sizes.retain(|(g, _)| *g == generation);
        if self.new_sizes.is_empty() && self.to_remove.is_empty() {
            return false;
        }
        let Some(tree) = self.tree.as_mut().and_then(Arc::get_mut) else {
            return false;
        };
        let sizes_changed = !self.new_sizes.is_empty();
        for (_, updates) in self.new_sizes.drain(..) {
            tree.set_allocated(&updates);
        }
        if !self.to_remove.is_empty() {
            let lost = Arc::make_mut(&mut self.lost);
            for (folder, (size, allocated)) in tree.remove(&std::mem::take(&mut self.to_remove)) {
                let total = lost.entry(folder).or_default();
                total.0 += size;
                total.1 += allocated;
            }
        }
        self.ext_cache.clear();
        self.schedule_extensions(self.cur_folder);
        self.rebuild_rows();
        if sizes_changed && self.file_ready && self.file_sort == super::FileSort::Allocated {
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

    // ── compress ────────────────────────────────────────────────────────────────────────

    /// Find out in the background whether the scanned drive can compress files, for the menu.
    pub(super) fn check_compress_support(&mut self) {
        self.compress_support = None;
        self.support_task = None;
        // Folders scanned together can be on different drives; each task checks its own.
        if !CAN_COMPRESS || self.tree_imported || matches!(self.source, ScanSource::Multiple(_)) {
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

    pub fn can_uncompress(&self) -> bool {
        !matches!(&self.compress_support, Some(Ok(b)) if !b.can_uncompress())
    }

    /// Compress or uncompress `node`, or the whole selection when `node` is part of it, with the
    /// strength and exclusions from the settings.
    pub fn compress_node(&mut self, node: u32, uncompress: bool) {
        let menu = self.context_menu.take();
        if !CAN_COMPRESS || self.tree_imported || self.scanning {
            return;
        }
        if let Some(reason) = self.compress_blocker() {
            self.toast = Some((reason.to_string(), self.now + 8.0));
            return;
        }
        let Some(tree) = self.tree.clone() else {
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
        if items.is_empty() {
            self.toast = Some(("Already deleted".into(), self.now + 2.5));
            return;
        }
        self.properties_node = None;
        let kind = if uncompress {
            Kind::Uncompress
        } else {
            Kind::Compress
        };
        let cancel = CancelToken::new();
        let drives = Drives::default();
        let work = Work::Compress {
            ready: prepare_compress(
                tree,
                &items,
                uncompress,
                &self.settings,
                &cancel,
                &drives,
                self.headless_sync,
            ),
            known: crate::settings::known_path().filter(|_| !self.headless_sync),
        };
        let mut job = Job::new(kind, items, self.generation, work);
        job.cancel = cancel;
        job.drives = drives;
        let from = menu.map_or((self.win_w / 2.0, self.win_h / 2.0), |m| (m.x, m.y));
        let stop = job.cancel.clone();
        if self.start_job(job, from).is_none() {
            stop.cancel();
        }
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
    }

    // ── settings ────────────────────────────────────────────────────────────────────────

    pub fn open_settings(&mut self, tab: SettingsTab) {
        self.close_popups();
        self.excludes_edit = TextEdit::new(self.settings.excludes.clone());
        self.excludes_open = false;
        self.settings_tab = tab;
        self.settings_open = true;
    }

    fn close_popups(&mut self) {
        self.picker_open = false;
        self.context_menu = None;
        self.properties_node = None;
        self.search_open = false;
        self.tasks_open = false;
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

    /// Bring Explorer's menu in line with the setting. At startup this corrects the entry after
    /// Saffron was moved.
    pub fn update_explorer_menu(&mut self, report: bool) {
        // Without a settings file this is a test or a snapshot.
        if self.settings_file.is_none() || cfg!(test) {
            return;
        }
        if let Err(e) = explorer_menu::set(self.settings.explorer_menu) {
            crate::logging::log_line("ERROR", &format!("Explorer menu: {e}"));
            if report {
                let text = format!("Could not change Explorer's menu: {e}");
                self.toast = Some((text, self.now + 6.0));
            }
        }
    }

    // ── network drives ──────────────────────────────────────────────────────────────────

    /// Ask the servers how full their drives are, each on its own thread.
    pub fn ask_network_drives(&mut self) {
        if self.headless_sync {
            return;
        }
        for d in &mut self.drives {
            let asking = self.space_tasks.iter().any(|(path, _)| *path == d.path);
            if d.is_network() && !asking {
                if d.info().is_none() {
                    d.space = Space::Asking;
                }
                let path = d.path.clone();
                let work = move || drives::ask_space(&path);
                let task = Task::spawn(self.waker.clone(), work);
                self.space_tasks.push((d.path.clone(), task));
            }
        }
    }

    pub(super) fn poll_network(&mut self) -> bool {
        let mut changed = false;
        for (path, task) in std::mem::take(&mut self.space_tasks) {
            match task.poll() {
                Poll::Pending => self.space_tasks.push((path, task)),
                Poll::Ready(space) => {
                    self.apply_space(&path, space);
                    changed = true;
                }
                Poll::Lost => {}
            }
        }
        if let Some(task) = self.location_task.take() {
            match task.poll() {
                Poll::Pending => self.location_task = Some(task),
                Poll::Ready(location) => {
                    self.show_location(location);
                    changed = true;
                }
                Poll::Lost => {}
            }
        }
        if let Some(task) = &self.delete_check {
            let allowed = match task.poll() {
                Poll::Pending => return changed,
                Poll::Ready(allowed) => allowed,
                // The deletion itself tells what is wrong.
                Poll::Lost => true,
            };
            self.delete_check = None;
            if let Some(c) = &mut self.confirm_delete {
                c.allowed = Some(allowed);
                changed = true;
            }
        }
        changed
    }

    pub fn apply_space(&mut self, path: &str, space: Space) {
        let Some(drive) = self.drives.iter_mut().find(|d| d.path == path) else {
            return;
        };
        drive.space = space;
        if let Some(info) = drive.info()
            && self.target_input.text == path
        {
            self.drive_info = Some(info);
        }
    }

    /// Before deleting on a network drive, find out whether the server would let us.
    pub(super) fn check_delete(&mut self) {
        self.delete_check = None;
        let Some(c) = self.confirm_delete.as_ref().filter(|c| c.network) else {
            return;
        };
        // Enough to tell a read-only share; the rest shows when deleting.
        let paths: Vec<String> = std::iter::once(&c.path)
            .chain(c.more.iter().map(|i| &i.path))
            .filter(|p| network::is_network(p))
            .take(50)
            .cloned()
            .collect();
        let work = move || paths.iter().any(|p| network::may_delete(p));
        if self.headless_sync {
            let allowed = work();
            if let Some(c) = &mut self.confirm_delete {
                c.allowed = Some(allowed);
            }
        } else {
            self.delete_check = Some(Task::spawn(self.waker.clone(), work));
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
        if old.is_some_and(|o| o.explorer_menu != s.explorer_menu) {
            self.update_explorer_menu(true);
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
        !self.new_sizes.is_empty() || !self.to_remove.is_empty()
    }

    /// A dialog that takes over the keyboard is open.
    pub fn modal_open(&self) -> bool {
        self.confirm_close
            || self.confirm_delete.is_some()
            || self.update_dialog_open
            || self.settings_open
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
