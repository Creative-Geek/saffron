//! Application state: scan lifecycle, tree rows, treemap cache, extensions, search, splitter.

mod ops;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rune::{Pixels, TextEdit, Waker};
use saffron_engine::treemap::{self, Tile};
use saffron_engine::{
    CancelToken, ExtensionStat, HardLinks, LayoutOptions, Method, MethodUsed, NONE, NodeFilter,
    Progress, ProgressSnapshot, Scan, ScanOptions, SearchOptions, SearchResults, SortKey, Tree,
    WalkOptions,
};

use crate::drives::{self, DiskInfo, DriveEntry, Space};
use crate::jobs::{Jobs, Poll, Task, drop_later};
use crate::network;
use crate::selfupdate;
use crate::settings::Settings;
use crate::update::{self, ReleaseInfo, UpdateStatus};
use crate::util::*;

pub use ops::{CAN_COMPRESS, FLY_SECS, Flight, GLOW_SECS, SettingsTab};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    Logical,
    Allocated,
}

impl Basis {
    /// The node's size in this basis.
    pub fn of(self, node: &saffron_engine::Node) -> u64 {
        match self {
            Basis::Logical => node.size,
            Basis::Allocated => node.allocated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepthMode {
    One,
    Two,
    Three,
    Four,
    All,
}

impl DepthMode {
    pub fn max_depth(self) -> Option<u32> {
        match self {
            DepthMode::One => Some(0),
            DepthMode::Two => Some(1),
            DepthMode::Three => Some(2),
            DepthMode::Four => Some(3),
            DepthMode::All => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            DepthMode::One => "1",
            DepthMode::Two => "2",
            DepthMode::Three => "3",
            DepthMode::Four => "4",
            DepthMode::All => "all",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            DepthMode::One => "depth-1",
            DepthMode::Two => "depth-2",
            DepthMode::Three => "depth-3",
            DepthMode::Four => "depth-4",
            DepthMode::All => "depth-all",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Dir,
    FilesGroup,
    File,
}

/// Which table fills the upper-left pane: the folder tree or a flat list of every file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Tree,
    Files,
}

/// Sort columns available in the flat File View.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSort {
    Name,
    Size,
    Allocated,
    Modified,
}

#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub kind: RowKind,
    pub node: u32,
    pub depth: u16,
}

pub fn row_key(r: &Row) -> String {
    match r.kind {
        RowKind::Dir => format!("row-d-{}", r.node),
        RowKind::FilesGroup => format!("row-g-{}", r.node),
        RowKind::File => format!("row-f-{}", r.node),
    }
}

#[derive(Debug, Clone)]
pub struct MapLabel {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: String,
    pub header: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ContextMenu {
    pub node: u32,
    pub x: f32,
    pub y: f32,
    /// Opened on a `[N Files]` row; `node` is then the containing folder.
    pub group: bool,
}

#[derive(Debug, Clone)]
pub struct PropertiesInfo {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub allocated: u64,
    pub files: u64,
    pub folders: u64,
    pub items: u64,
    pub modified: String,
    pub attr: String,
}

/// What a scan is reading: a folder, several folders combined under a synthetic root, an MFT
/// dump/NTFS image file, or a Saffron CSV export.
#[derive(Debug, Clone)]
pub enum ScanSource {
    Directory(PathBuf),
    Multiple(Vec<PathBuf>),
    MftFile(PathBuf),
    CsvFile(PathBuf),
}

impl ScanSource {
    pub fn label(&self) -> String {
        match self {
            ScanSource::Directory(p) => p.to_string_lossy().into_owned(),
            ScanSource::Multiple(v) => format!("{} folders", v.len()),
            ScanSource::MftFile(p) => format!("MFT file {}", p.display()),
            ScanSource::CsvFile(p) => format!("CSV file {}", p.display()),
        }
    }

    pub fn primary_path(&self) -> PathBuf {
        match self {
            ScanSource::Directory(p) | ScanSource::MftFile(p) | ScanSource::CsvFile(p) => p.clone(),
            ScanSource::Multiple(v) => v.first().cloned().unwrap_or_default(),
        }
    }
}

/// Longest run of rows that unfolds/folds with an animation; longer blocks are only visible
/// this far down the window anyway.
const ANIM_MAX_ROWS: usize = 48;
pub const ANIM_SECS: f64 = 0.18;
/// How long the pointer rests on a button before its name appears.
pub const TIP_SECS: f64 = 0.35;

/// A folder or files group unfolding (rows grow in) or folding (ghost rows shrink away).
pub struct RowAnim {
    /// Row index of the first animating row.
    pub at: usize,
    pub len: usize,
    /// Rows already removed from `rows`, still drawn while they fold. Empty when unfolding.
    pub ghosts: Vec<Row>,
    started: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct DeleteItem {
    pub node: u32,
    pub path: String,
    pub is_dir: bool,
}

/// What "Open file location" can show.
enum Location {
    Entry(String),
    /// The entry is gone; this is the closest folder that is still there.
    Folder(String),
    Gone,
}

#[derive(Debug, Clone)]
pub struct DeleteConfirm {
    /// Further entries of a multi-selection delete; the other fields describe the first.
    pub more: Vec<DeleteItem>,
    pub node: u32,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub permanent: bool,
    /// On a network drive, where nothing goes to the Recycle Bin.
    pub network: bool,
    /// Whether deleting is allowed. `None` while the server is being asked.
    pub allowed: Option<bool>,
}

/// Totals for the direct loose files of one folder (not including subfolders' contents).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LooseStats {
    pub files: u64,
    pub size: u64,
    pub allocated: u64,
    /// Latest modification FILETIME among the direct files (0 if none).
    pub modified: u64,
}

/// Sum only the direct child files of `folder`; subdirectories and their sizes are excluded.
pub fn loose_file_stats(tree: &Tree, folder: u32) -> LooseStats {
    let mut out = LooseStats::default();
    for c in tree.children(folder) {
        let n = tree.node(c);
        if !n.is_dir && !n.is_removed() {
            out.files += 1;
            out.size = out.size.saturating_add(n.size);
            out.allocated = out.allocated.saturating_add(n.allocated);
            out.modified = out.modified.max(n.modified);
        }
    }
    out
}

/// Whether a node is hidden: Windows uses FILE_ATTRIBUTE_HIDDEN (0x2); Unix marks dot-names
/// with the same bit (and they also count as hidden by name for synthetic trees).
pub fn node_hidden(node: &saffron_engine::Node) -> bool {
    if node.attributes & 0x2 != 0 {
        return true;
    }
    #[cfg(not(windows))]
    {
        node.name.starts_with('.')
    }
    #[cfg(windows)]
    {
        false
    }
}

pub struct Install {
    pub progress: selfupdate::Progress,
    /// Delivers the program to restart, or the failure. `None` once finished.
    rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    pub error: Option<String>,
}

impl Install {
    pub fn new(
        progress: selfupdate::Progress,
        rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    ) -> Self {
        Install {
            progress,
            rx,
            error: None,
        }
    }
}

/// The File View list for one filter and sort order.
struct FileList {
    all: Arc<Vec<u32>>,
    rows: Vec<u32>,
    filter: String,
}

/// A finished treemap for one window size.
struct MapView {
    w: f32,
    h: f32,
    tiles: Vec<Tile>,
    tile_of_node: Vec<u32>,
    labels: Vec<MapLabel>,
    raster: treemap::Raster,
    layout_ms: f64,
    raster_ms: f64,
}

pub struct State {
    // target + scan lifecycle
    pub target: PathBuf,
    pub tree: Option<Arc<Tree>>,
    pub scanning: bool,
    pub needs_scan: bool,
    pub scan_method: String,
    pub scan_elapsed_ms: f64,
    pub scan_errors: u64,
    pub scan_fallback: Option<String>,
    pub scan_error: Option<String>,
    pub progress: Option<Progress>,
    pub progress_snapshot: ProgressSnapshot,
    pub cancel: Option<CancelToken>,
    pub scan_rx: Option<mpsc::Receiver<std::io::Result<Scan>>>,
    pub pending_path: Option<String>,
    pub waker: Option<Waker>,
    pub headless_sync: bool,
    /// Backend preference from `--method auto|mft|walk` (default Auto).
    pub scan_method_pref: Method,
    /// Current scan input (directory, multiple folders, MFT file/image, or CSV file).
    pub source: ScanSource,
    /// The results on screen came from a CSV or MFT file.
    pub tree_imported: bool,
    /// Non-directory selection staged on the start screen until Scan is clicked.
    pub start_source: Option<ScanSource>,
    /// Background CSV export completion channel.
    pub export_rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,

    // Ready-to-Scan start screen
    pub target_input: TextEdit,
    pub drives: Vec<DriveEntry>,
    /// Servers being asked how full a network drive is.
    space_tasks: Vec<(String, Task<Space>)>,
    /// The server being asked whether the entries in `confirm_delete` may go.
    delete_check: Option<Task<bool>>,
    location_task: Option<Task<Location>>,
    pub drive_index: usize,
    pub picker_open: bool,
    pub drive_info: Option<DiskInfo>,
    pub last_input_path: String,

    // tree/table
    pub expanded: HashSet<u32>,
    pub files_open: HashSet<u32>,
    pub selected: u32,
    pub selected_group: bool,
    pub cur_folder: u32,
    pub cursor: Option<usize>,
    pub rows: Vec<Row>,
    /// Ctrl/Shift selection (files and folders). `None` means only `selected` is highlighted.
    pub multi: Option<HashSet<u32>>,
    /// Where a Shift range starts: the last entry picked without Shift.
    anchor: Option<(u32, bool)>,
    pub anim: Option<RowAnim>,
    pub sort_key: SortKey,
    pub sort_desc: bool,

    // treemap
    pub map_w: f32,
    pub map_h: f32,
    pub map_layout_w: f32,
    pub map_layout_h: f32,
    pub map_dirty: bool,
    map_task: Option<Task<MapView>>,
    pub map_layout_ms: f64,
    pub map_raster_ms: f64,
    pub tiles: Vec<Tile>,
    pub tile_of_node: Vec<u32>,
    pub labels: Vec<MapLabel>,
    pub base: Option<Pixels>,
    pub hover_tile: Option<usize>,
    pub hover_pos: (f32, f32),
    pub hover_demo: bool,
    pub sel_tile: Option<usize>,
    pub depth: DepthMode,
    pub basis: Basis,

    // layout
    pub win_w: f32,
    pub win_h: f32,
    pub main_h: f32,
    pub split_frac: f32,
    pub split_start: f32,
    pub dragging_split: bool,
    pub types_w: f32,
    pub types_drag_start_w: f32,
    pub show_types: bool,
    pub show_map: bool,

    // context menu / properties / delete confirmation / status notice
    pub context_menu: Option<ContextMenu>,
    pub properties_node: Option<u32>,
    pub confirm_delete: Option<DeleteConfirm>,
    /// Nodes whose files/folders were deleted since the last scan. They stay in the tree
    /// crossed out and their treemap tiles are outlined in red until a refresh (Scan) replaces
    /// the tree without rescanning on delete.
    pub deleted: HashSet<u32>,
    pub toast: Option<(String, f64)>,

    // extensions
    pub ext_cache: HashMap<u32, Vec<ExtensionStat>>,
    pub extensions: Vec<ExtensionStat>,
    pub ext_pending: Option<u32>,
    pub ext_rx: Option<mpsc::Receiver<(u32, Vec<ExtensionStat>)>>,

    // search
    pub search: TextEdit,
    pub last_query: String,
    pub search_due: Option<f64>,
    pub search_pending: bool,
    pub search_open: bool,
    pub search_results: Option<SearchResults>,
    pub search_query: String,
    pub search_rx: Option<mpsc::Receiver<(String, SearchResults)>>,
    pub search_cancel: Option<CancelToken>,
    pub now: f64,
    pub generation: u64,

    // flat File View
    pub view_mode: ViewMode,
    pub file_sort: FileSort,
    pub file_sort_desc: bool,
    pub all_files: Arc<Vec<u32>>,
    pub file_rows: Vec<u32>,
    pub file_ready: bool,
    /// The list is being collected, filtered or sorted; `file_rows` is the previous one.
    pub file_collecting: bool,
    file_task: Option<Task<Option<FileList>>>,
    file_cancel: CancelToken,
    pub file_filter: String,
    pub file_cursor: Option<usize>,

    // check for updates
    pub update_status: UpdateStatus,
    pub update_dialog_open: bool,
    pub update_rx: Option<mpsc::Receiver<Result<ReleaseInfo, String>>>,
    /// An in-app update being downloaded, or the reason it failed.
    pub installing: Option<Install>,
    /// The check runs by itself at startup, so only a new version is worth mentioning.
    pub update_quiet: bool,

    // tasks
    pub jobs: Jobs,
    pub tasks_open: bool,
    pub flight: Option<Flight>,
    /// The button under the pointer that explains itself, and since when.
    pub tip: Option<(&'static str, &'static str, Option<f64>)>,
    pub tip_shown: bool,
    pub settings_tab: SettingsTab,
    /// The exclusion list is unfolded.
    pub excludes_open: bool,
    pub(crate) compress_support: Option<Result<saffron_engine::compress::Backend, String>>,
    support_task: Option<Task<Result<saffron_engine::compress::Backend, String>>>,
    /// Searches for entries that a partly finished delete did remove, by scan.
    gone_tasks: Vec<(u64, Task<Vec<u32>>)>,
    /// Paths of deletes that ended while a scan was running.
    gone_while_scanning: Vec<String>,
    /// On-disk sizes measured by a compress task, waiting to go into the tree of that scan.
    new_sizes: Vec<(u64, Vec<(u32, u64)>)>,
    /// Deleted entries that still count towards the folders above them, waiting like `new_sizes`.
    to_remove: Vec<u32>,
    /// What folders lost to deleted entries, (size, allocated). The map keeps their place, in
    /// red, until the next scan.
    lost: Arc<HashMap<u32, (u64, u64)>>,
    /// Looks at the free space and at the listed entries every few seconds.
    watch: ops::Watch,
    /// The user wants to close the window while tasks run.
    pub confirm_close: bool,
    /// Tasks were told to stop; the window closes after the last one.
    pub closing: bool,

    // settings and about
    pub settings: Settings,
    /// `None` keeps the settings in memory only (tests, snapshots).
    pub settings_file: Option<PathBuf>,
    pub settings_open: bool,
    pub excludes_edit: TextEdit,
}

impl State {
    pub fn new(target: PathBuf, headless_sync: bool) -> Self {
        let target_text = target.to_string_lossy().into_owned();
        let source = ScanSource::Directory(target.clone());
        let drives = drives::list_drives();
        let drive_index = drives::default_drive(&drives);
        let drive_info = drives
            .iter()
            .find(|d| d.path.eq_ignore_ascii_case(&target_text))
            .and_then(DriveEntry::info)
            .or_else(|| drives::local_disk_info(&target_text).filter(|_| target.is_dir()));
        State {
            source,
            tree_imported: false,
            start_source: None,
            export_rx: None,
            target,
            tree: None,
            scanning: false,
            needs_scan: !headless_sync,
            scan_method: String::new(),
            scan_elapsed_ms: 0.0,
            scan_errors: 0,
            scan_fallback: None,
            scan_error: None,
            progress: None,
            progress_snapshot: ProgressSnapshot::default(),
            cancel: None,
            scan_rx: None,
            pending_path: None,
            waker: None,
            headless_sync,
            scan_method_pref: Method::Auto,
            target_input: TextEdit::new(target_text),
            drives,
            space_tasks: Vec::new(),
            delete_check: None,
            location_task: None,
            drive_index,
            picker_open: false,
            drive_info,
            last_input_path: String::new(),
            expanded: HashSet::new(),
            files_open: HashSet::new(),
            selected: 0,
            cur_folder: 0,
            cursor: None,
            rows: Vec::new(),
            multi: None,
            anchor: None,
            anim: None,
            sort_key: SortKey::Size,
            sort_desc: true,
            map_w: WIN_W - TYPES_W - 1.0,
            map_h: 440.0,
            map_layout_w: 0.0,
            map_layout_h: 0.0,
            map_dirty: true,
            map_task: None,
            map_layout_ms: 0.0,
            map_raster_ms: 0.0,
            tiles: Vec::new(),
            tile_of_node: Vec::new(),
            labels: Vec::new(),
            base: None,
            hover_tile: None,
            hover_pos: (0.0, 0.0),
            hover_demo: false,
            sel_tile: None,
            depth: DepthMode::All,
            basis: Basis::Allocated,
            win_w: WIN_W,
            win_h: WIN_H,
            main_h: WIN_H - HEADER_H - FOOTER_H - 2.0,
            split_frac: 0.45,
            split_start: 0.45,
            dragging_split: false,
            types_w: TYPES_W,
            types_drag_start_w: TYPES_W,
            show_types: true,
            show_map: true,
            context_menu: None,
            properties_node: None,
            confirm_delete: None,
            deleted: HashSet::new(),
            selected_group: false,
            toast: None,
            ext_cache: HashMap::new(),
            extensions: Vec::new(),
            ext_pending: None,
            ext_rx: None,
            search: TextEdit::new(""),
            last_query: String::new(),
            search_due: None,
            search_pending: false,
            search_open: false,
            search_results: None,
            search_query: String::new(),
            search_rx: None,
            search_cancel: None,
            now: 0.0,
            generation: 0,
            view_mode: ViewMode::Tree,
            file_sort: FileSort::Size,
            file_sort_desc: true,
            all_files: Arc::default(),
            file_rows: Vec::new(),
            file_ready: false,
            file_collecting: false,
            file_task: None,
            file_cancel: CancelToken::new(),
            file_filter: String::new(),
            file_cursor: None,
            update_status: UpdateStatus::Idle,
            update_dialog_open: false,
            update_rx: None,
            installing: None,
            update_quiet: false,
            jobs: Jobs::default(),
            tasks_open: false,
            flight: None,
            tip: None,
            tip_shown: false,
            settings_tab: SettingsTab::General,
            excludes_open: false,
            compress_support: None,
            support_task: None,
            gone_tasks: Vec::new(),
            gone_while_scanning: Vec::new(),
            new_sizes: Vec::new(),
            to_remove: Vec::new(),
            lost: Arc::default(),
            watch: ops::Watch::default(),
            confirm_close: false,
            closing: false,
            settings: Settings::default(),
            settings_file: None,
            settings_open: false,
            excludes_edit: TextEdit::new(""),
        }
    }

    #[allow(dead_code)]
    /// Build an idle Ready-to-Scan state (no scan started; nothing is scanned until the user
    /// chooses a drive/folder and clicks Scan).
    pub fn new_idle(headless_sync: bool) -> Self {
        let drives = drives::list_drives();
        let idx = drives::default_drive(&drives);
        let path = drives.get(idx).map(|d| d.path.clone()).unwrap_or_else(|| {
            if cfg!(windows) {
                "C:\\".to_string()
            } else {
                "/".to_string()
            }
        });
        let mut s = State::new(PathBuf::from(&path), headless_sync);
        s.drives = drives;
        s.drive_index = idx;
        s.target_input = TextEdit::new(&path);
        s.last_input_path = path;
        s.drive_info = s
            .drives
            .get(idx)
            .and_then(DriveEntry::info)
            .or_else(|| drives::local_disk_info(&s.target_input.text));
        s.needs_scan = false;
        s
    }

    pub fn toggle_picker(&mut self) {
        self.picker_open = !self.picker_open;
        if self.picker_open {
            self.ask_network_drives();
        }
    }

    // ── check for updates ─────────────────────────────────────────────────────────────

    /// Open the Check for Updates dialog; starts a background check if idle or after an error.
    pub fn open_update_dialog(&mut self) {
        self.update_dialog_open = true;
        self.update_quiet = false;
        self.confirm_delete = None;
        self.close_settings();
        self.picker_open = false;
        self.context_menu = None;
        if matches!(
            self.update_status,
            UpdateStatus::Idle | UpdateStatus::Error(_)
        ) {
            self.start_update_check();
        }
    }

    /// Download and install the available release, then restart into it.
    pub fn start_update_install(&mut self) {
        let UpdateStatus::Available { latest, .. } = &self.update_status else {
            return;
        };
        if self.installing.as_ref().is_some_and(|i| i.error.is_none()) {
            return;
        }
        let tag = latest.clone();
        if self.update_blocked() {
            return;
        }
        let progress = selfupdate::Progress::default();
        let (tx, rx) = mpsc::channel();
        self.installing = Some(Install::new(progress.clone(), Some(rx)));
        if self.headless_sync {
            return;
        }
        crate::logging::log_line("INFO", &format!("installing update {tag}"));
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let _ = tx.send(selfupdate::update_to(&tag, &progress));
            if let Some(w) = waker {
                w();
            }
        });
    }

    fn poll_install(&mut self) -> bool {
        let Some(install) = &mut self.installing else {
            return false;
        };
        let Some(rx) = &install.rx else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => Err("The update stopped unexpectedly".into()),
        };
        install.rx = None;
        let restarted = result.and_then(|exe| {
            std::process::Command::new(&exe)
                .args(std::env::args_os().skip(1))
                .spawn()
                .map_err(|e| format!("Updated, but could not restart: {e}. Open Saffron again."))
        });
        match restarted {
            Ok(_) => {
                crate::logging::log_line("INFO", "update installed; restarting");
                std::process::exit(0);
            }
            Err(e) => {
                crate::logging::log_line("ERROR", &format!("update failed: {e}"));
                install.error = Some(e);
                true
            }
        }
    }

