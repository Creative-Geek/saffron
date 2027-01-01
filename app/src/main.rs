//! saffron — native Rune UI on the saffron-engine scan engine.
//!
//! Run: `saffron [path]` (defaults to the current directory).
//! CLI helpers: `saffron --version`; `saffron --check-updates` (prints the latest GitHub release).
//! Headless checks (Rune debug tooling):
//!   saffron /usr --snap out.png --scale 2 --settle
//!   saffron /usr --snap out-folder.png --scale 2 --scene folder --settle
//!   saffron /usr --tree out-tree.json --scene folder
//!   cargo test -p saffron

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod actions;
#[allow(unsafe_code)]
mod clipboard;
#[allow(unsafe_code)]
mod drives;
#[allow(unsafe_code)]
mod explorer_menu;
mod icons;
mod jobs;
#[allow(unsafe_code)]
mod logging;
#[allow(unsafe_code)]
mod network;
#[allow(unsafe_code)]
mod remove;
mod selfupdate;
mod settings;
mod state;
#[cfg(test)]
mod tests;
mod update;
mod util;
mod view;

use rune::{AppSpec, Key, KeyEvent, Mods, Tx, Waker};
use saffron_engine::ProgressSnapshot;

use state::{RowKind, State};
use util::{WIN_H, WIN_W};

fn is_headless_run() -> bool {
    std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--snap"
                | "--tree"
                | "--script"
                | "--trace"
                | "--list-scenes"
                | "--list-windows"
                | "--strip"
                | "--video"
                | "--html"
                | "--desktop"
                | "--out"
        )
    })
}

fn from_env() -> State {
    let mut s = state_from_args();
    // Snapshots and tests must look the same on every machine.
    if !is_headless_run() {
        s.settings_file = settings::settings_path();
        if let Some(path) = &s.settings_file {
            s.settings = settings::Settings::load(path);
            s.update_explorer_menu(false);
        }
        s.apply_settings(None);
    }
    s
}

fn state_from_args() -> State {
    let extra = rune::extra_args().to_vec();
    let mut target: Option<String> = None;
    let mut method = saffron_engine::Method::Auto;
    let mut i = 0;
    while i < extra.len() {
        let a = &extra[i];
        if a == "--path" {
            if let Some(v) = extra.get(i + 1) {
                target = Some(v.clone());
                i += 2;
                continue;
            }
        } else if a == "--method" {
            if let Some(v) = extra.get(i + 1) {
                method = match v.as_str() {
                    "mft" => saffron_engine::Method::Mft,
                    "walk" => saffron_engine::Method::Walk,
                    _ => saffron_engine::Method::Auto,
                };
                i += 2;
                continue;
            }
        } else if !a.starts_with('-') && target.is_none() {
            target = Some(a.clone());
        }
        i += 1;
    }
    let headless = is_headless_run();
    let s = match target {
        Some(t) => {
            let path = if cfg!(windows) {
                // Only tidies up the text; a server may take long to answer.
                let path = std::path::absolute(&t).unwrap_or_else(|_| t.clone().into());
                match network::address_of(&path.to_string_lossy(), &network::drives()) {
                    Some(address) => address.into(),
                    None => path,
                }
            } else {
                std::fs::canonicalize(&t).unwrap_or_else(|_| t.clone().into())
            };
            let mut s = State::new(path, headless);
            s.scan_method_pref = method;
            if headless {
                s.sync_scan();
            }
            s
        }
        None => {
            // No path given: open on the Ready-to-Scan screen; never scan automatically.
            let mut s = State::new_idle(headless);
            s.scan_method_pref = method;
            s
        }
    };
    s
}

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker);
    s.ask_network_drives();
    if s.needs_scan {
        s.needs_scan = false;
        s.start_scan();
    }
    if s.settings.check_updates && !s.headless_sync {
        s.update_quiet = true;
        s.start_update_check();
    }
}

fn on_close_request(s: &mut State, _tx: &mut Tx) -> rune::CloseResponse {
    s.close_requested()
}