    pub fn close_update_dialog(&mut self) {
        // Closing mid-download would leave the restart to come as a surprise.
        match &self.installing {
            Some(i) if i.error.is_none() => return,
            _ => self.installing = None,
        }
        self.update_dialog_open = false;
    }

    /// Query GitHub Releases for the latest stable release on a worker thread. Headless runs
    /// (tests/snapshots) never touch the network; tests inject results via
    /// [`State::apply_update_result`].
    pub fn start_update_check(&mut self) {
        if self.update_rx.is_some() {
            return;
        }
        self.update_status = UpdateStatus::Checking;
        if self.headless_sync {
            return;
        }
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            let res = update::fetch_latest();
            let _ = tx.send(res);
            if let Some(w) = waker {
                w();
            }
        });
    }

    /// Apply a completed update check (worker result or injected test result).
    pub fn apply_update_result(&mut self, result: Result<ReleaseInfo, String>) {
        self.update_status = match result {
            Ok(info) => update::status_for_release(info, update::CURRENT_VERSION),
            Err(e) => UpdateStatus::Error(e),
        };
        crate::logging::log_line(
            "INFO",
            &format!("update check result: {:?}", self.update_status),
        );
        if std::mem::take(&mut self.update_quiet) {
            match &self.update_status {
                UpdateStatus::Available { latest, .. } => {
                    let version = update::version_display(latest);
                    self.toast = Some((
                        format!("Saffron {version} is available. Click Update to get it."),
                        self.now + 10.0,
                    ));
                }
                UpdateStatus::Error(_) => self.update_status = UpdateStatus::Idle,
                _ => {}
            }
        }
    }

    /// Open the release page (or the releases list) in the default browser.
    pub fn open_update_page(&mut self) {
        let url = match &self.update_status {
            UpdateStatus::Available { url, .. } if !url.is_empty() => url.clone(),
            _ => update::RELEASES_URL.to_string(),
        };
        if !crate::actions::open_with_default(&url) {
            self.toast = Some((format!("Could not open browser for {url}"), self.now + 4.0));
        }
    }

    pub fn select_drive(&mut self, idx: usize) {
        let Some(d) = self.drives.get(idx).cloned() else {
            return;
        };
        self.drive_index = idx;
        self.target_input.replace_text(&d.path);
        self.last_input_path = d.path.clone();
        // Selecting a drive stages it; Scan replaces the current scan (or rescans it).
        self.start_source = Some(ScanSource::Directory(PathBuf::from(&d.path)));
        self.drive_info = d.info();
        // The list of drives may be old.
        self.watch_soon();
        self.picker_open = false;
        self.scan_error = None;
    }

    /// Native "Select Folder..." result: stage that folder for an immediate scan.
    pub fn choose_folder_path(&mut self, path: PathBuf) {
        let text = path.to_string_lossy().into_owned();
        self.target_input.replace_text(&text);
        self.last_input_path = text.clone();
        self.start_source = Some(ScanSource::Directory(path));
        self.picker_open = false;
        self.scan_error = None;
        self.drive_index = self.drives.len();
        if let Some(i) = self
            .drives
            .iter()
            .position(|d| d.path.eq_ignore_ascii_case(&self.target_input.text))
        {
            self.drive_index = i;
        }
        self.drive_info = drives::local_disk_info(&text);
    }

    /// Native "Select Multiple..." result: stage several folders for a combined scan.
    pub fn choose_folders_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let text = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("; ");
        self.target_input.replace_text(&text);
        self.last_input_path = text;
        self.start_source = Some(ScanSource::Multiple(paths));
        self.picker_open = false;
        self.scan_error = None;
        self.drive_info = None;
    }

    /// Native "MFT file" result: stage an MFT dump or NTFS image for scanning.
    pub fn choose_mft_path(&mut self, path: PathBuf) {
        let text = path.to_string_lossy().into_owned();
        self.target_input.replace_text(&text);
        self.last_input_path = text;
        self.start_source = Some(ScanSource::MftFile(path));
        self.picker_open = false;
        self.scan_error = None;
        self.drive_info = None;
    }

    /// Native "CSV file" result: stage a Saffron CSV export for loading.
    pub fn choose_csv_path(&mut self, path: PathBuf) {
        let text = path.to_string_lossy().into_owned();
        self.target_input.replace_text(&text);
        self.last_input_path = text;
        self.start_source = Some(ScanSource::CsvFile(path));
        self.picker_open = false;
        self.scan_error = None;
        self.drive_info = None;
    }

    /// Validate the staged scan source (selected drive, native picker choice, or legacy path
    /// text) and start scanning. The persistent Scan button always uses this; selecting a new
    /// drive/folder replaces the scan without any separate "New Scan" screen.
    pub fn scan_from_start(&mut self) {
        self.picker_open = false;
        let staged = self.start_source.take();
        let src = if let Some(src) = staged.clone() {
            src
        } else {
            let mut raw = self
                .target_input
                .text
                .trim()
                .trim_matches('"')
                .trim()
                .to_string();
            if let Some(address) = network::address_of(&raw, &network::drives()) {
                self.target_input.replace_text(&address);
                raw = address;
            }
            if raw.is_empty() {
                self.scan_error = Some("Choose a drive or folder first".into());
                return;
            }
            let path = PathBuf::from(&raw);
            match std::fs::metadata(&path) {
                // The scan finds out, without the window waiting for the server.
                _ if network::is_network(&raw) => {}
                Err(e) => {
                    self.scan_error = Some(format!("Cannot open {raw}: {e}"));
                    return;
                }
                Ok(m) if !m.is_dir() => {
                    self.scan_error = Some(format!("Not a folder: {raw}"));
                    return;
                }
                Ok(_) => {}
            }
            ScanSource::Directory(path)
        };
        let is_dir = |p: &PathBuf| network::is_network(&p.to_string_lossy()) || p.is_dir();
        let err = match &src {
            ScanSource::Multiple(dirs) if dirs.is_empty() => {
                Some("Choose at least one folder".to_string())
            }
            ScanSource::Multiple(dirs) => dirs
                .iter()
                .find(|p| !is_dir(p))
                .map(|p| format!("Not a folder: {}", p.display())),
            ScanSource::MftFile(p) => {
                (!p.is_file()).then(|| format!("MFT file not found: {}", p.display()))
            }
            ScanSource::CsvFile(p) => {
                (!p.is_file()).then(|| format!("CSV file not found: {}", p.display()))
            }
            ScanSource::Directory(p) => {
                (!is_dir(p)).then(|| format!("Not a folder: {}", p.display()))
            }
        };
        if let Some(err) = err {
            self.scan_error = Some(err);
            if staged.is_some() {
                self.start_source = Some(src);
            }
            return;
        }
        let same = same_scan_source(&self.source, &src);
        if self.tree.is_some() && same {
            // Scan clicked again on the same source: keep the current folder like Rescan did.
            self.pending_path = self.tree.as_ref().map(|t| t.path(self.cur_folder));
        } else {
            self.pending_path = None;
        }
        self.source = src;
        self.target = self.source.primary_path();
        self.scan_error = None;
        self.last_input_path = self.target_input.text.clone();
        if self.headless_sync {
            self.sync_scan();
        } else {
            self.start_scan();
        }
    }

    /// Leave the results view and return to the Ready-to-Scan screen with the current target
    /// preselected (no scan starts until the user clicks Scan).
    pub fn return_to_start(&mut self) {
        self.abandon_scan();
        self.scanning = false;
        self.needs_scan = false;
        self.export_rx = None;
        self.start_source = None;
        self.progress = None;
        if let Some(tree) = self.tree.take() {
            drop_later(tree);
        }
        self.clear_map();
        self.rows.clear();
        self.expanded.clear();
        self.files_open.clear();
        self.ext_cache.clear();
        self.extensions.clear();
        self.ext_pending = None;
        self.ext_rx = None;
        self.hover_tile = None;
        self.sel_tile = None;
        self.selected = 0;
        self.cur_folder = 0;
        self.cursor = None;
        self.close_search();
        self.picker_open = false;
        self.scan_error = None;
        self.context_menu = None;
        self.properties_node = None;
        self.confirm_delete = None;
        self.deleted.clear();
        self.forget_removed();
        self.multi = None;
        self.anchor = None;
        self.selected_group = false;
        self.drives = drives::list_drives();
        let path = match &self.source {
            ScanSource::Directory(p) => p.to_string_lossy().into_owned(),
            _ => {
                let idx = drives::default_drive(&self.drives);
                self.drives
                    .get(idx)
                    .map(|d| d.path.clone())
                    .unwrap_or_else(|| {
                        if cfg!(windows) {
                            "C:\\".to_string()
                        } else {
                            "/".to_string()
                        }
                    })
            }
        };
        self.source = ScanSource::Directory(PathBuf::from(&path));
        self.target = PathBuf::from(&path);
        self.target_input = TextEdit::new(&path);
        self.last_input_path = path.clone();
        if let Some(i) = self
            .drives
            .iter()
            .position(|d| d.path.eq_ignore_ascii_case(&path))
        {
            self.drive_index = i;
            self.drive_info = self.drives[i].info();
        } else {
            self.drive_info = drives::local_disk_info(&path);
        }
        self.ask_network_drives();
    }

    #[allow(dead_code)]
    pub fn from_tree(target: PathBuf, tree: Tree, headless_sync: bool) -> Self {
        let mut s = State::new(target, headless_sync);
        let scan = Scan {
            tree,
            method: MethodUsed::Walk,
            elapsed: Duration::ZERO,
            errors: 0,
            unreadable: Vec::new(),
            skipped_mounts: Vec::new(),
            cancelled: false,
            fallback_reason: None,
            mft: None,
        };
        s.apply_scan(scan);
        s
    }

    // ── scan lifecycle ───────────────────────────────────────────────────────────────────

    /// Run a scan synchronously (headless snapshots/tests). Records the error on failure.
    pub fn sync_scan(&mut self) {
        crate::logging::log_line(
            "INFO",
            &format!(
                "scan start: source={} method={:?}",
                self.source.label(),
                self.scan_method_pref
            ),
        );
        let opts = ScanOptions {
            method: self.scan_method_pref,
            hard_links: HardLinks::CountOnce,
            walk: WalkOptions::default(),
            cancel: CancelToken::new(),
            progress: Some(Progress::new()),
        };
        match run_scan_source(&self.source, &opts) {
            Ok(scan) => self.apply_scan(scan),
            Err(e) => {
                crate::logging::log_line(
                    "ERROR",
                    &format!("scan failed: source={} error={e}", self.source.label()),
                );
                self.scanning = false;
                self.scan_error = Some(e.to_string());
                self.tree = None;
            }
        }
    }

    /// Start a scan on a background thread. Requires [`State::waker`] set from `AppSpec::setup`.
    pub fn start_scan(&mut self) {
        self.abandon_scan();
        let progress = Progress::new();
        let cancel = CancelToken::new();
        let opts = ScanOptions {
            method: self.scan_method_pref,
            hard_links: HardLinks::CountOnce,
            walk: WalkOptions::default(),
            cancel: cancel.clone(),
            progress: Some(progress.clone()),
        };
        let source = self.source.clone();
        crate::logging::log_line(
            "INFO",
            &format!(
                "scan start: source={} method={:?}",
                source.label(),
                self.scan_method_pref
            ),
        );
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = run_scan_source(&source, &opts);
            let _ = tx.send(res);
            if let Some(w) = waker {
                w();
            }
        });
        self.scanning = true;
        self.gone_while_scanning.clear();
        self.confirm_delete = None;
        self.context_menu = None;
        self.scan_error = None;
        self.progress_snapshot = progress.snapshot();
        self.progress = Some(progress);
        self.cancel = Some(cancel);
        self.scan_rx = Some(rx);
    }

    /// Give the window back at once. The scan notices by itself soon after, which can take a
    /// while when the drive is slow to answer.
    pub fn cancel_scan(&mut self) {
        if !self.scanning {
            return;
        }
        self.abandon_scan();
        self.scanning = false;
        self.progress = None;
        self.pending_path = None;
        if self.tree.is_none() {
            self.scan_error = Some("Scan cancelled".into());
        }
        crate::logging::log_line("INFO", "scan cancelled");
    }

    /// Stop the running scan and ignore whatever it still delivers.
    fn abandon_scan(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.cancel();
        }
        // It may hold a finished scan already.
        if let Some(rx) = self.scan_rx.take() {
            drop_later(rx);
        }
    }

    pub fn apply_scan(&mut self, scan: Scan) {
        if scan.cancelled {
            // A cancelled scan never replaces visible results; an initial cancelled scan leaves
            // the empty state with a "Scan cancelled" message and a Rescan button.
            self.scanning = false;
            self.cancel = None;
            self.scan_rx = None;
            if self.tree.is_none() {
                self.scan_error = Some("Scan cancelled".into());
            }
            return;
        }
        // Set only when results replace the tree: `source` changes as soon as a scan starts, and
        // a cancelled one leaves the old tree on screen.
        self.tree_imported = matches!(self.source, ScanSource::CsvFile(_) | ScanSource::MftFile(_));
        let pending = self.pending_path.take();
        let root = scan.tree.root;
        self.scan_method = scan.method.as_str().to_string();
        self.scan_elapsed_ms = scan.elapsed.as_secs_f64() * 1000.0;
        self.scan_errors = scan.errors;
        self.scan_fallback = scan.fallback_reason;
        self.scan_error = None;
        self.scanning = false;
        self.needs_scan = false;
        self.cancel = None;
        self.scan_rx = None;
        self.start_source = None;
        self.context_menu = None;
        self.properties_node = None;
        self.confirm_delete = None;
        self.deleted.clear();
        self.forget_removed();
        self.multi = None;
        self.anchor = None;
        self.selected_group = false;
        self.generation = self.generation.wrapping_add(1);
        // The old map points into the old tree.
        self.clear_map();
        let tree = Arc::new(scan.tree);
        if let Some(old) = self.tree.replace(tree.clone()) {
            drop_later(old);
        }
        let root_node = tree.node(tree.root);
        crate::logging::log_line(
            "INFO",
            &format!(
                "scan done: source={} method={} time_ms={:.0} files={} folders={} size={} allocated={} errors={}",
                self.source.label(),
                self.scan_method,
                self.scan_elapsed_ms,
                root_node.files,
                root_node.dirs,
                root_node.size,
                root_node.allocated,
                self.scan_errors
            ),
        );

        self.ext_cache.clear();
        self.ext_rx = None;
        self.ext_pending = None;
        self.extensions.clear();
        self.expanded.clear();
        self.files_open.clear();
        self.expanded.insert(root);
        self.selected = root;
        self.cur_folder = root;
        self.cursor = None;
        self.hover_tile = None;
        self.hover_demo = false;
        self.sel_tile = None;
        self.search_open = false;
        self.search_results = None;
        self.search_pending = false;
        self.search_due = None;
        self.search_query.clear();
        self.search_rx = None;
        if let Some(c) = &self.search_cancel {
            c.cancel();
        }
        self.last_query = self.search.text.trim().to_string();
        self.view_mode = ViewMode::Tree;
        self.file_sort = FileSort::Size;
        self.file_sort_desc = true;
        self.all_files = Arc::default();
        self.file_rows.clear();
        self.file_ready = false;
        self.file_collecting = false;
        self.file_cancel.cancel();
        self.file_task = None;
        self.file_filter.clear();
        self.file_cursor = None;
        self.rebuild_rows();
        if let Some(path) = pending
            && let Some(id) = tree.find(&path)
        {
            self.reveal_node_sync(id);
        }
        self.schedule_extensions(self.cur_folder);
        self.map_dirty = true;
        self.rebuild_map_if_ready();
        self.check_compress_support();
        self.watch_soon();
        self.toast = Some((self.scan_summary(), self.now + 8.0));
        let gone = std::mem::take(&mut self.gone_while_scanning);
        self.check_gone(gone);
    }

    /// Poll background scan/extension/search work and timers. Returns true when another frame
    /// should run (changed visible state or active work).
    pub fn tick(&mut self, now: f64) -> bool {
        self.now = now;
        let mut changed = false;
        let mut want_frame = false;

        if let Some((_, until)) = &self.toast
            && now > *until
        {
            self.toast = None;
            changed = true;
        }

        if self.poll_install() {
            changed = true;
        }
        changed |= self.poll_compress();
        changed |= self.poll_jobs();
        changed |= self.poll_watch();
        changed |= self.poll_network();

        if let Some(f) = &mut self.flight {
            let start = *f.start.get_or_insert(now);
            if now - start >= FLY_SECS + GLOW_SECS {
                self.flight = None;
            }
            changed = true;
        }
        if let Some((_, _, since)) = &mut self.tip {
            let start = *since.get_or_insert(now);
            if !self.tip_shown && now - start >= TIP_SECS {
                self.tip_shown = true;
                changed = true;
            }
        }

        if let Some(a) = &mut self.anim {
            let start = *a.started.get_or_insert(now);
            if now - start >= ANIM_SECS {
                self.anim = None;
            }
            changed = true;
        }

        if self.scanning {
            want_frame = true;
            if let Some(p) = &self.progress {
                let snap = p.snapshot();
                if snap.files != self.progress_snapshot.files
                    || snap.dirs != self.progress_snapshot.dirs
                    || snap.bytes != self.progress_snapshot.bytes
                    || snap.errors != self.progress_snapshot.errors
                    || snap.io_bytes != self.progress_snapshot.io_bytes
                    || snap.total_io_bytes != self.progress_snapshot.total_io_bytes
                    || snap.done != self.progress_snapshot.done
                {
                    changed = true;
                }
                self.progress_snapshot = snap;
            }
            if let Some(rx) = self.scan_rx.take() {
                match rx.try_recv() {
                    Ok(Ok(scan)) => {
                        self.apply_scan(scan);
                        changed = true;
                    }
                    Ok(Err(e)) => {
                        crate::logging::log_line(
                            "ERROR",
                            &format!("scan failed: source={} error={e}", self.source.label()),
                        );
                        self.scanning = false;
                        self.scan_error = Some(e.to_string());
                        self.cancel = None;
                        changed = true;
                    }
                    Err(TryRecvError::Empty) => {
                        self.scan_rx = Some(rx);
                    }
                    Err(TryRecvError::Disconnected) => {
                        crate::logging::log_line("ERROR", "scan worker stopped unexpectedly");
                        self.scanning = false;
                        if self.scan_error.is_none() {
                            self.scan_error = Some("scan worker stopped".into());
                        }
                        changed = true;
                    }
                }
            }
            if self.scanning {
                want_frame = true;
            }
        }

        // Start screen: keep the capacity panel in sync with the editable path field.
        if self.tree.is_none() && !self.scanning {
            let raw = self
                .target_input
                .text
                .trim()
                .trim_matches('"')
                .trim()
                .to_string();
            if raw != self.last_input_path {
                self.last_input_path = raw.clone();
                self.start_source = None;
                self.source = ScanSource::Directory(PathBuf::from(&raw));
                self.drive_info = drives::local_disk_info(&raw);
                self.scan_error = None;
                changed = true;
            }
        }

        // Background CSV export result.
        if let Some(rx) = self.export_rx.take() {
            match rx.try_recv() {
                Ok(Ok(path)) => {
                    self.toast = Some((format!("Exported CSV: {}", path.display()), now + 3.5));
                    changed = true;
                }
                Ok(Err(e)) => {
                    self.toast = Some((format!("CSV export failed: {e}"), now + 4.5));
                    changed = true;
                }
                Err(TryRecvError::Empty) => {
                    self.export_rx = Some(rx);
                    want_frame = true;
                }
                Err(TryRecvError::Disconnected) => {
                    changed = true;
                }
            }
        }

        // Extension aggregation results.
        if let Some(rx) = self.ext_rx.take() {
            let mut keep = true;
            loop {
                match rx.try_recv() {
                    Ok((id, exts)) => {
                        self.ext_cache.insert(id, exts.clone());
                        if self.cur_folder == id {
                            self.extensions = exts;
                        }
                        if self.ext_pending == Some(id) {
                            self.ext_pending = None;
                        }
                        changed = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        keep = false;
                        self.ext_pending = None;
                        break;
                    }
                }
            }
            if keep {
                self.ext_rx = Some(rx);
            }
        }

        // File View list and treemap from their workers.
        if let Some(task) = &self.file_task {
            match task.poll() {
                Poll::Pending => {}
                Poll::Ready(list) => {
                    self.file_task = None;
                    if let Some(list) = list {
                        self.apply_file_list(list);
                    }
                    changed = true;
                }
                Poll::Lost => {
                    self.file_task = None;
                    self.file_collecting = false;
                    changed = true;
                }
            }
        }
        if let Some(task) = &self.map_task {
            match task.poll() {
                Poll::Pending => {}
                Poll::Ready(map) => {
                    self.map_task = None;
                    self.apply_map(map);
                    changed = true;
                }
                Poll::Lost => {
                    self.map_task = None;
                    changed = true;
                }
            }
        }

        // Search debounce + results (tree search) or File View filtering.
        let files_mode = self.view_mode == ViewMode::Files;
        let q = self.search.text.trim().to_string();
        if q != self.last_query {
            self.last_query = q.clone();
            self.search_results = None;
            if files_mode {
                self.search_open = false;
                self.search_pending = false;
                if let Some(c) = &self.search_cancel {
                    c.cancel();
                }
                self.search_due = Some(now + SEARCH_DEBOUNCE);
            } else if q.chars().count() < SEARCH_MIN_LEN {
                self.search_open = false;
                self.search_pending = false;
                self.search_due = None;
                if let Some(c) = &self.search_cancel {
                    c.cancel();
                }
            } else {
                self.search_open = true;
                self.search_pending = true;
                self.search_due = Some(now + SEARCH_DEBOUNCE);
            }
            changed = true;
        }
        if let Some(due) = self.search_due {
            if now >= due {
                self.search_due = None;
                let q = self.search.text.trim().to_string();
                if self.view_mode == ViewMode::Files {
                    self.refresh_files();
                    changed = true;
                } else if q.chars().count() >= SEARCH_MIN_LEN {
                    self.start_search_now(q);
                    changed = true;
                }
            } else {
                want_frame = true;
            }
        }
        if let Some(rx) = self.search_rx.take() {
            match rx.try_recv() {
                Ok((rq, res)) => {
                    if rq == self.search.text.trim() {
                        self.search_results = Some(res);
                        self.search_query = rq;
                        self.search_pending = false;
                        self.search_open = true;
                        changed = true;
                    }
                }
                Err(TryRecvError::Empty) => {
                    self.search_rx = Some(rx);
                }
                Err(TryRecvError::Disconnected) => {
                    self.search_pending = false;
                }
            }
        }

        // Check for Updates worker result.
        if let Some(rx) = self.update_rx.take() {
            match rx.try_recv() {
                Ok(res) => {
                    self.apply_update_result(res);
                    changed = true;
                }
                Err(TryRecvError::Empty) => {
                    self.update_rx = Some(rx);
                }
                Err(TryRecvError::Disconnected) => {
                    self.apply_update_result(Err(
                        "The update check stopped unexpectedly. Try again.".into(),
                    ));
                    changed = true;
                }
            }
        }

        // Treemap rebuild (size changes are also handled directly in on_layout).
        if self.map_dirty && !self.dragging_split {
            self.rebuild_map_if_ready();
        }
        changed || want_frame
    }

    pub fn search_submit(&mut self) {
        self.last_query = self.search.text.trim().to_string();
        self.search_due = None;
        if self.view_mode == ViewMode::Files {
            self.search_open = false;
            self.refresh_files();
            return;
        }
        let q = self.last_query.clone();
        if q.chars().count() >= SEARCH_MIN_LEN {
            self.start_search_now(q);
            self.search_open = true;
        }
    }

    fn start_search_now(&mut self, q: String) {
        if let Some(c) = &self.search_cancel {
            c.cancel();
        }
        let cancel = CancelToken::new();
        self.search_cancel = Some(cancel.clone());
        self.search_pending = true;
        self.search_query = q.clone();
        self.search_open = true;
        let Some(tree) = self.tree.clone() else {
            self.search_pending = false;
            return;
        };
        let opts = SearchOptions {
            limit: SEARCH_LIMIT,
            match_cap: 20_000,
            cancel: Some(cancel),
        };
        if self.headless_sync {
            let res = tree.search(tree.root, &q, &opts);
            self.search_results = Some(res);
            self.search_pending = false;
            self.search_query = q;
            return;
        }
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.search_rx = Some(rx);
        std::thread::spawn(move || {
            let res = tree.search(tree.root, &q, &opts);
            let _ = tx.send((q, res));
            if let Some(w) = waker {
                w();
            }
        });
    }

    /// Run a search synchronously and open the results popup (used by scenes).
    pub fn search_sync(&mut self, q: &str) {
        self.search.replace_text(q);
        self.last_query = q.to_string();
        self.search_due = None;
        if let Some(c) = &self.search_cancel {
            c.cancel();
        }
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let res = tree.search(
            tree.root,
            q,
            &SearchOptions {
                limit: SEARCH_LIMIT,
                match_cap: 20_000,
                cancel: None,
            },
        );
        self.search_results = Some(res);
        self.search_query = q.to_string();
        self.search_pending = false;
        self.search_open = !q.is_empty();
    }

    pub fn close_search(&mut self) {
        self.search_open = false;
        self.search_pending = false;
        if let Some(c) = &self.search_cancel {
            c.cancel();
        }
    }

    // ── flat File View ──────────────────────────────────────────────────────────────────

    /// Switch between the folder tree and the flat File View. Entering File View collects
    /// every file once (on a worker thread in the window) and applies the current filter.
    pub fn set_view_mode(&mut self, mode: ViewMode) {
        if self.view_mode != mode {
            self.multi = None;
        }
        if self.view_mode == mode {
            return;
        }
        self.view_mode = mode;
        self.context_menu = None;
        self.search_open = false;
        self.search_pending = false;
        self.search_due = None;
        if let Some(c) = &self.search_cancel {
            c.cancel();
        }
        match mode {
            ViewMode::Tree => {
                self.last_query = self.search.text.trim().to_string();
                self.file_cursor = None;
                self.sync_cursor();
            }
            ViewMode::Files => {
                // A list still being made is for an older filter or order.
                let stale = self.file_filter != self.search.text.trim();
                if !self.file_ready || self.file_task.is_some() || stale {
                    self.refresh_files();
                } else {
                    self.last_query = self.file_filter.clone();
                    self.sync_file_cursor();
                }
            }
        }
    }

    /// Work out the File View list for the current filter text and sort order. With millions of
    /// files that takes seconds, so the window does it on a worker and keeps showing the old list.
    fn refresh_files(&mut self) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let query = self.search.text.trim().to_string();
        self.last_query = query.clone();
        self.file_cancel.cancel();
        self.file_cancel = CancelToken::new();
        let cancel = self.file_cancel.clone();
        let all = self.file_ready.then(|| self.all_files.clone());
        let (key, desc) = (self.file_sort, self.file_sort_desc);
        let work = move || build_file_list(&tree, all, query, key, desc, &cancel);
        if self.headless_sync {
            if let Some(list) = work() {
                self.apply_file_list(list);
            }
            return;
        }
        self.file_collecting = true;
        self.file_task = Some(Task::spawn(self.waker.clone(), work));
    }

    fn apply_file_list(&mut self, list: FileList) {
        self.all_files = list.all;
        drop_later(std::mem::replace(&mut self.file_rows, list.rows));
        self.file_filter = list.filter;
        self.file_ready = true;
        self.file_collecting = false;
        if self.view_mode != ViewMode::Files {
            return;
        }
        if let (Some(multi), Some(tree)) = (&mut self.multi, &self.tree) {
            let needle = Needle::new(&self.file_filter);
            multi.retain(|&id| needle.matches(tree, id));
        }
        self.sync_file_cursor();
    }

    pub fn set_file_sort(&mut self, key: FileSort) {
        if self.file_sort == key {
            self.file_sort_desc = !self.file_sort_desc;
        } else {
            self.file_sort = key;
            self.file_sort_desc = key != FileSort::Name;
        }
        self.refresh_files();
    }

    pub fn sync_file_cursor(&mut self) {
        self.file_cursor = if self.selected_group {
            None
        } else {
            self.file_rows.iter().position(|&id| id == self.selected)
        };
    }

    pub fn select_file_row(&mut self, id: u32) {
        self.multi = None;
        self.anchor = Some((id, false));
        self.selected = id;
        self.selected_group = false;
        if let Some(tree) = &self.tree {
            let n = tree.node(id);
            if n.parent != NONE {
                self.cur_folder = n.parent;
            }
        }
        self.sel_tile = self.tile_for_node(id);
        self.sync_file_cursor();
        let folder = self.cur_folder;
        self.schedule_extensions(folder);
    }

    /// Single click on a flat File View row: highlight that file only.
    pub fn select_file_list(&mut self, id: u32, tx: &mut rune::Tx) {
        self.select_file_row(id);
        tx.scroll_into_view(format!("frow-{id}"));
    }

    fn move_file_cursor(&mut self, delta: i32, tx: &mut rune::Tx) -> bool {
        if self.file_rows.is_empty() {
            return false;
        }
        let pos = if self.selected_group {
            None
        } else {
            self.file_rows.iter().position(|&id| id == self.selected)
        };
        let next = match pos {
            Some(i) => {
                let n = i as i32 + delta;
                if n < 0 || n >= self.file_rows.len() as i32 {
                    return false;
                }
                n as usize
            }
            None if delta > 0 => 0,
            None => self.file_rows.len() - 1,
        };
        let id = self.file_rows[next];
        self.file_cursor = Some(next);
        self.select_file_row(id);
        tx.scroll_into_view(format!("frow-{id}"));
        true
    }

    // ── tree rows ───────────────────────────────────────────────────────────────────────

    pub fn rebuild_rows(&mut self) {
        let Some(tree) = self.tree.clone() else {
            self.rows.clear();
            self.cursor = None;
            return;
        };
        let mut rows = Vec::new();
        self.walk_rows(&tree, tree.root, 0, &mut rows);
        self.rows = rows;
        self.anim = None;
        // Never keep an entry selected (and deletable) once it is no longer on screen.
        if let Some(multi) = &mut self.multi
            && self.view_mode == ViewMode::Tree
        {
            let visible: HashSet<u32> = self
                .rows
                .iter()
                .filter(|r| r.kind != RowKind::FilesGroup)
                .map(|r| r.node)
                .collect();
            multi.retain(|id| visible.contains(id));
        }
        self.sync_cursor();
    }

    /// Open or close a folder (or its files group) with the unfold/fold animation.
    fn set_open(&mut self, id: u32, group: bool, open: bool) -> bool {
        let set = if group {
            &mut self.files_open
        } else {
            &mut self.expanded
        };
        let changed = if open {
            set.insert(id)
        } else {
            set.remove(&id)
        };
        if !changed {
            return false;
        }
        let old = self.rows.clone();
        self.rebuild_rows();
        if !open && self.selected_row_key().is_none() {
            let multi = self.multi.take();
            self.select_entry(id, group);
            self.multi = multi;
        }
        let same = |a: &Row, b: &Row| a.node == b.node && a.kind == b.kind;
        let at = old
            .iter()
            .zip(&self.rows)
            .take_while(|(a, b)| same(a, b))
            .count();
        let len = old.len().abs_diff(self.rows.len()).min(ANIM_MAX_ROWS);
        if len > 0 {
            let ghosts = if open {
                Vec::new()
            } else {
                old[at..at + len].to_vec()
            };
            self.anim = Some(RowAnim {
                at,
                len,
                ghosts,
                started: None,
            });
        }
        true
    }

    /// Rows to draw, including ones still folding away.
    pub fn display_len(&self) -> usize {
        self.rows.len() + self.anim.as_ref().map_or(0, |a| a.ghosts.len())
    }

    /// Row at display index `i` and its current height as a fraction of a full row.
    pub fn display_row(&self, i: usize) -> (Row, f32) {
        let Some(a) = &self.anim else {
            return (self.rows[i], 1.0);
        };
        let t = a.started.map_or(0.0, |start| {
            ((self.now - start) / ANIM_SECS).clamp(0.0, 1.0)
        });
        let eased = (1.0 - (1.0 - t).powi(3)) as f32;
        if a.ghosts.is_empty() {
            let inside = i >= a.at && i < a.at + a.len;
            (self.rows[i], if inside { eased } else { 1.0 })
        } else if i < a.at {
            (self.rows[i], 1.0)
        } else if i < a.at + a.ghosts.len() {
            (a.ghosts[i - a.at], 1.0 - eased)
        } else {
            (self.rows[i - a.ghosts.len()], 1.0)
        }
    }

    fn walk_rows(&self, tree: &Tree, id: u32, depth: u16, out: &mut Vec<Row>) {
        out.push(Row {
            kind: RowKind::Dir,
            node: id,
            depth,
        });
        if !self.expanded.contains(&id) {
            return;
        }
        // The loose-files group participates in the normal column sort alongside child
        // folders: its weight is the direct-only loose file stats (never subfolders).
        let loose = loose_file_stats(tree, id);
        let mut entries: Vec<(bool, u32)> = Vec::new(); // (is_files_group, node)
        if loose.files > 0 {
            entries.push((true, id));
        }
        for c in tree.children(id) {
            if tree.node(c).is_dir {
                entries.push((false, c));
            }
        }
        let desc = self.sort_desc;
        let key = self.sort_key;
        entries.sort_unstable_by(|&(ga, a), &(gb, b)| {
            let base = match (ga, gb) {
                (true, true) => Ordering::Equal,
                (false, false) => compare_nodes_for_sort(tree, a, b, key),
                (true, false) => compare_group_to_dir(tree, a, b, key),
                (false, true) => compare_group_to_dir(tree, b, a, key).reverse(),
            };
            let ord = if desc { base.reverse() } else { base };
            let tie = match (ga, gb) {
                (false, false) => tree.node(a).name.cmp(&tree.node(b).name),
                (true, true) => Ordering::Equal,
                (true, false) => loose_group_label(tree, a)
                    .as_str()
                    .cmp(tree.node(b).name.as_ref()),
                (false, true) => tree
                    .node(a)
                    .name
                    .as_ref()
                    .cmp(loose_group_label(tree, b).as_str()),
            };
            ord.then_with(|| tie).then_with(|| a.cmp(&b))
        });
        for (is_group, node) in entries {
            if is_group {
                out.push(Row {
                    kind: RowKind::FilesGroup,
                    node,
                    depth: depth + 1,
                });
                if self.files_open.contains(&node) {
                    for f in tree.children_sorted_by(
                        node,
                        self.sort_key,
                        self.sort_desc,
                        NodeFilter::Files,
                    ) {
                        out.push(Row {
                            kind: RowKind::File,
                            node: f,
                            depth: depth + 2,
                        });
                    }
                }
            } else {
                self.walk_rows(tree, node, depth + 1, out);
            }
        }
    }

    fn sync_cursor(&mut self) {
        self.cursor = self.rows.iter().position(|r| match r.kind {
            RowKind::Dir => !self.selected_group && r.node == self.selected,
            RowKind::File => r.node == self.selected,
            RowKind::FilesGroup => self.selected_group && r.node == self.selected,
        });
    }

    /// Whether row `r` is the currently highlighted entry (folders, loose-files groups and
    /// files all have their own highlight).
    pub fn is_row_selected(&self, r: &Row) -> bool {
        match r.kind {
            RowKind::Dir => !self.selected_group && self.selected == r.node,
            RowKind::File => self.selected == r.node,
            RowKind::FilesGroup => self.selected_group && self.selected == r.node,
        }
    }

    /// Highlight a tree entry without expanding/opening it (Explorer-like single click).
    fn select_entry(&mut self, id: u32, group: bool) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let node = tree.node(id);
        self.multi = None;
        self.anchor = Some((id, group));
        self.selected = id;
        self.selected_group = group;
        if node.is_dir {
            self.cur_folder = id;
        } else if node.parent != NONE {
            self.cur_folder = node.parent;
        }
        self.rebuild_rows();
        self.sel_tile = self.tile_for_node(id);
        let folder = self.cur_folder;
        self.schedule_extensions(folder);
    }

    /// Single click / keyboard highlight on a folder row: highlight only, no expansion.
    pub fn select_node(&mut self, id: u32, tx: &mut rune::Tx) {
        self.select_entry(id, false);
        if let Some(key) = self.selected_row_key() {
            tx.scroll_into_view(key);
        }
    }

    /// Single click on an inline file row: highlight only, no opening.
    pub fn select_file(&mut self, id: u32, tx: &mut rune::Tx) {
        self.select_entry(id, false);
        if let Some(key) = self.selected_row_key() {
            tx.scroll_into_view(key);
        }
    }

    /// Whether row `r` is drawn highlighted (`is_row_selected` is the keyboard focus).
    pub fn is_row_highlighted(&self, r: &Row) -> bool {
        match &self.multi {
            Some(multi) => r.kind != RowKind::FilesGroup && multi.contains(&r.node),
            None => self.is_row_selected(r),
        }
    }

    pub fn is_file_highlighted(&self, id: u32) -> bool {
        match &self.multi {
            Some(multi) => multi.contains(&id),
            None => self.selected == id && !self.selected_group,
        }
    }

    fn current_selection(&self) -> HashSet<u32> {
        match &self.multi {
            Some(multi) => multi.clone(),
            None => {
                let root = self.tree.as_ref().map(|t| t.root);
                (!self.selected_group && Some(self.selected) != root)
                    .then_some(self.selected)
                    .into_iter()
                    .collect()
            }
        }
    }

    /// Selectable entries between `a` and `b` in the visible list, inclusive. `None` when
    /// either end is no longer visible.
    fn range(&self, a: (u32, bool), b: (u32, bool)) -> Option<Vec<u32>> {
        let root = self.tree.as_ref()?.root;
        if self.view_mode == ViewMode::Files {
            let pos = |id| self.file_rows.iter().position(|&x| x == id);
            let (i, j) = (pos(a.0)?, pos(b.0)?);
            return Some(self.file_rows[i.min(j)..=i.max(j)].to_vec());
        }
        let pos = |(id, group): (u32, bool)| {
            self.rows
                .iter()
                .position(|r| r.node == id && (r.kind == RowKind::FilesGroup) == group)
        };
        let (i, j) = (pos(a)?, pos(b)?);
        Some(
            self.rows[i.min(j)..=i.max(j)]
                .iter()
                .filter(|r| r.kind != RowKind::FilesGroup && r.node != root)
                .map(|r| r.node)
                .collect(),
        )
    }

    fn focus_entry(&mut self, id: u32, group: bool) {
        if self.view_mode == ViewMode::Files {
            self.select_file_row(id);
        } else {
            self.select_entry(id, group);
        }
    }

    /// Ctrl-click (`toggle`), Shift-click (`range`) or both, like a file manager.
    pub fn click_select(&mut self, id: u32, group: bool, toggle: bool, range: bool) {
        let mut set = if toggle {
            self.current_selection()
        } else {
            HashSet::new()
        };
        let anchor = self.anchor.unwrap_or((self.selected, self.selected_group));
        if range {
            let Some(ids) = self.range(anchor, (id, group)) else {
                self.focus_entry(id, group);
                return;
            };
            set.extend(ids);
            self.focus_entry(id, group);
            self.anchor = Some(anchor);
        } else {
            let root = self.tree.as_ref().map(|t| t.root);
            if group || Some(id) == root {
                return;
            }
            if !set.remove(&id) {
                set.insert(id);
            }
            self.focus_entry(id, group);
        }
        self.multi = Some(set);
    }

    /// Shift+Up/Down: move the cursor and stretch the selection from the anchor.
    pub fn extend_selection(&mut self, delta: i32, tx: &mut rune::Tx) -> bool {
        let anchor = self.anchor.unwrap_or((self.selected, self.selected_group));
        if !self.move_cursor(delta, tx) {
            return false;
        }
        if let Some(ids) = self.range(anchor, (self.selected, self.selected_group)) {
            self.anchor = Some(anchor);
            self.multi = Some(ids.into_iter().collect());
        }
        true
    }

    /// The multi-selection without entries already covered by a selected parent folder.
    pub fn selection_roots(&self) -> Vec<u32> {
        let (Some(tree), Some(multi)) = (&self.tree, &self.multi) else {
            return Vec::new();
        };
        let mut ids: Vec<u32> = multi
            .iter()
            .copied()
            .filter(|&id| id != tree.root && !tree.ancestors(id).iter().any(|a| multi.contains(a)))
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Single click on a loose-files group row: highlight only, no expansion.
    pub fn select_group(&mut self, id: u32, tx: &mut rune::Tx) {
        self.select_entry(id, true);
        if let Some(key) = self.selected_row_key() {
            tx.scroll_into_view(key);
        }
    }

    /// Expand/reveal a node (from treemap, search hit, crumb or rescan), scroll to it.
    pub fn reveal_node(&mut self, id: u32, tx: &mut rune::Tx) {
        self.reveal_node_inner(id);
        if let Some(key) = self.selected_row_key() {
            tx.scroll_into_view(key);
        }
    }

    pub fn reveal_node_sync(&mut self, id: u32) {
        self.reveal_node_inner(id);
    }

    fn reveal_node_inner(&mut self, id: u32) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        self.view_mode = ViewMode::Tree;
        self.file_cursor = None;
        let node = tree.node(id);
        if id != tree.root {
            for a in tree.ancestors(id) {
                if tree.node(a).is_dir {
                    self.expanded.insert(a);
                }
            }
            if !node.is_dir {
                let parent = node.parent;
                if parent != NONE {
                    self.expanded.insert(parent);
                    self.files_open.insert(parent);
                }
            }
        }
        if node.is_dir {
            self.expanded.insert(id);
            self.cur_folder = id;
        } else if node.parent != NONE {
            self.cur_folder = node.parent;
        }
        self.multi = None;
        self.anchor = Some((id, false));
        self.selected = id;
        self.selected_group = false;
        self.rebuild_rows();
        self.sel_tile = self.tile_for_node(id);
        let folder = self.cur_folder;
        self.schedule_extensions(folder);
    }

    pub fn toggle_dir(&mut self, id: u32) {
        if let Some(tree) = &self.tree
            && !tree.node(id).is_dir
        {
            return;
        }
        let open = !self.expanded.contains(&id);
        self.set_open(id, false, open);
    }

    pub fn toggle_files(&mut self, id: u32) {
        let open = !self.files_open.contains(&id);
        self.set_open(id, true, open);
    }

    pub fn set_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort_key = key;
            self.sort_desc = key != SortKey::Name;
        }
        self.rebuild_rows();
    }

    pub fn selected_row_key(&self) -> Option<String> {
        self.rows
            .iter()
            .find(|r| self.is_row_selected(r))
            .map(row_key)
    }

    pub fn cursor_row(&self) -> Option<Row> {
        self.cursor.and_then(|i| self.rows.get(i).copied())
    }

    fn apply_row_selection(&mut self, r: Row) {
        self.multi = None;
        self.anchor = Some((r.node, r.kind == RowKind::FilesGroup));
        self.selected = r.node;
        self.selected_group = r.kind == RowKind::FilesGroup;
        self.sel_tile = self.tile_for_node(r.node);
        let folder = self.cur_folder;
        match r.kind {
            RowKind::Dir => {
                self.cur_folder = r.node;
            }
            RowKind::File | RowKind::FilesGroup => {
                if let Some(tree) = &self.tree {
                    let parent = tree.node(r.node).parent;
                    if r.kind == RowKind::File && parent != NONE {
                        self.cur_folder = parent;
                    } else if r.kind == RowKind::FilesGroup {
                        self.cur_folder = r.node;
                    }
                }
            }
        }
        if self.cur_folder != folder {
            let folder = self.cur_folder;
            self.schedule_extensions(folder);
        }
    }

    /// Move the keyboard cursor to the next/previous row (folders, groups and files).
    pub fn move_cursor(&mut self, delta: i32, tx: &mut rune::Tx) -> bool {
        if self.view_mode == ViewMode::Files {
            return self.move_file_cursor(delta, tx);
        }
        if self.rows.is_empty() {
            return false;
        }
        let mut i = self
            .cursor
            .or_else(|| self.rows.iter().position(|r| self.is_row_selected(r)))
            .unwrap_or(0) as i32;
        let max = self.rows.len() as i32 - 1;
        loop {
            let next = i + delta;
            if next < 0 || next > max {
                return false;
            }
            i = next;
            break;
        }
        let r = self.rows[i as usize];
        self.cursor = Some(i as usize);
        self.apply_row_selection(r);
        tx.scroll_into_view(row_key(&r));
        true
    }

    pub fn go_up(&mut self, tx: &mut rune::Tx) -> bool {
        if self.view_mode == ViewMode::Files {
            self.set_view_mode(ViewMode::Tree);
            if let Some(key) = self.selected_row_key() {
                tx.scroll_into_view(key);
            }
            return true;
        }
        let Some(tree) = self.tree.clone() else {
            return false;
        };
        let node = tree.node(self.cur_folder);
        if node.parent == NONE || self.cur_folder == tree.root {
            return false;
        }
        let parent = node.parent;
        self.reveal_node(parent, tx);
        true
    }

    /// Left arrow: tree navigation like Explorer. Collapse the highlighted folder/files group
    /// first; if already collapsed (or a file is highlighted), highlight its parent folder
    /// row; another Left collapses that folder, and so on.
    pub fn navigate_left(&mut self, tx: &mut rune::Tx) -> bool {
        if self.view_mode == ViewMode::Files {
            self.set_view_mode(ViewMode::Tree);
            if let Some(key) = self.selected_row_key() {
                tx.scroll_into_view(key);
            }
            return true;
        }
        if self.selected_group {
            self.multi = None;
            if self.set_open(self.selected, true, false) {
                if let Some(key) = self.selected_row_key() {
                    tx.scroll_into_view(key);
                }
                return true;
            }
            // The loose-files group is collapsed: highlight the folder row itself.
            self.selected_group = false;
            self.rebuild_rows();
            if let Some(key) = self.selected_row_key() {
                tx.scroll_into_view(key);
            }
            return true;
        }
        let Some(tree) = self.tree.clone() else {
            return false;
        };
        self.multi = None;
        self.anchor = None;
        let sel = self.selected;
        let node = tree.node(sel);
        if node.is_dir {
            // Expanded highlighted folder: collapse it and stay on it.
            if self.set_open(sel, false, false) {
                if let Some(key) = self.selected_row_key() {
                    tx.scroll_into_view(key);
                }
                return true;
            }
            // Collapsed highlighted folder: highlight its parent folder row (if any).
            if node.parent == NONE {
                return false;
            }
            let parent = node.parent;
            self.selected = parent;
            self.selected_group = false;
            self.cur_folder = parent;
            self.rebuild_rows();
            self.sel_tile = self.tile_for_node(parent);
            let folder = self.cur_folder;
            self.schedule_extensions(folder);
            if let Some(key) = self.selected_row_key() {
                tx.scroll_into_view(key);
            }
            return true;
        }
        // Highlighted inline file: its loose-files group is its container, so Left treats
        // the group like a folder and highlights the group row first. Another Left collapses
        // the group, and the next Left highlights the parent folder row.
        let parent = node.parent;
        if parent == NONE {
            return false;
        }
        self.selected = parent;
        self.selected_group = self.files_open.contains(&parent);
        self.cur_folder = parent;
        self.rebuild_rows();
        self.sel_tile = self.tile_for_node(parent);
        let folder = self.cur_folder;
        self.schedule_extensions(folder);
        if let Some(key) = self.selected_row_key() {
            tx.scroll_into_view(key);
        }
        true
    }

    /// Right arrow: expand the highlighted folder (or loose-files group); if already open, move
    /// into its first child. Mirrors Left/Backspace leaving the folder.
    pub fn expand_selected(&mut self, tx: &mut rune::Tx) -> bool {
        if self.view_mode == ViewMode::Files {
            let Some(tree) = &self.tree else {
                return false;
            };
            let id = self.selected;
            if id == tree.root || tree.node(id).is_dir || self.selected_group {
                return false;
            }
            self.reveal_node(id, tx);
            return true;
        }
        let Some(r) = self.cursor_row() else {
            return false;
        };
        let idx = self.cursor.unwrap_or(0);
        match r.kind {
            RowKind::Dir => {
                if !self.expanded.contains(&r.node) {
                    self.set_open(r.node, false, true)
                } else if let Some(next) = self
                    .rows
                    .iter()
                    .skip(idx + 1)
                    .find(|x| x.depth > r.depth)
                    .copied()
                {
                    let ni = self
                        .rows
                        .iter()
                        .position(|x| row_key(x) == row_key(&next))
                        .unwrap_or(idx + 1);
                    self.cursor = Some(ni);
                    self.apply_row_selection(next);
                    tx.scroll_into_view(row_key(&next));
                    true
                } else {
                    false
                }
            }
            RowKind::FilesGroup => {
                if !self.files_open.contains(&r.node) {
                    self.set_open(r.node, true, true)
                } else if let Some(next) = self
                    .rows
                    .get(idx + 1)
                    .copied()
                    .filter(|x| x.kind == RowKind::File)
                {
                    self.cursor = Some(idx + 1);
                    self.apply_row_selection(next);
                    tx.scroll_into_view(row_key(&next));
                    true
                } else {
                    false
                }
            }
            RowKind::File => false,
        }
    }

    pub fn activate_cursor(&mut self, tx: &mut rune::Tx) -> bool {
        if self.view_mode == ViewMode::Files {
            let Some(tree) = &self.tree else {
                return false;
            };
            let id = self.selected;
            if id == tree.root || tree.node(id).is_dir || self.selected_group {
                return false;
            }
            self.open_node(id);
            return true;
        }
        let Some(r) = self.cursor_row() else {
            return false;
        };
        match r.kind {
            RowKind::Dir | RowKind::File => {
                self.select_entry(r.node, false);
                if let Some(key) = self.selected_row_key() {
                    tx.scroll_into_view(key);
                }
                self.open_node(r.node);
                true
            }
            RowKind::FilesGroup => {
                self.select_entry(r.node, true);
                self.toggle_files(r.node);
                true
            }
        }
    }

    // ── context menu, properties and clipboard ───────────────────────────────────────────

    pub fn open_context_menu(&mut self, node: u32, x: f32, y: f32) {
        self.context_menu = Some(ContextMenu {
            node,
            x,
            y,
            group: false,
        });
        self.picker_open = false;
    }

    /// Right-click on a row: select it like a left click does, unless it is part of the current
    /// selection, and open the menu.
    pub fn context_press(&mut self, id: u32, group: bool, x: f32, y: f32) {
        let in_selection = !group && self.multi.as_ref().is_some_and(|m| m.contains(&id));
        if !in_selection {
            if self.view_mode == ViewMode::Files {
                self.select_file_row(id);
            } else {
                self.select_entry(id, group);
            }
        }
        if group {
            self.open_group_menu(id, x, y);
        } else {
            self.open_context_menu(id, x, y);
        }
    }

    /// The menu for a `[N Files]` row. `node` is the containing folder, so the menu leaves out
    /// everything that would act on the folder's whole contents.
    pub fn open_group_menu(&mut self, folder: u32, x: f32, y: f32) {
        self.open_context_menu(folder, x, y);
        if let Some(menu) = &mut self.context_menu {
            menu.group = true;
        }
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    pub fn close_properties(&mut self) {
        self.properties_node = None;
    }

    pub fn context_target_path(&self, node: u32) -> Option<String> {
        self.tree.as_ref().map(|t| t.path(node))
    }

    pub fn context_open(&mut self, node: u32) {
        self.context_menu = None;
        self.open_node(node);
    }

    /// Open a folder in the file manager or a file with its default app (double-click, Enter
    /// and the context menu).
    pub fn open_node(&mut self, node: u32) {
        let Some(tree) = &self.tree else {
            return;
        };
        let path = tree.path(node);
        let is_dir = tree.node(node).is_dir;
        // An imported CSV or MFT file can name any path at all, so never launch from one.
        let imported = self.tree_imported;
        let problem = if self.is_deleted(node) {
            Some("Already deleted — press Scan to refresh".to_string())
        } else if !std::path::Path::new(&path).exists() {
            Some(format!("Not found on disk: {path}"))
        } else if imported {
            crate::actions::reveal_entry(&path);
            Some("Imported scan: showing the location instead of opening".to_string())
        } else if !crate::actions::open_entry(&path, is_dir) {
            Some(format!("Could not open {path}"))
        } else {
            None
        };
        if let Some(message) = problem {
            self.toast = Some((message, self.now + 3.5));
        }
    }

    pub fn context_reveal(&mut self, node: u32) {
        self.context_menu = None;
        let Some(path) = self.context_target_path(node) else {
            return;
        };
        // On a worker, because a server may take long to answer.
        let work = move || {
            let path = std::path::Path::new(&path);
            if std::fs::symlink_metadata(path).is_ok() {
                return Location::Entry(path.to_string_lossy().into_owned());
            }
            // Explorer answers a path that is gone with the Documents folder.
            path.ancestors()
                .skip(1)
                .find(|p| p.is_dir())
                .map_or(Location::Gone, |p| {
                    Location::Folder(p.to_string_lossy().into_owned())
                })
        };
        if self.headless_sync {
            self.show_location(work());
        } else {
            self.location_task = Some(Task::spawn(self.waker.clone(), work));
        }
    }

    fn show_location(&mut self, location: Location) {
        let shown = match &location {
            Location::Entry(path) => crate::actions::reveal_entry(path),
            Location::Folder(path) => crate::actions::open_entry(path, true),
            Location::Gone => false,
        };
        if !shown {
            self.toast = Some(("Could not find this location".into(), self.now + 3.5));
        }
    }

    /// Copy or Cut from the context menu. On a multi-selected row it takes the whole
    /// selection, like Delete does.
    pub fn context_clipboard(&mut self, node: u32, cut: bool, tx: &mut rune::Tx) {
        self.context_menu = None;
        let ids = if self.multi.as_ref().is_some_and(|m| m.contains(&node)) {
            self.selection_roots()
        } else {
            vec![node]
        };
        let Some(tree) = &self.tree else {
            return;
        };
        if cut && ids.contains(&tree.root) {
            self.toast = Some(("Cannot cut the scan root".into(), self.now + 2.5));
            return;
        }
        let paths: Vec<PathBuf> = ids
            .into_iter()
            .filter(|&id| !node_deleted(tree, &self.deleted, id))
            .map(|id| PathBuf::from(tree.path(id)))
            .filter(|p| p.exists())
            .collect();
        let message = if paths.is_empty() {
            "Nothing to copy: not found on disk".to_string()
        } else if !crate::clipboard::put_files(&paths, cut, tx) {
            "Could not write to the clipboard".to_string()
        } else {
            let verb = if cut { "Cut" } else { "Copied" };
            match paths.as_slice() {
                [one] => format!("{verb}: {}", one.display()),
                many => format!("{verb} {} items", many.len()),
            }
        };
        self.toast = Some((message, self.now + 2.5));
    }

    pub fn context_copy_path(&mut self, node: u32, tx: &mut rune::Tx) {
        self.context_menu = None;
        if let Some(path) = self.context_target_path(node) {
            tx.copy(path);
            self.toast = Some(("Path copied to clipboard".into(), self.now + 2.5));
        }
    }

    pub fn context_copy_name(&mut self, node: u32, tx: &mut rune::Tx) {
        self.context_menu = None;
        if let Some(tree) = &self.tree {
            let name = tree.node(node).name.to_string();
            tx.copy(name);
            self.toast = Some(("Name copied to clipboard".into(), self.now + 2.5));
        }
    }

    pub fn context_properties(&mut self, node: u32) {
        self.context_menu = None;
        self.properties_node = Some(node);
    }

    pub fn properties_info(&self, node_id: u32) -> Option<PropertiesInfo> {
        let tree = self.tree.as_ref()?;
        let n = tree.node(node_id);
        Some(PropertiesInfo {
            name: n.name.to_string(),
            path: tree.path(node_id),
            is_dir: n.is_dir,
            size: n.size,
            allocated: n.allocated,
            files: n.files,
            folders: n.dirs,
            items: n.files + n.dirs + u64::from(n.is_dir),
            modified: fmt_time(n.modified_unix()),
            attr: {
                let mut a = String::new();
                if n.is_dir {
                    a.push('D');
                } else {
                    a.push('A');
                }
                if node_hidden(n) {
                    a.push('H');
                }
                a
            },
        })
    }

    // ── delete confirmation (Delete / Shift+Delete) ─────────────────────────────────────

    /// Ask for confirmation before deleting the highlighted folder/file. Delete moves to the
    /// recycle bin/trash; Shift+Delete deletes permanently. The dialog cites the full path.
    pub fn request_delete(&mut self, permanent: bool) -> bool {
        if self.multi.is_some() {
            return self.request_delete_selection(permanent);
        }
        if self.selected_group {
            return false;
        }
        self.request_delete_node(self.selected, permanent)
    }

    /// One confirmation covering every entry of the multi-selection.
    pub fn request_delete_selection(&mut self, permanent: bool) -> bool {
        let mut ids = self.selection_roots();
        ids.retain(|&id| !self.is_deleted(id));
        let Some((&first, rest)) = ids.split_first() else {
            return false;
        };
        if !self.request_delete_node(first, permanent) {
            return false;
        }
        let Some(tree) = &self.tree else {
            return false;
        };
        let more = rest
            .iter()
            .map(|&node| DeleteItem {
                node,
                path: tree.path(node),
                is_dir: tree.node(node).is_dir,
            })
            .filter(|item| !item.path.is_empty())
            .collect();
        if let Some(c) = &mut self.confirm_delete {
            c.more = more;
            if c.more.iter().any(|i| network::is_network(&i.path)) && !c.network {
                c.network = true;
                c.permanent = true;
                c.allowed = None;
            }
        }
        self.check_delete();
        true
    }

    /// Ask for confirmation before deleting a specific node (tree selection, File View
    /// selection, or the node a context menu was opened for).
    pub fn request_delete_node(&mut self, node: u32, permanent: bool) -> bool {
        let Some(tree) = self.tree.clone() else {
            return false;
        };
        // Both are drawn over the confirmation, so Enter would confirm something unseen.
        if self.scanning || self.update_dialog_open || self.confirm_close {
            return false;
        }
        if node == tree.root {
            self.toast = Some(("Cannot delete the scan root".into(), self.now + 2.5));
            return false;
        }
        if node_deleted(&tree, &self.deleted, node) {
            self.toast = Some((
                "Already deleted — press Scan to refresh".into(),
                self.now + 2.5,
            ));
            return false;
        }
        let n = tree.node(node);
        let path = tree.path(node);
        if path.is_empty() {
            return false;
        }
        self.context_menu = None;
        self.properties_node = None;
        let network = network::is_network(&path);
        self.confirm_delete = Some(DeleteConfirm {
            more: Vec::new(),
            network,
            allowed: (!network).then_some(true),
            node,
            name: n.name.to_string(),
            path,
            is_dir: n.is_dir,
            permanent: permanent || network,
        });
        self.check_delete();
        true
    }

    pub fn close_delete_confirm(&mut self) {
        self.confirm_delete = None;
    }

    /// True when `node` or any of its ancestors has been marked deleted since the last scan.
    pub fn is_deleted(&self, node: u32) -> bool {
        match &self.tree {
            Some(tree) => node_deleted(tree, &self.deleted, node),
            None => false,
        }
    }

    /// Redraw the cached treemap raster with a red outline around marked-deleted entries without
    /// re-laying out or rescanning.
    pub fn refresh_map_marks(&mut self) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        if self.map_task.is_some() || !self.show_map {
            // The map being drawn does not know about the change yet.
            self.map_dirty = true;
            return;
        }
        if self.tiles.is_empty() || !self.map_layout_matches() {
            return;
        }
        let raster = treemap::rasterize_marked(
            &tree,
            &self.tiles,
            self.map_w as f64,
            self.map_h as f64,
            RASTER_SCALE,
            &|node| node_deleted(&tree, &self.deleted, node),
        );
        let pixels = Pixels::new();
        pixels.set(raster.width_px, raster.height_px, raster.rgba);
        self.base = Some(pixels);
    }

    // ── treemap ─────────────────────────────────────────────────────────────────────────

    pub fn set_basis(&mut self, basis: Basis) {
        if self.basis != basis {
            self.basis = basis;
            self.map_dirty = true;
            self.rebuild_map_if_ready();
        }
    }

    pub fn set_depth(&mut self, depth: DepthMode) {
        if self.depth != depth {
            self.depth = depth;
            self.map_dirty = true;
            self.rebuild_map_if_ready();
        }
    }

    pub fn map_layout_matches(&self) -> bool {
        (self.map_w - self.map_layout_w).abs() <= 0.5
            && (self.map_h - self.map_layout_h).abs() <= 0.5
    }

    pub fn resize_map(&mut self, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        if (self.map_w - w).abs() > 0.5 || (self.map_h - h).abs() > 0.5 {
            self.map_w = w;
            self.map_h = h;
            self.map_dirty = true;
            if !self.dragging_split {
                self.rebuild_map_if_ready();
            }
        }
    }

    pub fn finish_split_drag(&mut self) {
        self.dragging_split = false;
        if self.map_dirty {
            self.rebuild_map_if_ready();
        }
    }

    pub fn rebuild_map_if_ready(&mut self) {
        let visible = self.show_map && self.map_w > 4.0 && self.map_h > 4.0;
        // One map at a time: a change meanwhile leaves it dirty, and `tick` draws it again.
        if self.tree.is_some() && visible && self.map_dirty && self.map_task.is_none() {
            self.rebuild_map();
        }
    }

    /// Forget the treemap of a scan that is going away.
    fn clear_map(&mut self) {
        self.map_task = None;
        self.base = None;
        self.tiles.clear();
        self.tile_of_node = Vec::new();
        self.labels.clear();
        self.hover_tile = None;
        self.sel_tile = None;
        self.map_layout_w = 0.0;
        self.map_layout_h = 0.0;
        self.map_dirty = true;
    }

    /// Whether a new treemap is being drawn.
    pub fn map_busy(&self) -> bool {
        self.map_task.is_some()
    }

    fn rebuild_map(&mut self) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        self.map_dirty = false;
        let (w, h, basis, depth) = (self.map_w, self.map_h, self.basis, self.depth);
        let (deleted, lost) = (self.deleted.clone(), self.lost.clone());
        let work = move || build_map(&tree, w, h, basis, depth, &deleted, &lost);
        if self.headless_sync {
            self.apply_map(work());
        } else {
            self.map_task = Some(Task::spawn(self.waker.clone(), work));
        }
    }

    fn apply_map(&mut self, map: MapView) {
        let pixels = Pixels::new();
        pixels.set(map.raster.width_px, map.raster.height_px, map.raster.rgba);
        self.tiles = map.tiles;
        self.tile_of_node = map.tile_of_node;
        self.labels = map.labels;
        self.base = Some(pixels);
        self.map_layout_w = map.w;
        self.map_layout_h = map.h;
        self.map_layout_ms = map.layout_ms;
        self.map_raster_ms = map.raster_ms;
        self.hover_tile = None;
        self.sel_tile = self.tile_for_node(self.selected);
        if self.hover_demo {
            self.apply_demo_hover();
        }
    }

    /// Pick the largest file tile as hovered (used by the headless `hover` scene).
    pub fn set_demo_hover(&mut self) {
        self.hover_demo = true;
        self.apply_demo_hover();
    }

    fn apply_demo_hover(&mut self) {
        let Some(tree) = &self.tree else {
            return;
        };
        let best = self
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| !tree.node(t.node).is_dir)
            .max_by(|a, b| (a.1.rect.w * a.1.rect.h).total_cmp(&(b.1.rect.w * b.1.rect.h)))
            .map(|(i, t)| (i, t.rect));
        if let Some((i, r)) = best {
            self.hover_tile = Some(i);
            self.hover_pos = ((r.x + r.w * 0.5) as f32, (r.y + r.h * 0.5) as f32);
        }
    }

    pub fn tile_for_node(&self, node: u32) -> Option<usize> {
        let tree = self.tree.as_ref()?;
        if self.tile_of_node.len() != tree.nodes.len() {
            return None;
        }
        let mut cur = node;
        for _ in 0..256 {
            let idx = self.tile_of_node.get(cur as usize).copied().unwrap_or(NONE);
            if idx != NONE {
                return Some(idx as usize);
            }
            if cur == tree.root {
                return None;
            }
            let parent = tree.node(cur).parent;
            if parent == NONE {
                return None;
            }
            cur = parent;
        }
        None
    }

    // ── extensions ──────────────────────────────────────────────────────────────────────

    fn schedule_extensions(&mut self, folder: u32) {
        if let Some(cached) = self.ext_cache.get(&folder) {
            self.extensions = cached.clone();
            self.ext_pending = None;
            self.ext_rx = None;
            return;
        }
        let Some(tree) = self.tree.clone() else {
            self.extensions.clear();
            return;
        };
        if self.headless_sync {
            let exts = tree.extensions(folder);
            self.ext_cache.insert(folder, exts.clone());
            self.extensions = exts;
            self.ext_pending = None;
            return;
        }
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.ext_rx = Some(rx);
        self.ext_pending = Some(folder);
        self.extensions.clear();
        std::thread::spawn(move || {
            let exts = tree.extensions(folder);
            let _ = tx.send((folder, exts));
            if let Some(w) = waker {
                w();
            }
        });
    }

    // ── CSV export ───────────────────────────────────────────────────────────────────────

    pub fn suggested_csv_name(&self) -> String {
        let base = match &self.source {
            ScanSource::Directory(p) | ScanSource::MftFile(p) | ScanSource::CsvFile(p) => p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "scan".to_string()),
            ScanSource::Multiple(v) => format!("{}folders", v.len()),
        };
        let clean: String = base
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("{}.csv", clean.trim_matches('_'))
    }

    /// Export the current scan tree to CSV (synchronously in headless runs, on a worker thread
    /// in the window with a footer notice when done).
    pub fn export_csv_to(&mut self, path: PathBuf) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let mut path = path;
        if path.extension().is_none() {
            path.set_extension("csv");
        }
        if self.headless_sync {
            match saffron_engine::csv::export_csv(&tree, &path) {
                Ok(()) => {
                    self.toast =
                        Some((format!("Exported CSV: {}", path.display()), self.now + 3.5));
                }
                Err(e) => {
                    self.toast = Some((format!("CSV export failed: {e}"), self.now + 4.5));
                }
            }
            return;
        }
        let waker = self.waker.clone();
        let (tx, rx) = mpsc::channel();
        self.export_rx = Some(rx);
        self.toast = Some(("Exporting CSV…".into(), self.now + 30.0));
        let out = path.clone();
        std::thread::spawn(move || {
            let res = saffron_engine::csv::export_csv(&tree, &out)
                .map(|_| out.clone())
                .map_err(|e| e.to_string());
            let _ = tx.send(res);
            if let Some(w) = waker {
                w();
            }
        });
    }

    /// How the scan went, shown for a while after it ends.
    fn scan_summary(&self) -> String {
        let Some(tree) = &self.tree else {
            return String::new();
        };
        let mut parts = vec![format!(
            "{} files in {:.1} s",
            fmt_thousands(tree.node(tree.root).files),
            self.scan_elapsed_ms / 1000.0
        )];
        if self.scan_errors > 0 {
            parts.push(format!(
                "{} could not be read",
                fmt_thousands(self.scan_errors)
            ));
        }
        parts.join("  ·  ")
    }
}

/// Lay out and draw the treemap.
#[allow(clippy::too_many_arguments)]
fn build_map(
    tree: &Tree,
    w: f32,
    h: f32,
    basis: Basis,
    depth: DepthMode,
    deleted: &HashSet<u32>,
    lost: &HashMap<u32, (u64, u64)>,
) -> MapView {
    let opts = LayoutOptions {
        allocated: basis == Basis::Allocated,
        max_depth: depth.max_depth(),
        min_size: 0.6,
        padding: 1.5,
        cap: 200_000,
    };
    let (fw, fh) = (f64::from(w), f64::from(h));
    let t0 = Instant::now();
    let tiles = treemap::layout_with(tree, tree.root, fw, fh, &opts, lost);
    let layout_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let raster = treemap::rasterize_marked(tree, &tiles, fw, fh, RASTER_SCALE, &|node| {
        node_deleted(tree, deleted, node)
    });
    let raster_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let mut tile_of_node = vec![NONE; tree.nodes.len()];
    for (i, t) in tiles.iter().enumerate() {
        tile_of_node[t.node as usize] = i as u32;
    }
    MapView {
        w,
        h,
        labels: build_labels(tree, &tiles, basis),
        tiles,
        tile_of_node,
        raster,
        layout_ms,
        raster_ms,
    }
}