fn poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    let changed = s.tick(t);
    if s.scanning {
        // Keep the timer and progress counters updating smoothly while a large scan runs.
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    if s.installing.as_ref().is_some_and(|i| i.error.is_none()) {
        tx.wake_after(std::time::Duration::from_millis(100));
    }
    if s.jobs.is_busy() || s.needs_poll() {
        // Counters only have to look alive; nothing waits for these wakes.
        let watched = s.tasks_open || s.confirm_close;
        tx.wake_after(std::time::Duration::from_millis(if watched {
            60
        } else {
            300
        }));
    }
    if let Some(secs) = s.next_watch() {
        tx.wake_after(std::time::Duration::from_secs_f64(secs));
    }
    s.poll_close(tx);
    if s.tip.is_some() && !s.tip_shown {
        tx.wake_after(std::time::Duration::from_millis(60));
    }
    if s.anim.is_some() || s.flight.is_some() {
        tx.wake_after(std::time::Duration::from_millis(16));
    }
    changed
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Escape) && s.dismiss_top() {
        return true;
    }
    // The delete confirmation is modal: Enter confirms it, and no other key reaches the list.
    // A held or modified Enter does not count.
    if s.confirm_delete.is_some() {
        if matches!(ev.key, Key::Enter) && !tx.key_repeat() && ev.mods == Mods::NONE {
            s.confirm_delete();
        }
        return true;
    }
    if s.confirm_close {
        return true;
    }
    if tx.text_focused() {
        if matches!(ev.key, Key::Escape) {
            s.close_search();
            tx.blur();
            return true;
        }
        return false;
    }
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    // Enter must not open something behind a dialog or menu, or again and again when held.
    if matches!(ev.key, Key::Enter)
        && (tx.key_repeat() || s.scanning || s.picker_open || s.context_menu.is_some())
    {
        return true;
    }
    // The other dialogs have no keys of their own, and what they cover must not react.
    if s.modal_open() {
        return true;
    }
    match &ev.key {
        Key::Text(t) if t == "/" => {
            tx.focus("search", true);
            true
        }
        Key::Down if ev.mods.shift => s.extend_selection(1, tx),
        Key::Up if ev.mods.shift => s.extend_selection(-1, tx),
        Key::Down => s.move_cursor(1, tx),
        Key::Up => s.move_cursor(-1, tx),
        Key::Enter => s.activate_cursor(tx),
        Key::Backspace => s.go_up(tx),
        Key::Left => s.navigate_left(tx),
        Key::Right => s.expand_selected(tx),
        Key::Delete => s.request_delete(ev.mods.shift),
        Key::Escape => {
            if s.search_open {
                s.close_search();
                true
            } else {
                s.multi.take().is_some()
            }
        }
        _ => false,
    }
}

// ── headless scenes ────────────────────────────────────────────────────────────────────────

fn scene_folder(s: &mut State) {
    let Some(tree) = s.tree.clone() else {
        return;
    };
    let dirs = tree.top_dirs(tree.root, 3);
    let target = dirs
        .get(1)
        .or_else(|| dirs.first())
        .copied()
        .unwrap_or(tree.root);
    for id in tree.path_nodes(target) {
        if tree.node(id).is_dir {
            s.expanded.insert(id);
        }
    }
    s.reveal_node_sync(target);
    s.files_open.insert(target);
    s.rebuild_rows();
    s.rebuild_map_if_ready();
}

fn scene_file(s: &mut State) {
    let Some(tree) = s.tree.clone() else {
        return;
    };
    if let Some(&id) = tree.top_files(tree.root, 1).first() {
        s.reveal_node_sync(id);
        s.rebuild_map_if_ready();
    }
}

fn scene_hover(s: &mut State) {
    s.set_demo_hover();
}

fn scene_search(s: &mut State) {
    s.search_sync("lib");
}