/// File View filter text, matched without regard to case against names and folders.
struct Needle(String);

impl Needle {
    fn new(query: &str) -> Self {
        Needle(query.to_lowercase())
    }

    fn found_in(&self, text: &str) -> bool {
        if self.0.is_ascii() {
            contains_ascii_ci(text.as_bytes(), self.0.as_bytes())
        } else {
            text.to_lowercase().contains(&self.0)
        }
    }

    fn matches(&self, tree: &Tree, id: u32) -> bool {
        let n = tree.node(id);
        self.0.is_empty()
            || self.found_in(&n.name)
            || (n.parent != NONE && self.found_in(&tree.path(n.parent)))
    }
}

/// `None` when cancelled because a newer list is wanted.
fn build_file_list(
    tree: &Tree,
    all: Option<Arc<Vec<u32>>>,
    filter: String,
    key: FileSort,
    desc: bool,
    cancel: &CancelToken,
) -> Option<FileList> {
    let all = all.unwrap_or_else(|| Arc::new(collect_file_ids(tree)));
    let needle = Needle::new(&filter);
    let mut rows: Vec<u32> = if filter.is_empty() {
        all.to_vec()
    } else {
        all.par_iter()
            .copied()
            .filter(|&id| !cancel.is_cancelled() && needle.matches(tree, id))
            .collect()
    };
    if cancel.is_cancelled() {
        return None;
    }
    rows.par_sort_unstable_by(|&a, &b| {
        let (na, nb) = (tree.node(a), tree.node(b));
        let ord = match key {
            FileSort::Name => na.name.cmp(&nb.name),
            FileSort::Size => na.size.cmp(&nb.size),
            FileSort::Allocated => na.allocated.cmp(&nb.allocated),
            FileSort::Modified => na.modified.cmp(&nb.modified),
        };
        let ord = if desc { ord.reverse() } else { ord };
        ord.then_with(|| na.name.cmp(&nb.name))
            .then_with(|| a.cmp(&b))
    });
    (!cancel.is_cancelled()).then_some(FileList { all, rows, filter })
}

fn compare_nodes_for_sort(tree: &Tree, a: u32, b: u32, key: SortKey) -> Ordering {
    let (na, nb) = (tree.node(a), tree.node(b));
    match key {
        SortKey::Size => na.size.cmp(&nb.size),
        SortKey::Allocated => na.allocated.cmp(&nb.allocated),
        SortKey::Name => na.name.cmp(&nb.name),
        SortKey::Modified => na.modified.cmp(&nb.modified),
        SortKey::Items => {
            let ia = na.files + na.dirs + u64::from(na.is_dir);
            let ib = nb.files + nb.dirs + u64::from(nb.is_dir);
            ia.cmp(&ib)
        }
        SortKey::Files => na.files.cmp(&nb.files),
        SortKey::Folders => na.dirs.cmp(&nb.dirs),
    }
}

fn loose_group_label(tree: &Tree, folder: u32) -> String {
    let s = loose_file_stats(tree, folder);
    let word = if s.files == 1 { "File" } else { "Files" };
    format!(
        "[{} {} in {}]",
        fmt_thousands(s.files),
        word,
        tree.path(folder)
    )
}

fn compare_group_to_dir(tree: &Tree, folder: u32, dir: u32, key: SortKey) -> Ordering {
    let s = loose_file_stats(tree, folder);
    let nd = tree.node(dir);
    match key {
        SortKey::Size => s.size.cmp(&nd.size),
        SortKey::Allocated => s.allocated.cmp(&nd.allocated),
        SortKey::Name => loose_group_label(tree, folder)
            .as_str()
            .cmp(nd.name.as_ref()),
        SortKey::Modified => s.modified.cmp(&nd.modified),
        SortKey::Items => s.files.cmp(&(nd.files + nd.dirs + u64::from(nd.is_dir))),
        SortKey::Files => s.files.cmp(&nd.files),
        SortKey::Folders => 0u64.cmp(&nd.dirs),
    }
}