fn scene_scanning(s: &mut State) {
    s.tree = None;
    s.scanning = true;
    s.scan_error = None;
    s.base = None;
    s.tiles.clear();
    s.labels.clear();
    s.sel_tile = None;
    s.rows.clear();
    s.close_search();
    s.progress_snapshot = ProgressSnapshot {
        files: 48_213,
        dirs: 2_411,
        bytes: 41_234_567_890,
        allocated: 42_000_000_000,
        errors: 0,
        io_bytes: 82_000_000,
        total_io_bytes: 200_000_000,
        elapsed_ms: 4_250.0,
        done: false,
    };
}

fn scene_finalizing(s: &mut State) {
    scene_scanning(s);
    s.progress_snapshot.io_bytes = s.progress_snapshot.total_io_bytes;
}

fn scene_selected(s: &mut State) {
    scene_files(s);
    let ids: Vec<u32> = s
        .rows
        .iter()
        .filter(|r| r.kind == RowKind::File)
        .map(|r| r.node)
        .collect();
    if ids.len() >= 5 {
        s.click_select(ids[0], false, false, false);
        s.click_select(ids[2], false, true, false);
        s.click_select(ids[4], false, true, true);
    }
}

fn scene_delete_many(s: &mut State) {
    scene_selected(s);
    let _ = s.request_delete(false);
}

fn scene_updating(s: &mut State) {
    scene_update_available(s);
    let progress = selfupdate::Progress::default();
    progress
        .done
        .store(1_500_000, std::sync::atomic::Ordering::Relaxed);
    progress
        .total
        .store(3_600_000, std::sync::atomic::Ordering::Relaxed);
    s.installing = Some(state::Install::new(progress, None));
}

fn sample_items(s: &State) -> Vec<state::DeleteItem> {
    let Some(tree) = &s.tree else {
        return Vec::new();
    };
    tree.children(tree.root)
        .filter(|&id| tree.node(id).is_dir && !tree.node(id).name.starts_with('.'))
        .take(1)
        .map(|node| state::DeleteItem {
            node,
            path: tree.path(node),
            is_dir: true,
        })
        .collect()
}

/// A running, a waiting and two finished tasks.
fn scene_tasks(s: &mut State) {
    use jobs::{End, Job, Kind, Status, Work};
    let items = sample_items(s);
    let job = |kind| Job::new(kind, items.clone(), 0, Work::Delete { permanent: true });
    let mut first = job(Kind::Compress);
    first.progress.set_totals(90_412, 34_359_738_368);
    first.progress.add(31_207, 12_884_901_888);
    first.progress.add_changed(5_368_709_120);
    first.shown = first.progress.snapshot();
    // The sender is kept so the scene stays "running".
    let (tx, rx) = std::sync::mpsc::channel();
    std::mem::forget(tx);
    first.status = Status::Running(rx);
    let mut done = job(Kind::Trash);
    done.status = Status::Ended {
        end: End::Done,
        text: done
            .items
            .first()
            .map(|i| i.path.clone())
            .unwrap_or_default(),
    };
    let mut partly = job(Kind::Delete);
    partly.status = Status::Ended {
        end: End::Partly,
        text: "1,204 files deleted  ·  Could not delete \"/data/cache/lock\": Permission denied"
            .into(),
    };
    for job in [first, job(Kind::Uncompress), done, partly] {
        s.jobs.add(job);
    }
    s.tasks_open = true;
}

fn scene_close(s: &mut State) {
    scene_tasks(s);
    s.tasks_open = false;
    s.confirm_close = true;
}

/// The icon of a new task halfway to the task button.
fn scene_flying(s: &mut State) {
    use state::{FLY_SECS, Flight};
    scene_tasks(s);
    s.tasks_open = false;
    s.flight = Some(Flight {
        kind: jobs::Kind::Compress,
        from: (150.0, 200.0),
        start: Some(s.now - FLY_SECS * 0.45),
    });
}

fn scene_settings(s: &mut State) {
    s.open_settings(state::SettingsTab::General);
}

fn scene_settings_view(s: &mut State) {
    s.open_settings(state::SettingsTab::View);
}