/// Whether `node` or any ancestor is in `deleted` (root is never deleted).
pub fn node_deleted(tree: &Tree, deleted: &HashSet<u32>, mut node: u32) -> bool {
    if deleted.is_empty() {
        return false;
    }
    loop {
        if deleted.contains(&node) {
            return true;
        }
        if node == tree.root {
            return false;
        }
        let parent = tree.node(node).parent;
        if parent == NONE {
            return false;
        }
        node = parent;
    }
}

fn collect_file_ids(tree: &Tree) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root];
    while let Some(id) = stack.pop() {
        if tree.node(id).is_dir {
            for c in tree.children(id) {
                stack.push(c);
            }
        } else {
            out.push(id);
        }
    }
    out
}

fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.iter().zip(needle).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

/// Execute any scan source. Multiple folders are scanned one after another (the shared cancel
/// token stops remaining folders) and merged under a synthetic root.
fn run_scan_source(source: &ScanSource, opts: &ScanOptions) -> std::io::Result<Scan> {
    match source {
        ScanSource::Directory(path) => {
            network::connect(path)?;
            saffron_engine::scan(path, opts)
        }
        ScanSource::MftFile(path) => {
            let root_name = mft_root_name(path);
            saffron_engine::load_mft_auto(path, &root_name, opts)
        }
        ScanSource::CsvFile(path) => {
            let tree = saffron_engine::csv::load_csv(path)?;
            Ok(Scan {
                tree,
                method: MethodUsed::Csv,
                elapsed: Duration::ZERO,
                errors: 0,
                unreadable: Vec::new(),
                skipped_mounts: Vec::new(),
                cancelled: false,
                fallback_reason: None,
                mft: None,
            })
        }
        ScanSource::Multiple(dirs) => {
            let start = Instant::now();
            let mut parts: Vec<(String, Tree)> = Vec::new();
            let mut errors = 0u64;
            let mut cancelled = false;
            let mut fallback = None;
            for dir in dirs {
                if opts.cancel.is_cancelled() {
                    cancelled = true;
                    break;
                }
                network::connect(dir)?;
                let scan = saffron_engine::scan(dir, opts)?;
                errors += scan.errors;
                cancelled |= scan.cancelled;
                if fallback.is_none() {
                    fallback = scan.fallback_reason;
                }
                let path_text = dir.to_string_lossy().into_owned();
                parts.push((path_text, scan.tree));
                if scan.cancelled {
                    break;
                }
            }
            let tree = saffron_engine::merge_trees("Multiple folders", parts);
            Ok(Scan {
                tree,
                method: MethodUsed::Walk,
                elapsed: start.elapsed(),
                errors,
                unreadable: Vec::new(),
                skipped_mounts: Vec::new(),
                cancelled,
                fallback_reason: fallback,
                mft: None,
            })
        }
    }
}