fn scene_settings_compression(s: &mut State) {
    s.open_settings(state::SettingsTab::Compression);
}

fn scene_about(s: &mut State) {
    s.open_settings(state::SettingsTab::About);
}

fn scene_map_hidden(s: &mut State) {
    s.set_show_map(false);
}

fn scene_types_hidden(s: &mut State) {
    s.show_types = false;
}

fn scene_context(s: &mut State) {
    scene_file(s);
    let id = s.selected;
    s.open_context_menu(id, 640.0, 360.0);
}

fn scene_properties(s: &mut State) {
    scene_file(s);
    let id = s.selected;
    s.context_properties(id);
}

fn scene_delete(s: &mut State) {
    scene_file(s);
    let _ = s.request_delete(false);
}

fn scene_context_disabled(s: &mut State) {
    scene_context(s);
    s.compress_support = Some(Err("Files on a network drive can't be compressed".into()));
    s.tip = Some(("ctx-compress", "", None));
    s.tip_shown = true;
}

fn scene_delete_network(s: &mut State) {
    scene_delete(s);
    if let Some(c) = &mut s.confirm_delete {
        c.path = r"\\192.168.1.80\Z-Drive\Backups\old.zip".into();
        c.permanent = true;
        c.network = true;
        c.allowed = Some(false);
    }
}

fn scene_deleted(s: &mut State) {
    scene_folder(s);
    let target = s.cur_folder;
    let root = s.tree.as_ref().map(|t| t.root).unwrap_or(0);
    if target != root {
        s.mark_deleted(vec![target]);
        s.tick(s.now);
        s.reveal_node_sync(root);
    }
}

fn scene_files(s: &mut State) {
    let Some(tree) = s.tree.clone() else {
        return;
    };
    s.reveal_node_sync(tree.root);
    s.files_open.insert(tree.root);
    s.rebuild_rows();
    s.rebuild_map_if_ready();
}

fn scene_file_view(s: &mut State) {
    s.set_view_mode(state::ViewMode::Files);
    if let Some(id) = s.file_rows.first().copied() {
        s.select_file_row(id);
    }
}

fn scene_start(s: &mut State) {
    s.return_to_start();
}

fn scene_start_picker(s: &mut State) {
    use drives::{DiskInfo, DriveEntry, Space};
    s.return_to_start();
    let known = Space::Known(DiskInfo {
        total: 2_000_000_000_000,
        free: 412_000_000_000,
    });
    for (letter, share, space) in [
        ('N', "500gb-hdd", known),
        ('Q', "2TB-Movies", Space::SignIn),
        ('Z', "Z-Drive", Space::Offline),
    ] {
        s.drives.push(DriveEntry {
            path: format!(r"\\192.168.1.80\{share}"),
            label: format!("[{letter}:] {share} (192.168.1.80)"),
            space,
        });
    }
    s.picker_open = true;
}

fn scene_selected_root(s: &mut State) {
    let Some(tree) = s.tree.clone() else {
        return;
    };
    s.reveal_node_sync(tree.root);
    s.rebuild_map_if_ready();
}

fn scene_updates(s: &mut State) {
    s.update_dialog_open = true;
    s.update_status = crate::update::UpdateStatus::UpToDate {
        latest: concat!("v", env!("CARGO_PKG_VERSION")).into(),
    };
}

fn scene_update_available(s: &mut State) {
    s.update_dialog_open = true;
    s.update_status = crate::update::UpdateStatus::Available {
        latest: "v1.2.0".into(),
        url: "https://github.com/Creative-Geek/saffron/releases/tag/v1.2.0".into(),
        name: "Saffron v1.2.0".into(),
    };
}

/// `--update`: install the latest release without opening the window.
fn cli_update() -> i32 {
    let result = update::fetch_latest().and_then(|info| {
        if !update::is_newer(&info.tag, update::CURRENT_VERSION) {
            println!("Saffron is up to date.");
            return Ok(());
        }
        selfupdate::update_to(&info.tag, &Default::default())
            .map(|exe| println!("Updated to {}: {}", info.tag, exe.display()))
    });
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Update failed: {e}");
            1
        }
    }
}

/// Handle non-GUI helper flags before Rune starts a window.
fn cli_early_exit() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--update") {
        return Some(cli_update());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!(
            "Saffron {}",
            update::version_display(update::CURRENT_VERSION)
        );
        return Some(0);
    }
    if args.iter().any(|a| a == "--check-updates") {
        println!(
            "Saffron {}",
            update::version_display(update::CURRENT_VERSION)
        );
        match update::fetch_latest() {
            Ok(info) => {
                println!("Latest release: {} ({})", info.tag, info.url);
                if update::is_newer(&info.tag, update::CURRENT_VERSION) {
                    println!("A new version is available.");
                } else {
                    println!("Saffron is up to date.");
                }
                Some(0)
            }
            Err(e) => {
                eprintln!("Update check failed: {e}");
                Some(1)
            }
        }
    } else {
        None
    }
}

fn main() {
    selfupdate::remove_leftovers();
    let cli_only = std::env::args()
        .skip(1)
        .any(|a| matches!(a.as_str(), "--version" | "-V" | "--check-updates"));
    logging::init(!is_headless_run() && !cli_only);
    if let Some(code) = cli_early_exit() {
        std::process::exit(code);
    }
    // Windows: always try to elevate at launch; if UAC is declined, keep running unelevated and
    // let the engine fall back from MFT to the directory walker. Headless tooling runs never
    // prompt. The elevated child carries `--elevated` so it never relaunches recursively.
    #[cfg(windows)]
    if !is_headless_run()
        && settings::settings_path().is_none_or(|p| settings::Settings::load(&p).elevate)
    {
        crate::actions::ensure_elevated_or_continue();
    }
    // Brand window/taskbar icon (Windows/Linux/macOS). The Windows .exe resource is embedded
    // by build.rs when the MSVC resource compiler is available.
    let _ = rune::set_app_icon(include_bytes!("../assets/icon-256.png"));
    let app = rune::App::new(app_spec()).on_close_request(on_close_request);
    // Rune's pinned direct-DX12 backend on Windows corrupts frames on some machines
    // (`set_bind_group called before set_pipeline`). Keep Windows windows on the CPU painter
    // (the same renderer verified by our headless snapshots); `RUNE_CPU_FIRST=auto` still
    // overrides this at launch for GPU testing.
    #[cfg(target_os = "windows")]
    let app = app.cpu_first(rune::CpuFirst::Only);
    app.run();
}

fn app_spec() -> AppSpec<State> {
    AppSpec {
        scenes: &[
            ("start", scene_start),
            ("start-picker", scene_start_picker),
            ("folder", scene_folder),
            ("file", scene_file),
            ("hover", scene_hover),
            ("search", scene_search),
            ("scanning", scene_scanning),
            ("types-hidden", scene_types_hidden),
            ("context", scene_context),
            ("context-disabled", scene_context_disabled),
            ("properties", scene_properties),
            ("delete", scene_delete),
            ("delete-network", scene_delete_network),
            ("deleted", scene_deleted),
            ("selected", scene_selected),
            ("delete-many", scene_delete_many),
            ("finalizing", scene_finalizing),
            ("updates", scene_updates),
            ("updating", scene_updating),
            ("update-available", scene_update_available),
            ("file-view", scene_file_view),
            ("files", scene_files),
            ("root", scene_selected_root),
            ("tasks", scene_tasks),
            ("close", scene_close),
            ("flying", scene_flying),
            ("settings", scene_settings),
            ("settings-view", scene_settings_view),
            ("settings-compression", scene_settings_compression),
            ("about", scene_about),
            ("map-hidden", scene_map_hidden),
        ],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        min_size: Some((800.0, 480.0)),
        ..AppSpec::new(util::APP_NAME, (WIN_W, WIN_H), from_env, view::view)
    }
}