fn mft_root_name(path: &std::path::Path) -> String {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && (bytes[1] == b':' || bytes[1] == b'_')
    {
        format!("{}:\\", bytes[0].to_ascii_uppercase() as char)
    } else {
        "MFT".to_string()
    }
}

fn same_scan_source(a: &ScanSource, b: &ScanSource) -> bool {
    match (a, b) {
        (ScanSource::Directory(x), ScanSource::Directory(y)) => {
            x == y
                || match (std::fs::canonicalize(x), std::fs::canonicalize(y)) {
                    (Ok(cx), Ok(cy)) => cx == cy,
                    _ => false,
                }
        }
        (ScanSource::Multiple(x), ScanSource::Multiple(y)) => x == y,
        (ScanSource::MftFile(x), ScanSource::MftFile(y))
        | (ScanSource::CsvFile(x), ScanSource::CsvFile(y)) => x == y,
        _ => false,
    }
}

fn build_labels(tree: &Tree, tiles: &[Tile], basis: Basis) -> Vec<MapLabel> {
    let mut out = Vec::new();
    for t in tiles {
        let n = tree.node(t.node);
        let r = t.rect;
        if n.is_dir {
            if t.header >= 12.0 && r.w > 60.0 {
                out.push(MapLabel {
                    x: r.x as f32 + 4.0,
                    y: r.y as f32,
                    w: (r.w as f32 - 8.0).max(8.0),
                    h: (t.header as f32).max(12.0),
                    text: format!("{} ({})", n.name, fmt_bytes(basis.of(n))),
                    header: true,
                });
            }
        } else if r.w > 78.0 && r.h > 18.0 {
            out.push(MapLabel {
                x: r.x as f32 + 4.0,
                y: r.y as f32 + 2.0,
                w: (r.w as f32 - 8.0).max(8.0),
                h: 16.0,
                text: n.name.to_string(),
                header: false,
            });
        }
    }
    if out.len() > 350 {
        out.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
        out.truncate(350);
    }
    out
}
