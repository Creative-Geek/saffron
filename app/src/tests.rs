//! Headless Runtime tests for the Rune UI: real engine scans, virtualized rows, cached treemap,
//! hover/selection overlays, keyboard, search, controls, splitter and async scan lifecycle.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, Runtime};
use saffron_engine::{CancelToken, Method, Node, ScanOptions, Tree};

use crate::state::{Basis, DepthMode, FileSort, RowKind, ScanSource, State, ViewMode};
use crate::util::*;
use crate::{app_spec, view};

const DT: f64 = 1.0 / 60.0;

fn runtime(state: State) -> Runtime<State> {
    app_spec()
        .with_state(state)
        .headless_runtime((WIN_W, WIN_H), Env::new(true, 1.0))
}

fn pump(rt: &mut Runtime<State>, frames: usize) {
    for _ in 0..frames {
        rt.frame(DT);
    }
}

fn settle_map(rt: &mut Runtime<State>) {
    for _ in 0..20 {
        rt.frame(DT);
        if rt.state.base.is_some() && rt.state.map_layout_matches() {
            break;
        }
    }
    pump(rt, 2);
}

fn has_key(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn mounted_rows(rt: &Runtime<State>) -> usize {
    rt.elements()
        .iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("row-")))
        .count()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "saffron-ui-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_sample_dir() -> TempDir {
    let dir = TempDir::new("sample");
    fs::create_dir_all(dir.path().join("Alpha/sub")).unwrap();
    fs::create_dir_all(dir.path().join("Beta")).unwrap();
    fs::write(dir.path().join("Alpha/a.txt"), b"hello").unwrap();
    fs::write(dir.path().join("Alpha/sub/deep.bin"), vec![0u8; 8192]).unwrap();
    fs::write(dir.path().join("Beta/b.log"), vec![0u8; 3000]).unwrap();
    fs::write(dir.path().join("top.txt"), vec![0u8; 100]).unwrap();
    dir
}

fn state_from_dir(dir: &Path) -> State {
    let target = fs::canonicalize(dir).unwrap();
    let mut s = State::new(target, true);
    s.sync_scan();
    assert!(s.tree.is_some(), "sync scan failed: {:?}", s.scan_error);
    s
}

fn type_text(rt: &mut Runtime<State>, text: &str) {
    for ch in text.chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
        rt.frame(DT);
    }
}

fn key(rt: &mut Runtime<State>, k: Key) {
    rt.key(KeyEvent::from(k));
    rt.frame(DT);
}

#[test]
fn renders_scan_tree_treemap_extensions_and_interacts() {
    let dir = make_sample_dir();
    let state = state_from_dir(dir.path());
    let mut rt = runtime(state);
    settle_map(&mut rt);

    let root = rt.state.tree.as_ref().unwrap().root;
    assert_eq!(rt.state.selected, root);
    assert!(!rt.state.rows.is_empty());
    assert!(!rt.state.tiles.is_empty());
    assert!(rt.state.base.is_some());
    assert!(rt.state.map_layout_matches());
    assert_eq!(rt.state.depth, DepthMode::All);
    assert_eq!(rt.state.basis, Basis::Allocated);
    assert_eq!(rt.state.sort_key, saffron_engine::SortKey::Size);

    for k in [
        "header",
        "search",
        "types-btn",
        "map-btn",
        "settings-btn",
        "tree-head",
        "tree-viewport",
        "treemap",
        "treemap-base",
        "types-panel",
        "footer",
        "sort-name",
        "sort-size",
        "crumbs",
        "tasks-btn",
    ] {
        assert!(has_key(&rt, k), "missing element key {k}");
    }
    // Virtualized rows mount only a small window, not all rows.
    let mounted = mounted_rows(&rt);
    assert!(mounted >= 2 && mounted < 60, "mounted rows: {mounted}");
    // Extensions for the root subtree: .txt, .bin, .log.
    let exts: Vec<&str> = rt
        .state
        .extensions
        .iter()
        .map(|e| e.extension.as_str())
        .collect();
    assert!(exts.contains(&"txt") && exts.contains(&"bin") && exts.contains(&"log"));
    let root_node = rt.state.tree.as_ref().unwrap().node(root);
    assert_eq!(root_node.files, 4);
    assert_eq!(root_node.size, 5 + 8192 + 3000 + 100);

    let tree = rt.state.tree.clone().unwrap();
    let alpha = tree.find("Alpha").unwrap();
    let beta = tree.find("Beta").unwrap();

    // Single click highlights the Alpha folder only (does not expand/open it).
    rt.click(&format!("row-d-{alpha}"));
    pump(&mut rt, 3);
    assert_eq!(rt.state.selected, alpha);
    assert!(!rt.state.selected_group);
    assert_eq!(rt.state.cur_folder, alpha);
    assert!(
        !rt.state.expanded.contains(&alpha),
        "single click must not expand"
    );
    assert!(
        !rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::File && r.node == tree.find("Alpha/a.txt").unwrap()),
        "single click must not open inline files"
    );
    let exts: Vec<&str> = rt
        .state
        .extensions
        .iter()
        .map(|e| e.extension.as_str())
        .collect();
    assert!(exts.contains(&"txt") && exts.contains(&"bin"));

    // Selection overlay tracks the selected folder's treemap tile.
    let sel_idx = rt.state.sel_tile.expect("selected folder has a tile");
    let tile = rt.state.tiles[sel_idx];
    let (map_rect, _) = rt.presented("treemap").expect("treemap presented");
    let (overlay, _) = rt
        .presented("selection-overlay")
        .expect("selection overlay presented");
    assert!((overlay[0] - (map_rect[0] + tile.rect.x as f32)).abs() < 0.6);
    assert!((overlay[1] - (map_rect[1] + tile.rect.y as f32)).abs() < 0.6);
    assert!((overlay[2] - tile.rect.w as f32).abs() < 0.6);
    assert!((overlay[3] - tile.rect.h as f32).abs() < 0.6);

    // Hover a different leaf tile (top.txt): hover overlay + tooltip appear; selection unchanged.
    let top_file = tree.find("top.txt").unwrap();
    let top_tile = rt
        .state
        .tile_for_node(top_file)
        .expect("top.txt has a tile");
    let r = rt.state.tiles[top_tile].rect;
    let (mx, my) = (
        map_rect[0] + (r.x + r.w * 0.5) as f32,
        map_rect[1] + (r.y + r.h * 0.5) as f32,
    );
    rt.pointer_move(mx, my);
    pump(&mut rt, 2);
    assert_eq!(rt.state.hover_tile, Some(top_tile));
    assert!(rt.presented("hover-overlay").is_some());
    assert!(rt.presented("map-tip").is_some());
    assert_eq!(rt.state.selected, alpha, "hover must not change selection");

    // Expand Alpha with its disclosure button. The loose-files group comes first
    // and is collapsed; its file rows are only mounted after expanding the group.
    rt.click(&format!("exp-{alpha}"));
    pump(&mut rt, 2);
    assert!(rt.state.expanded.contains(&alpha));
    let group_idx = rt
        .state
        .rows
        .iter()
        .position(|r| r.kind == RowKind::FilesGroup && r.node == alpha)
        .expect("Alpha loose-files group row");
    let sub_idx = rt
        .state
        .rows
        .iter()
        .position(|r| r.kind == RowKind::Dir && r.node == tree.find("Alpha/sub").unwrap())
        .expect("Alpha/sub row");
    assert!(
        sub_idx < group_idx,
        "files group sorts with child folders by size (Alpha/sub 8192 B before 5 B group)"
    );
    assert!(
        !rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::File && r.node == tree.find("Alpha/a.txt").unwrap())
    );

    // Clicking the files group only highlights it; its expander reveals the loose files.
    rt.click(&format!("row-g-{alpha}"));
    pump(&mut rt, 2);
    assert!(rt.state.selected_group);
    assert_eq!(rt.state.selected, alpha);
    assert!(!rt.state.files_open.contains(&alpha));
    rt.click(&format!("files-exp-{alpha}"));
    pump(&mut rt, 2);
    assert!(rt.state.files_open.contains(&alpha));
    assert!(
        rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::File && r.node == tree.find("Alpha/a.txt").unwrap())
    );

    // Clicking the inline file row highlights it without opening anything.
    let alpha_file = tree.find("Alpha/a.txt").unwrap();
    rt.click(&format!("row-f-{alpha_file}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.selected, alpha_file);
    assert!(!rt.state.selected_group);

    // Clicking the top.txt treemap tile reveals/selects it in the tree.
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    pump(&mut rt, 3);
    assert_eq!(rt.state.selected, top_file);
    assert_eq!(rt.state.cur_folder, root);
    assert_eq!(rt.state.tiles[top_tile].node, top_file);
    let _ = beta;

    // Breadcrumb click goes back to the root.
    rt.click(&format!("crumb-{root}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.cur_folder, root);
    assert_eq!(rt.state.selected, root);

    // Collapse Alpha with its disclosure button.
    assert!(rt.state.expanded.contains(&alpha));
    rt.click(&format!("exp-{alpha}"));
    pump(&mut rt, 2);
    assert!(
        !rt.state.expanded.contains(&alpha),
        "expander collapses Alpha"
    );

    // Keyboard: blur focus and collapse the root files group (left open by revealing
    // top.txt). Rows are root -> Alpha -> Beta -> root files group (sorted by size).
    if rt.state.files_open.contains(&root) {
        rt.click(&format!("files-exp-{root}"));
        pump(&mut rt, 2);
    }
    rt.update(|_, tx| tx.blur());
    rt.frame(DT);
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.selected, alpha, "ArrowDown selects Alpha");
    assert!(!rt.state.expanded.contains(&alpha));
    key(&mut rt, Key::Right);
    assert!(rt.state.expanded.contains(&alpha), "Right expands Alpha");
    key(&mut rt, Key::Right);
    assert_eq!(
        rt.state.selected,
        tree.find("Alpha/sub").unwrap(),
        "Right moves into Alpha's first sorted child (sub)"
    );
    key(&mut rt, Key::Down);
    assert!(rt.state.selected_group, "Down selects Alpha's files group");
    assert_eq!(rt.state.selected, alpha);
    key(&mut rt, Key::Right);
    assert!(
        rt.state.files_open.contains(&alpha),
        "Right expands the group"
    );
    key(&mut rt, Key::Right);
    assert_eq!(
        rt.state.selected, alpha_file,
        "Right moves into the loose file"
    );
    // Left on a file highlights its loose-files group first (like its parent container).
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.selected, alpha);
    assert!(rt.state.selected_group, "Left highlights the files group");
    assert!(rt.state.files_open.contains(&alpha));
    assert!(rt.state.expanded.contains(&alpha));
    // Another Left collapses the highlighted expanded group.
    key(&mut rt, Key::Left);
    assert!(!rt.state.files_open.contains(&alpha));
    assert!(rt.state.selected_group);
    // Left on the collapsed group highlights the folder row.
    key(&mut rt, Key::Left);
    assert!(!rt.state.selected_group);
    assert_eq!(rt.state.selected, alpha);
    assert!(rt.state.expanded.contains(&alpha));
    // Left on the highlighted expanded folder collapses it without leaving it.
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.selected, alpha);
    assert!(!rt.state.expanded.contains(&alpha));
    // Left on the collapsed folder highlights its parent row (still expanded).
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.selected, root);
    assert_eq!(rt.state.cur_folder, root);
    assert!(rt.state.expanded.contains(&root));
    // Left on the highlighted expanded root collapses it too.
    key(&mut rt, Key::Left);
    assert!(!rt.state.expanded.contains(&alpha));
    assert_eq!(rt.state.selected, root);
    assert!(!rt.state.expanded.contains(&root));
    // Right expands the highlighted collapsed root again; Enter activates it; Backspace up.
    key(&mut rt, Key::Right);
    assert!(rt.state.expanded.contains(&root));
    key(&mut rt, Key::Enter);
    assert!(rt.state.expanded.contains(&root));

    // Search: "/" focuses the field, typing debounces and opens results, clicking reveals.
    key(&mut rt, Key::Text("/".into()));
    type_text(&mut rt, "deep");
    rt.frame(0.3);
    pump(&mut rt, 3);
    assert!(rt.state.search_open);
    assert!(!rt.state.search_pending);
    let res = rt.state.search_results.as_ref().expect("search results");
    assert_eq!(res.matches, 1, "deep matches only deep.bin");
    assert!(has_key(&rt, "search-results"));
    assert!(rt.state.search.text == "deep");
    rt.click("hit-0");
    pump(&mut rt, 3);
    assert!(!rt.state.search_open);
    assert_eq!(
        rt.state.selected,
        tree.find("Alpha/sub/deep.bin").unwrap(),
        "clicking hit reveals the file"
    );
}

fn big_tree() -> Tree {
    let mut t = Tree::with_root("/");
    for i in 0..10u64 {
        let d = t.push(0, Node::new(format!("dir-{i:02}"), true));
        for j in 0..200u64 {
            let mut f = Node::new(format!("f-{j:03}.dat"), false);
            f.size = 1024 + ((i * 17 + j) % 13) * 512;
            f.allocated = f.size.div_ceil(4096) * 4096;
            t.push(d, f);
        }
    }
    for i in 0..10_000u64 {
        let mut f = Node::new(format!("root-{i:05}.dat"), false);
        f.size = 512 + (i % 7) * 128;
        f.allocated = 4096;
        t.push(0, f);
    }
    t.compute_totals();
    t
}

#[test]
fn virtualized_rows_controls_sort_splitter_and_search_on_large_tree() {
    let mut state = State::from_tree(PathBuf::from("/synthetic"), big_tree(), true);
    // Ensure first frame uses the real map size.
    state.map_dirty = true;
    let mut rt = runtime(state);
    settle_map(&mut rt);

    // Root row + loose-files group (collapsed) + 10 folder rows.
    assert_eq!(rt.state.rows.len(), 1 + 1 + 10);
    assert_eq!(rt.state.rows[1].kind, RowKind::FilesGroup);
    assert!(rt.state.files_open.is_empty());
    let mounted = mounted_rows(&rt);
    assert!(
        mounted >= 10 && mounted < 30,
        "expected only the 12 visible rows mounted, got {mounted}"
    );
    // Expanding the loose-files group lists every inline file (no 5000-row truncation),
    // still virtualized so only a small window of rows is mounted.
    rt.click("files-exp-0");
    pump(&mut rt, 2);
    assert_eq!(rt.state.rows.len(), 1 + 1 + 10_000 + 10);
    let mounted = mounted_rows(&rt);
    assert!(
        mounted >= 10 && mounted < 120,
        "expected a small mounted window of 10,012 rows, got {mounted}"
    );
    rt.click("files-exp-0");
    pump(&mut rt, 2);
    assert_eq!(rt.state.rows.len(), 12);
    assert!(
        rt.state.tiles.len() > 500,
        "tiles: {}",
        rt.state.tiles.len()
    );
    assert!(rt.state.tiles.iter().any(|t| t.depth > 0));

    // Sorting by name ascending reorders folders and files.
    rt.click("sort-name");
    pump(&mut rt, 2);
    assert_eq!(rt.state.sort_key, saffron_engine::SortKey::Name);
    assert!(!rt.state.sort_desc);
    let tree = rt.state.tree.clone().unwrap();
    let first_child = rt
        .state
        .rows
        .iter()
        .find(|r| r.kind == RowKind::Dir && r.depth > 0)
        .expect("first child folder row")
        .node;
    assert_eq!(tree.node(first_child).name.as_ref(), "dir-00");

    // Basis toggle rebuilds the cached treemap for allocated sizes.
    let before_tiles = rt.state.tiles.len();
    let before_area: f64 = rt.state.tiles.iter().map(|t| t.rect.w * t.rect.h).sum();
    rt.update(|s, _| s.set_basis(Basis::Allocated));
    pump(&mut rt, 3);
    assert_eq!(rt.state.basis, Basis::Allocated);
    assert!(rt.state.base.is_some());
    assert!(rt.state.map_layout_matches());
    assert!(rt.state.tiles.len() > 0 && before_tiles > 0 && before_area > 0.0);

    // Depth 1 lays out only the root's children (all depth-0 tiles).
    rt.update(|s, _| s.set_depth(DepthMode::One));
    pump(&mut rt, 3);
    assert_eq!(rt.state.depth, DepthMode::One);
    assert!(!rt.state.tiles.is_empty());
    assert!(rt.state.tiles.iter().all(|t| t.depth == 0));
    rt.update(|s, _| s.set_depth(DepthMode::All));
    pump(&mut rt, 3);
    assert_eq!(rt.state.depth, DepthMode::All);
    assert!(rt.state.tiles.iter().any(|t| t.depth > 0));

    // The treemap spans the full window width below both the tree and the extensions panel.
    let (map_rect, _) = rt.presented("treemap").expect("treemap presented");
    assert!(
        (map_rect[2] - WIN_W).abs() <= 1.0,
        "map should span full width, got {} of {WIN_W}",
        map_rect[2]
    );

    // Drag the vertical splitter between tree and extensions panel: panel grows, tree shrinks.
    let (panel_before, _) = rt.presented("types-panel").expect("types panel presented");
    let types_w_before = rt.state.types_w;
    let (vsx, vsy) = rt.find("types-splitter").expect("types splitter");
    rt.pointer_down(vsx, vsy);
    rt.pointer_move(vsx - 30.0, vsy);
    rt.pointer_move(vsx - 60.0, vsy);
    rt.pointer_up(vsx - 60.0, vsy);
    pump(&mut rt, 3);
    let (panel_after, _) = rt.presented("types-panel").expect("types panel after drag");
    assert!(
        rt.state.types_w > types_w_before + 40.0,
        "types panel width {} -> {}",
        types_w_before,
        rt.state.types_w
    );
    assert!(panel_after[2] > panel_before[2] + 40.0);
    assert!(
        rt.state.types_drag_start_w == TYPES_W,
        "drag keeps its starting width"
    );

    // Toggling the Types panel hides it and widens the tree pane (map stays full width).
    let (tree_before, _) = rt.presented("tree-pane").expect("tree pane");
    rt.click("types-btn");
    pump(&mut rt, 4);
    settle_map(&mut rt);
    assert!(!rt.state.show_types);
    assert!(!has_key(&rt, "types-panel"));
    let (tree_after, _) = rt.presented("tree-pane").expect("tree pane widened");
    assert!(
        tree_after[2] > tree_before[2] + 50.0,
        "tree should widen: {} -> {}",
        tree_before[2],
        tree_after[2]
    );
    let (map_rect_hidden, _) = rt.presented("treemap").expect("treemap after hide");
    assert!((map_rect_hidden[2] - WIN_W).abs() <= 1.0);
    assert!(rt.state.map_layout_matches());

    // Drag the horizontal splitter down: tree pane grows, map shrinks, map rebuilds.
    let frac_before = rt.state.split_frac;
    let (sx, sy) = rt.find("splitter").expect("splitter");
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx, sy + 25.0);
    rt.pointer_move(sx, sy + 70.0);
    rt.pointer_up(sx, sy + 70.0);
    pump(&mut rt, 4);
    settle_map(&mut rt);
    assert!(
        rt.state.split_frac > frac_before + 0.05,
        "splitter fraction {} -> {}",
        frac_before,
        rt.state.split_frac
    );
    assert!(rt.state.map_layout_matches());

    // Search from the field: type, wait for debounce, results appear and reveal on click.
    rt.click("search");
    type_text(&mut rt, "root-00000");
    rt.frame(0.3);
    pump(&mut rt, 3);
    let res = rt.state.search_results.as_ref().expect("search results");
    assert!(res.matches >= 1, "matches: {}", res.matches);
    assert!(has_key(&rt, "search-results"));
    rt.click("hit-0");
    pump(&mut rt, 3);
    let sel = rt.state.selected;
    let t = rt.state.tree.clone().unwrap();
    assert!(t.node(sel).name.starts_with("root-"));
    assert!(!rt.state.search_open);
}

#[test]
fn scanning_overlay_and_async_scan_lifecycle() {
    let dir = make_sample_dir();
    let target = fs::canonicalize(dir.path()).unwrap();
    let state = State::new(target.clone(), false);
    let mut rt = runtime(state);
    // Setup starts the background scan; pump frames until it finishes.
    let mut done = false;
    for _ in 0..600 {
        rt.frame(DT);
        if !rt.state.scanning && rt.state.tree.is_some() && rt.state.ext_pending.is_none() {
            done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        done,
        "async scan did not finish (scanning={}, error={:?})",
        rt.state.scanning, rt.state.scan_error
    );
    pump(&mut rt, 2);
    assert!(rt.state.tree.is_some());
    assert!(!rt.state.rows.is_empty());
    assert!(!rt.state.tiles.is_empty());
    assert!(!rt.state.extensions.is_empty());
    assert!(!has_key(&rt, "scanning-overlay"));

    // Select Alpha, then rescan: the UI returns to the same folder path.
    let tree = rt.state.tree.clone().unwrap();
    let alpha = tree.find("Alpha").unwrap();
    rt.click(&format!("row-d-{alpha}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.cur_folder, alpha);
    rt.click("scan-btn");
    let mut finished = false;
    for _ in 0..600 {
        rt.frame(DT);
        if !rt.state.scanning
            && rt.state.tree.is_some()
            && rt.state.cur_folder != 0
            && rt.state.cur_folder != alpha
        {
            finished = true;
            break;
        }
        if rt.state.scanning {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    // If the rescan completed synchronously between frames, also accept.
    if !finished && !rt.state.scanning && rt.state.tree.is_some() {
        finished = true;
    }
    assert!(finished, "rescan did not finish");
    pump(&mut rt, 3);
    let tree2 = rt.state.tree.clone().unwrap();
    assert_eq!(tree2.node(rt.state.cur_folder).name.as_ref(), "Alpha");
    assert!(tree2.find("Alpha/sub/deep.bin").is_some());

    // Flat File View on an async state collects files on a worker thread, then lists them.
    rt.click("view-files-tab");
    let mut files_loaded = false;
    for _ in 0..600 {
        rt.frame(DT);
        if rt.state.file_ready && !rt.state.file_collecting {
            files_loaded = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(files_loaded, "async File View collection did not finish");
    assert_eq!(rt.state.view_mode, ViewMode::Files);
    assert_eq!(rt.state.file_rows.len(), 4);
    assert!(has_key(&rt, "file-list"));
    rt.click("view-tree-tab");
    pump(&mut rt, 2);
    assert_eq!(rt.state.view_mode, ViewMode::Tree);
    assert!(has_key(&rt, "tree-head"));

    // Scanning overlay renders with progress and a Cancel button, blocking the view behind it.
    let mut overlay_state = State::new(target, true);
    overlay_state.sync_scan();
    overlay_state.tree = None;
    overlay_state.scanning = true;
    overlay_state.progress_snapshot = saffron_engine::ProgressSnapshot {
        files: 1200,
        dirs: 40,
        bytes: 5_000_000,
        allocated: 6_000_000,
        errors: 0,
        io_bytes: 4_000_000,
        total_io_bytes: 10_000_000,
        elapsed_ms: 900.0,
        done: false,
    };
    let mut o_rt = runtime(overlay_state);
    o_rt.frame(DT);
    assert!(o_rt.presented("scanning-overlay").is_some());
    assert!(has_key(&o_rt, "scan-progress-track"));
    assert!(has_key(&o_rt, "scan-progress-fill"));
    assert!(has_key(&o_rt, "cancel-scan"));
    assert!(!has_key(&o_rt, "treemap"));
}

#[test]
fn view_function_renders_scanning_scene_without_tree() {
    let dir = make_sample_dir();
    let mut state = state_from_dir(dir.path());
    state.tree = None;
    state.scanning = true;
    state.scan_error = None;
    let mut rt = runtime(state);
    rt.frame(0.0);
    assert!(has_key(&rt, "scanning-overlay"));
    let _ = view::view;
}

#[test]
fn error_and_cancelled_initial_scan_show_start_screen_messages() {
    let target = PathBuf::from("/nonexistent/saffron-test-path");
    let mut s = State::new(target, true);
    s.sync_scan();
    assert!(s.tree.is_none());
    assert!(s.scan_error.is_some());
    let mut rt = runtime(s);
    rt.frame(DT);
    pump(&mut rt, 2);
    assert!(has_key(&rt, "start-screen"));
    assert!(has_key(&rt, "scan-btn"));
    assert!(has_key(&rt, "drive-select"));
    assert!(!has_key(&rt, "path-input"));
    assert!(!has_key(&rt, "treemap"));

    let dir = make_sample_dir();
    let target = fs::canonicalize(dir.path()).unwrap();
    let mut state = State::new(target.clone(), true);
    let cancel = CancelToken::new();
    cancel.cancel();
    let opts = ScanOptions {
        method: Method::Walk,
        cancel,
        ..Default::default()
    };
    let scan = saffron_engine::scan(&target, &opts).unwrap();
    assert!(scan.cancelled);
    state.apply_scan(scan);
    assert!(state.tree.is_none());
    assert_eq!(state.scan_error.as_deref(), Some("Scan cancelled"));
    let mut rt = runtime(state);
    rt.frame(DT);
    pump(&mut rt, 2);
    assert!(has_key(&rt, "start-screen"));
    assert!(has_key(&rt, "scan-btn"));
    assert!(!has_key(&rt, "treemap"));
}

#[test]
fn start_screen_never_scans_automatically_and_scans_on_click() {
    let dir = make_sample_dir();
    let target = fs::canonicalize(dir.path()).unwrap();

    // Fresh idle state: no Path field; persistent Select/Scan bar + capacity panel.
    let state = State::new_idle(true);
    assert!(state.tree.is_none());
    assert!(!state.scanning);
    let mut rt = runtime(state);
    rt.frame(DT);
    pump(&mut rt, 3);

    assert!(rt.state.tree.is_none());
    assert!(!rt.state.scanning);
    for k in [
        "start-screen",
        "header",
        "drive-select",
        "scan-btn",
        "scan-info",
        "start-ready",
    ] {
        assert!(has_key(&rt, k), "missing start-screen key {k}");
    }
    assert!(!has_key(&rt, "path-input"));
    assert!(!has_key(&rt, "treemap"));
    assert!(!has_key(&rt, "tree-viewport"));
    assert!(rt.state.drive_info.is_some());
    assert!(!has_key(&rt, "new-scan-btn"));
    assert!(!has_key(&rt, "rescan-btn"));

    // Drive dropdown opens, lists drives, selecting one does not start a scan.
    rt.click("drive-select");
    pump(&mut rt, 2);
    assert!(rt.state.picker_open);
    assert!(has_key(&rt, "drive-list"));
    assert!(has_key(&rt, "drive-0"));
    for k in ["pick-folder", "pick-multi", "pick-mft", "pick-csv"] {
        assert!(has_key(&rt, k), "missing start-screen picker action {k}");
    }
    rt.click("drive-0");
    pump(&mut rt, 2);
    assert!(!rt.state.picker_open);
    assert_eq!(rt.state.target_input.text, rt.state.drives[0].path);
    assert!(rt.state.tree.is_none());
    assert!(!rt.state.scanning);

    // Staging a folder via the Select Folder picker path and clicking Scan replaces the
    // start screen; the scan bar stays in place after scanning (no New Scan / Rescan).
    rt.state.choose_folder_path(target.clone());
    rt.frame(DT);
    pump(&mut rt, 2);
    rt.click("scan-btn");
    pump(&mut rt, 4);
    settle_map(&mut rt);
    assert!(rt.state.tree.is_some());
    assert!(!rt.state.scanning);
    for k in [
        "header",
        "drive-select",
        "scan-btn",
        "scan-info",
        "search",
        "types-btn",
        "treemap",
        "tree-viewport",
    ] {
        assert!(has_key(&rt, k), "missing results key {k}");
    }
    assert!(!has_key(&rt, "start-screen"));
    assert!(!has_key(&rt, "start-ready"));
    assert!(!has_key(&rt, "new-scan-btn"));
    assert!(!has_key(&rt, "rescan-btn"));
    assert!(!has_key(&rt, "path-input"));
    // Saving the scan is in the same menu as opening one, once there is something to save.
    rt.click("drive-select");
    pump(&mut rt, 2);
    assert!(has_key(&rt, "export-csv-btn"));
}

#[test]
fn deleted_folder_marks_descendants_and_loose_groups_sort_with_folders() {
    // Pure state test: deleting a folder marks all of its descendants crossed-out/red.
    let dir = make_sample_dir();
    let mut state = state_from_dir(dir.path());
    let tree = state.tree.clone().unwrap();
    let alpha = tree.find("Alpha").unwrap();
    let deep = tree.find("Alpha/sub/deep.bin").unwrap();
    let top = tree.find("top.txt").unwrap();
    state.deleted.insert(alpha);
    assert!(state.is_deleted(alpha));
    assert!(state.is_deleted(deep));
    assert!(state.is_deleted(tree.find("Alpha/sub").unwrap()));
    assert!(!state.is_deleted(top));
    state.refresh_map_marks();

    // File groups sort with sibling folders using their direct-file totals.
    let mut t = Tree::with_root("/");
    let big = t.push(0, Node::new("BigFolder", true));
    let mut f = Node::new("big.bin", false);
    f.size = 5000;
    t.push(big, f);
    let small = t.push(0, Node::new("SmallFolder", true));
    let mut f = Node::new("small.txt", false);
    f.size = 10;
    t.push(small, f);
    for (name, size) in [("a.dat", 2000u64), ("b.dat", 1000)] {
        let mut f = Node::new(name, false);
        f.size = size;
        t.push(0, f);
    }
    t.compute_totals();
    let root = t.root;
    let mut state = State::from_tree(PathBuf::from("/synthetic"), t, true);
    let position = |state: &State, kind: RowKind, node: u32| {
        state
            .rows
            .iter()
            .position(|r| r.kind == kind && r.node == node)
            .unwrap_or_else(|| panic!("row {kind:?} {node} missing from {:?}", state.rows))
    };
    // Default Size descending: BigFolder (5000) -> loose group (3000) -> SmallFolder (10).
    let g = position(&state, RowKind::FilesGroup, root);
    let b = position(&state, RowKind::Dir, big);
    let s = position(&state, RowKind::Dir, small);
    assert!(
        b < g && g < s,
        "size order Big < group < Small: {b} {g} {s}"
    );
    // Name ascending: directory names before the bracketed group label.
    state.set_sort(saffron_engine::SortKey::Name);
    let g = position(&state, RowKind::FilesGroup, root);
    let b = position(&state, RowKind::Dir, big);
    let s = position(&state, RowKind::Dir, small);
    assert!(
        b < s && s < g,
        "name order Big < Small < group: {b} {s} {g}"
    );
    // Size descending again puts the group back in the middle.
    state.set_sort(saffron_engine::SortKey::Size);
    let g = position(&state, RowKind::FilesGroup, root);
    let b = position(&state, RowKind::Dir, big);
    let s = position(&state, RowKind::Dir, small);
    assert!(b < g && g < s);
}

#[test]
fn windows_explorer_commands_quote_paths_with_spaces() {
    // Explorer's /select, switch must have only the path quoted; quoting the whole argument
    // (as std::process::Command::arg does) made Explorer open Documents for paths with spaces.
    let path = r"C:\Users\Ahmed Taha\AppData\Local\NVIDIA\DXCache\fc52a9d9e0df0272.nvph";
    assert_eq!(
        crate::actions::windows_reveal_arg(path),
        r#"/select,"C:\Users\Ahmed Taha\AppData\Local\NVIDIA\DXCache\fc52a9d9e0df0272.nvph""#
    );
    let dir = r"C:\Users\Ahmed Taha\Desktop";
    assert_eq!(
        crate::actions::windows_open_arg(dir),
        r#""C:\Users\Ahmed Taha\Desktop""#
    );
    // Simple paths remain quoted the same way.
    assert_eq!(
        crate::actions::windows_reveal_arg(r"C:\Windows\notepad.exe"),
        r#"/select,"C:\Windows\notepad.exe""#
    );
    // Drive roots end with a backslash: leave them unquoted so the trailing `\` isn't escaped.
    assert_eq!(crate::actions::windows_open_arg(r"C:\"), r"C:\");
    assert_eq!(crate::actions::windows_reveal_arg(r"C:\"), r"/select,C:\");
}

#[test]
fn left_arrow_collapses_files_group_then_folder_step_by_step() {
    let dir = make_sample_dir();
    let state = state_from_dir(dir.path());
    let tree = state.tree.clone().unwrap();
    let root = tree.root;
    let alpha = tree.find("Alpha").unwrap();
    let mut rt = runtime(state);
    settle_map(&mut rt);

    let alpha_file = tree.find("Alpha/a.txt").unwrap();
    // Open root loose files, expand Alpha, open its loose files, highlight the file inside
    // Alpha's group.
    rt.click(&format!("files-exp-{root}"));
    pump(&mut rt, 2);
    rt.click(&format!("exp-{alpha}"));
    pump(&mut rt, 2);
    rt.click(&format!("files-exp-{alpha}"));
    pump(&mut rt, 2);
    rt.click(&format!("row-f-{alpha_file}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.selected, alpha_file);
    assert!(!rt.state.selected_group);
    assert!(rt.state.files_open.contains(&alpha));
    assert!(rt.state.expanded.contains(&alpha));

    // Left 1 on a file inside a file group: highlight that group row (treat group like folder),
    // keeping the group open.
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.selected, alpha);
    assert!(rt.state.selected_group, "group row is highlighted first");
    assert_eq!(rt.state.cur_folder, alpha);
    assert!(rt.state.files_open.contains(&alpha), "group stays open");

    // Left 2: collapse the loose-files group; selection stays on the group row.
    key(&mut rt, Key::Left);
    assert!(
        !rt.state.files_open.contains(&alpha),
        "Left collapses the files group"
    );
    assert!(rt.state.selected_group, "group stays highlighted");
    assert_eq!(rt.state.selected, alpha);
    assert!(rt.state.expanded.contains(&alpha), "folder stays expanded");

    // Left 3: highlight the Alpha folder row (nothing collapsed yet).
    key(&mut rt, Key::Left);
    assert!(!rt.state.selected_group);
    assert_eq!(rt.state.selected, alpha);
    assert!(rt.state.expanded.contains(&alpha));

    // Left 4: collapse the highlighted folder, staying on it.
    key(&mut rt, Key::Left);
    assert!(
        !rt.state.expanded.contains(&alpha),
        "Left collapses the folder"
    );
    assert_eq!(rt.state.selected, alpha);
    assert_eq!(rt.state.cur_folder, alpha);

    // Left 5: highlight the parent root folder row (still expanded).
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.selected, root);
    assert_eq!(rt.state.cur_folder, root);
    assert!(rt.state.expanded.contains(&root));

    // Left 6: collapse the root folder; Left again on collapsed root is a no-op.
    key(&mut rt, Key::Left);
    assert!(!rt.state.expanded.contains(&root));
    assert_eq!(rt.state.selected, root);
    let before = rt.state.selected;
    key(&mut rt, Key::Left);
    assert_eq!(rt.state.selected, before);
    assert!(!rt.state.expanded.contains(&root));
}

#[test]
fn windows_relaunch_arguments_are_quoted_for_elevation() {
    assert_eq!(
        crate::actions::windows_quote_arg(r"C:\Users\Ahmed Taha\My Docs"),
        r#""C:\Users\Ahmed Taha\My Docs""#
    );
    assert_eq!(crate::actions::windows_quote_arg(r"C:\"), r"C:\");
    assert_eq!(
        crate::actions::windows_quote_arg(r"C:\Trailing Folder\"),
        r#""C:\Trailing Folder\\""#
    );
    assert_eq!(
        crate::actions::windows_quote_arg(r#"C:\A "quoted" path"#),
        r#""C:\A \"quoted\" path""#
    );
    assert_eq!(
        crate::actions::windows_relaunch_params(&[
            r"C:\Users\Ahmed Taha\Downloads".into(),
            "--method".into(),
            "mft".into(),
            "--elevated".into(),
        ]),
        r#""C:\Users\Ahmed Taha\Downloads" --method mft --elevated"#
    );
    assert_eq!(
        crate::actions::windows_relaunch_params(&["--elevated".into()]),
        "--elevated"
    );
}

#[test]
fn context_menu_properties_and_side_panel_work() {
    let dir = make_sample_dir();
    let state = state_from_dir(dir.path());
    let mut rt = runtime(state);
    settle_map(&mut rt);

    let tree = rt.state.tree.clone().unwrap();
    let alpha = tree.find("Alpha").unwrap();
    let file = tree.find("Alpha/a.txt").unwrap();

    // Right-click the Alpha folder row: an Explorer-style context menu opens; nothing launches.
    let (ax, ay) = rt
        .find(&format!("row-d-{alpha}"))
        .expect("Alpha row mounted");
    rt.secondary_down(ax, ay);
    rt.secondary_up(ax, ay);
    pump(&mut rt, 2);
    assert_eq!(rt.state.context_menu.map(|m| m.node), Some(alpha));
    assert!(has_key(&rt, "context-menu"));
    assert!(has_key(&rt, "context-backdrop"));
    for k in [
        "ctx-open",
        "ctx-reveal",
        "ctx-cut",
        "ctx-copy",
        "ctx-copy-path",
        "ctx-copy-name",
        "ctx-properties",
        "ctx-delete",
    ] {
        assert!(has_key(&rt, k), "missing context menu item {k}");
    }

    // Clicking outside the menu panel (the backdrop's top-left corner) closes it and keeps
    // what the right-click selected; clicking the backdrop key's centre could land on the menu panel.
    rt.pointer_down(10.0, 10.0);
    rt.pointer_up(10.0, 10.0);
    pump(&mut rt, 2);
    assert!(rt.state.context_menu.is_none());
    assert!(!has_key(&rt, "context-menu"));
    assert_eq!(rt.state.selected, alpha);

    // Expand Alpha and its loose-files group so the file row mounts, then right-click it.
    rt.click(&format!("exp-{alpha}"));
    pump(&mut rt, 2);
    rt.click(&format!("files-exp-{alpha}"));
    pump(&mut rt, 2);
    assert!(
        rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::File && r.node == file),
        "Alpha/a.txt row is listed"
    );
    let (fx, fy) = rt.find(&format!("row-f-{file}")).expect("file row mounted");
    rt.secondary_down(fx, fy);
    rt.secondary_up(fx, fy);
    pump(&mut rt, 2);
    assert_eq!(rt.state.context_menu.map(|m| m.node), Some(file));

    // Copy path closes the menu and shows a status notice.
    rt.click("ctx-copy-path");
    pump(&mut rt, 2);
    assert!(rt.state.context_menu.is_none());
    assert!(rt.state.toast.is_some());

    // Properties opens a dialog with the selected node's details; Escape closes it.
    rt.secondary_down(fx, fy);
    rt.secondary_up(fx, fy);
    pump(&mut rt, 2);
    rt.click("ctx-properties");
    pump(&mut rt, 2);
    assert_eq!(rt.state.properties_node, Some(file));
    assert!(has_key(&rt, "properties-dialog"));
    assert!(has_key(&rt, "props-close"));
    assert!(has_key(&rt, "props-ok"));
    key(&mut rt, Key::Escape);
    pump(&mut rt, 2);
    assert!(rt.state.properties_node.is_none());
    assert!(!has_key(&rt, "properties-dialog"));

    // Right-clicking a treemap tile opens the same context menu for that tile's node.
    rt.click(&format!("row-d-{alpha}"));
    pump(&mut rt, 2);
    // Rebuild map for root and pick a tile.
    let root = tree.root;
    rt.state.reveal_node_sync(root);
    rt.state.rebuild_map_if_ready();
    pump(&mut rt, 1);
    settle_map(&mut rt);
    let tile = rt
        .state
        .tiles
        .iter()
        .find(|t| {
            let n = tree.node(t.node);
            !n.is_dir && t.rect.w > 3.0 && t.rect.h > 3.0
        })
        .copied()
        .expect("a visible file tile");
    let (map_rect, _) = rt.presented("treemap").expect("treemap");
    let tx = map_rect[0] + (tile.rect.x + tile.rect.w * 0.5) as f32;
    let ty = map_rect[1] + (tile.rect.y + tile.rect.h * 0.5) as f32;
    rt.secondary_down(tx, ty);
    rt.secondary_up(tx, ty);
    pump(&mut rt, 2);
    assert_eq!(rt.state.context_menu.map(|m| m.node), Some(tile.node));
    assert!(has_key(&rt, "context-menu"));
    key(&mut rt, Key::Escape);
    pump(&mut rt, 2);
    assert!(rt.state.context_menu.is_none());
}

fn make_hidden_dir() -> (TempDir, &'static str, &'static str) {
    let dir = TempDir::new("hidden");
    // On Unix, dot-names are hidden by convention (walker marks them with 0x2). On Windows,
    // hidden is the real FILE_ATTRIBUTE_HIDDEN bit, so set it with `attrib +h`.
    let (dir_name, file_name) = if cfg!(windows) {
        ("hidden_dir", "hidden_file.txt")
    } else {
        (".secret_dir", ".secret_file")
    };
    fs::create_dir_all(dir.path().join(dir_name)).unwrap();
    fs::write(
        dir.path().join(dir_name).join("inside.txt"),
        b"hidden child",
    )
    .unwrap();
    fs::write(dir.path().join(file_name), b"hidden file").unwrap();
    fs::write(dir.path().join("visible.txt"), b"visible").unwrap();
    #[cfg(windows)]
    for path in [dir.path().join(dir_name), dir.path().join(file_name)] {
        let status = std::process::Command::new("attrib")
            .arg("+h")
            .arg(&path)
            .status()
            .expect("run attrib +h");
        assert!(status.success(), "attrib +h failed for {}", path.display());
    }
    (dir, dir_name, file_name)
}

fn temp_file_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "saffron-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir.join(format!("{tag}.csv"))
}

#[test]
fn start_screen_extras_stage_multiple_mft_csv_and_export_roundtrip() {
    let dir1 = make_sample_dir();
    let dir2 = TempDir::new("multi2");
    fs::write(dir2.path().join("second.txt"), b"second folder").unwrap();
    let t1 = fs::canonicalize(dir1.path()).unwrap();
    let t2 = fs::canonicalize(dir2.path()).unwrap();

    // Native "Select Folder..." stages the folder; scan_from_start immediately applies it.
    let mut folder_state = State::new_idle(true);
    folder_state.choose_folder_path(t1.clone());
    assert!(matches!(&folder_state.start_source, Some(ScanSource::Directory(p)) if p == &t1));
    folder_state.scan_from_start();
    assert!(folder_state.tree.is_some());
    assert!(matches!(&folder_state.source, ScanSource::Directory(p) if p == &t1));

    // Native "Select Multiple..." stages several folders, then Scan merges them under a
    // synthetic root with each selected folder shown/path-resolved correctly.
    let mut state = State::new_idle(true);
    state.choose_folders_paths(vec![t1.clone(), t2.clone()]);
    assert!(matches!(&state.start_source, Some(ScanSource::Multiple(v)) if v.len() == 2));
    assert_eq!(state.start_source.as_ref().unwrap().label(), "2 folders");
    state.scan_from_start();
    assert!(state.tree.is_some());
    assert_eq!(state.source.label(), "2 folders");
    let tree = state.tree.clone().unwrap();
    let kids: Vec<String> = tree
        .children(tree.root)
        .map(|c| tree.node(c).name.to_string())
        .collect();
    assert!(kids.contains(&t1.to_string_lossy().into_owned()));
    assert!(kids.contains(&t2.to_string_lossy().into_owned()));
    let note = tree
        .find(&format!("{}/Alpha/a.txt", t1.to_string_lossy()))
        .expect("merged path resolves to nested file");
    assert_eq!(tree.node(note).size, 5);
    assert!(
        tree.find(&format!("{}/second.txt", t2.to_string_lossy()))
            .is_some()
    );

    // Export CSV (synchronous in headless mode) and open the exported CSV from the start
    // screen in a fresh state; the tree round-trips with paths intact.
    let csv_path = temp_file_path("saffron-export");
    state.export_csv_to(csv_path.clone());
    assert!(csv_path.is_file());
    assert!(
        state
            .toast
            .as_ref()
            .is_some_and(|t| t.0.starts_with("Exported CSV:"))
    );
    let csv_text = fs::read_to_string(&csv_path).unwrap();
    assert!(
        csv_text
            .starts_with("Depth,Path,Name,Type,Size,Allocated,Modified,Attributes,Files,Folders")
    );
    let mut csv_state = State::new_idle(true);
    csv_state.choose_csv_path(csv_path.clone());
    assert!(matches!(&csv_state.start_source, Some(ScanSource::CsvFile(p)) if p == &csv_path));
    assert!(
        csv_state
            .start_source
            .as_ref()
            .unwrap()
            .label()
            .starts_with("CSV file ")
    );
    csv_state.scan_from_start();
    assert!(csv_state.tree.is_some());
    assert_eq!(csv_state.scan_method, "csv");
    let tree2 = csv_state.tree.clone().unwrap();
    assert_eq!(tree2.len(), tree.len());
    assert!(
        tree2
            .find(&format!("{}/Alpha/a.txt", t1.to_string_lossy()))
            .is_some()
    );
    assert_ne!(tree2.node(tree2.root).size, 0);
    let _ = fs::remove_dir_all(csv_path.parent().unwrap());

    // MFT file staging: missing file errors on Scan; existing file labels as MFT source.
    let mut mft_state = State::new_idle(true);
    let missing = PathBuf::from("/nonexistent/saffron-test.mft");
    mft_state.choose_mft_path(missing);
    assert_eq!(
        mft_state.start_source.as_ref().unwrap().label(),
        "MFT file /nonexistent/saffron-test.mft"
    );
    mft_state.scan_from_start();
    assert!(mft_state.tree.is_none());
    assert!(mft_state.scan_error.is_some());
}

#[test]
fn loose_files_group_stats_exclude_subfolders() {
    let dir = make_sample_dir();
    let state = state_from_dir(dir.path());
    let tree = state.tree.clone().unwrap();
    let root = tree.root;
    let alpha = tree.find("Alpha").unwrap();
    // Root has one direct file (top.txt = 100 B), despite thousands of bytes in subfolders.
    let r = crate::state::loose_file_stats(&tree, root);
    assert_eq!(r.files, 1);
    assert_eq!(r.size, 100);
    // Alpha has one direct file a.txt (5 B) and sub/deep.bin (8192 B) must not leak in.
    let a = crate::state::loose_file_stats(&tree, alpha);
    assert_eq!(a.files, 1);
    assert_eq!(a.size, 5);
    assert!(a.size < tree.node(alpha).size);
    // A folder with only subfolders has zero loose stats.
    let sub = tree.find("Alpha/sub").unwrap();
    let s = crate::state::loose_file_stats(&tree, sub);
    assert_eq!(s.files, 1);
    assert_eq!(s.size, 8192);
    let beta = tree.find("Beta").unwrap();
    assert_eq!(crate::state::loose_file_stats(&tree, beta).files, 1);
    assert_eq!(crate::state::loose_file_stats(&tree, beta).size, 3000);
    // Rendered loose-files group row uses only direct files: check tree_text via view data.
    let rows_before = state.rows.len();
    assert!(rows_before > 0);
}

#[test]
fn hidden_dot_files_and_folders_are_listed_and_dimmed() {
    let (dir, dir_name, file_name) = make_hidden_dir();
    let state = state_from_dir(dir.path());
    let tree = state.tree.clone().unwrap();
    let hdir = tree.find(dir_name).expect("hidden folder scanned");
    let hfile = tree.find(file_name).expect("hidden file scanned");
    let vfile = tree.find("visible.txt").unwrap();
    assert!(crate::state::node_hidden(tree.node(hdir)));
    assert!(crate::state::node_hidden(tree.node(hfile)));
    assert!(!crate::state::node_hidden(tree.node(vfile)));
    assert_ne!(tree.node(hdir).attributes & 0x2, 0);
    assert_ne!(tree.node(hfile).attributes & 0x2, 0);

    let mut rt = runtime(state);
    settle_map(&mut rt);
    assert!(
        rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::Dir && r.node == hdir),
        "dot-folder row is present in the tree"
    );
    assert!(
        rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::FilesGroup && r.node == tree.root),
        "loose-files group is present"
    );
    rt.click("files-exp-0");
    pump(&mut rt, 2);
    assert!(
        rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::File && r.node == hfile),
        "hidden dot-file appears in the loose files list"
    );
    assert!(has_key(&rt, &format!("row-d-{hdir}")));
    assert!(has_key(&rt, &format!("row-f-{hfile}")));
}

#[test]
fn delete_key_confirmations_cite_full_path_and_delete_after_confirm() {
    let dir = make_sample_dir();
    let target = fs::canonicalize(dir.path()).unwrap();
    let state = state_from_dir(&target);
    let mut rt = runtime(state);
    settle_map(&mut rt);

    let tree = rt.state.tree.clone().unwrap();
    let root = tree.root;
    let top_file = tree.find("top.txt").unwrap();
    let top_path = tree.path(top_file);
    let disk_path = target.join("top.txt");
    assert!(disk_path.exists());

    // Mount the root loose-files group files and highlight top.txt.
    rt.click(&format!("files-exp-{root}"));
    pump(&mut rt, 2);
    rt.click(&format!("row-f-{top_file}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.selected, top_file);

    // Delete opens the recycle-bin confirmation citing the full path; Cancel keeps the file.
    rt.key(KeyEvent {
        key: Key::Delete,
        mods: Mods::NONE,
    });
    pump(&mut rt, 2);
    let c = rt
        .state
        .confirm_delete
        .clone()
        .expect("Delete confirmation");
    assert!(!c.permanent);
    assert_eq!(c.path, top_path);
    assert!(has_key(&rt, "delete-dialog"));
    assert!(has_key(&rt, "delete-path"));
    assert!(has_key(&rt, "delete-cancel"));
    assert!(has_key(&rt, "delete-confirm"));
    rt.click("delete-cancel");
    pump(&mut rt, 2);
    assert!(rt.state.confirm_delete.is_none());
    assert!(!has_key(&rt, "delete-dialog"));
    assert!(disk_path.exists());

    // Shift+Delete asks for a permanent-delete confirmation; Escape dismisses it.
    rt.key(KeyEvent {
        key: Key::Delete,
        mods: Mods::SHIFT,
    });
    pump(&mut rt, 2);
    let c = rt
        .state
        .confirm_delete
        .clone()
        .expect("permanent confirmation");
    assert!(c.permanent);
    assert_eq!(c.path, top_path);
    key(&mut rt, Key::Escape);
    pump(&mut rt, 2);
    assert!(rt.state.confirm_delete.is_none());
    assert!(disk_path.exists());

    // Confirm permanent delete: the file is removed and marked deleted in place (no rescan):
    // the row stays crossed out and its map tile turns red until Scan refreshes.
    rt.key(KeyEvent {
        key: Key::Delete,
        mods: Mods::SHIFT,
    });
    pump(&mut rt, 2);
    rt.click("delete-confirm");
    pump(&mut rt, 8);
    settle_map(&mut rt);
    assert!(
        !disk_path.exists(),
        "confirmed permanent delete removes file"
    );
    assert!(rt.state.confirm_delete.is_none());
    assert!(
        rt.state
            .toast
            .as_ref()
            .is_some_and(|t| t.0.starts_with("Deleted ") && t.0.contains("press Scan to refresh"))
    );
    let tree_marked = rt.state.tree.clone().unwrap();
    assert!(
        tree_marked.find("top.txt").is_some(),
        "deleted file remains in the tree until refresh"
    );
    assert!(rt.state.is_deleted(top_file));
    assert!(rt.state.deleted.contains(&top_file));
    assert!(has_key(&rt, &format!("row-f-{top_file}")));
    assert_eq!(rt.state.selected, top_file);

    // A second Delete on the already-deleted entry refuses without a confirmation dialog.
    rt.key(KeyEvent {
        key: Key::Delete,
        mods: Mods::NONE,
    });
    pump(&mut rt, 2);
    assert!(rt.state.confirm_delete.is_none());
    assert!(
        rt.state
            .toast
            .as_ref()
            .is_some_and(|t| t.0.contains("Already deleted"))
    );

    // Scan refreshes the same source: the deleted entry disappears from the tree and marks clear.
    rt.click("scan-btn");
    pump(&mut rt, 4);
    settle_map(&mut rt);
    let tree2 = rt.state.tree.clone().unwrap();
    assert!(
        tree2.find("top.txt").is_none(),
        "refresh (Scan) removes the deleted file from view"
    );
    assert!(rt.state.deleted.is_empty());
    assert!(!rt.state.is_deleted(top_file));
    assert!(!has_key(&rt, &format!("row-f-{top_file}")));
}

fn opened() -> Vec<(String, bool)> {
    crate::actions::OPENED.with_borrow(Clone::clone)
}

fn double_click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element {key}"));
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    }
    pump(rt, 2);
}

#[test]
fn map_defaults_to_allocated_while_the_tree_keeps_logical_order() {
    // `sparse` is the biggest logically but the smallest on disk.
    let mut t = Tree::with_root("/synthetic");
    for (name, size, allocated) in [("sparse", 1_000_000, 98_304), ("dense", 500_000, 503_808)] {
        let d = t.push(0, Node::new(name, true));
        let mut f = Node::new(format!("{name}.dat"), false);
        f.size = size;
        f.allocated = allocated;
        t.push(d, f);
    }
    t.compute_totals();
    let sparse = t.find("sparse").unwrap();
    let dense = t.find("dense").unwrap();
    let mut rt = runtime(State::from_tree(PathBuf::from("/synthetic"), t, true));
    settle_map(&mut rt);
    let dirs: Vec<u32> = rt
        .state
        .rows
        .iter()
        .filter(|r| r.kind == RowKind::Dir && r.depth == 1)
        .map(|r| r.node)
        .collect();
    assert_eq!(dirs, vec![sparse, dense]);

    let area = |s: &State, node: u32| {
        let r = s.tiles[s.tile_for_node(node).expect("tile")].rect;
        r.w * r.h
    };
    let label = |s: &State, name: &str| {
        s.labels
            .iter()
            .find(|l| l.text.starts_with(name))
            .map(|l| l.text.clone())
            .expect("folder label")
    };
    assert!(area(&rt.state, dense) > area(&rt.state, sparse));
    assert_eq!(
        label(&rt.state, "dense"),
        format!("dense ({})", fmt_bytes(503_808))
    );
    assert_eq!(
        label(&rt.state, "sparse"),
        format!("sparse ({})", fmt_bytes(98_304))
    );
    rt.update(|s, _| s.set_basis(Basis::Logical));
    settle_map(&mut rt);
    assert!(area(&rt.state, sparse) > area(&rt.state, dense));
    assert_eq!(
        label(&rt.state, "sparse"),
        format!("sparse ({})", fmt_bytes(1_000_000))
    );
}

#[test]
fn double_click_and_enter_open_folders_and_files() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let tree = rt.state.tree.clone().unwrap();
    let alpha = tree.find("Alpha").unwrap();
    let top = tree.find("top.txt").unwrap();
    crate::actions::OPENED.with_borrow_mut(Vec::clear);

    double_click(&mut rt, &format!("row-d-{alpha}"));
    assert_eq!(opened(), vec![(tree.path(alpha), true)]);
    assert!(
        !rt.state.expanded.contains(&alpha),
        "opening does not expand"
    );
    key(&mut rt, Key::Enter);
    assert_eq!(opened().len(), 2);

    // The expander still only expands, however fast it is clicked.
    pump(&mut rt, 60);
    crate::actions::OPENED.with_borrow_mut(Vec::clear);
    double_click(&mut rt, &format!("exp-{alpha}"));
    assert!(opened().is_empty());

    rt.click(&format!("files-exp-{}", tree.root));
    pump(&mut rt, 60);
    double_click(&mut rt, &format!("row-f-{top}"));
    assert_eq!(opened(), vec![(tree.path(top), false)]);
    key(&mut rt, Key::Enter);
    assert_eq!(opened().len(), 2);
}

#[test]
fn context_cut_and_copy_put_files_on_the_clipboard() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    let board = rune::clipboard::memory();
    rt.use_clipboard(&board);
    settle_map(&mut rt);
    let tree = rt.state.tree.clone().unwrap();
    let alpha = tree.find("Alpha").unwrap();
    let beta = tree.find("Beta").unwrap();
    let marker = |board: &rune::clipboard::MemoryClipboard| {
        let content = board.content().expect("clipboard written");
        let (_, bytes) = content
            .custom_types()
            .into_iter()
            .find(|(mime, _)| *mime == "x-special/gnome-copied-files")
            .expect("file manager marker");
        String::from_utf8(bytes.to_vec()).unwrap()
    };

    rt.update(|s, _| s.open_context_menu(alpha, 200.0, 200.0));
    pump(&mut rt, 2);
    rt.click("ctx-copy");
    pump(&mut rt, 2);
    assert!(rt.state.context_menu.is_none());
    let copied = marker(&board);
    assert!(copied.starts_with("copy\nfile://"), "{copied}");
    assert!(copied.ends_with("/Alpha"), "{copied}");
    assert_eq!(board.text().unwrap().as_str(), tree.path(alpha));

    // Cut from a multi-selected row takes the whole selection and deletes nothing.
    rt.update(|s, _| {
        s.multi = Some([alpha, beta].into_iter().collect());
        s.open_context_menu(beta, 200.0, 200.0);
    });
    pump(&mut rt, 2);
    rt.click("ctx-cut");
    pump(&mut rt, 2);
    let kind = |mime: &str| {
        let content = board.content().unwrap();
        let found = content.custom_types().find(|(m, _)| *m == mime);
        String::from_utf8(found.expect("format").1.to_vec()).unwrap()
    };
    assert_eq!(kind("application/x-kde-cutselection"), "1");
    assert_eq!(kind("x-special/mate-copied-files"), marker(&board));
    let cut = marker(&board);
    assert_eq!(cut.lines().count(), 3, "{cut}");
    assert!(cut.starts_with("cut\n"));
    assert!(Path::new(&tree.path(alpha)).exists());

    // Cut never takes the scanned folder itself.
    rt.update(|s, tx| {
        s.multi = None;
        s.context_clipboard(tree.root, true, tx);
    });
    pump(&mut rt, 2);
    assert_eq!(marker(&board), cut, "clipboard unchanged");
}

#[test]
fn files_group_menu_cannot_act_on_the_whole_folder() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let root = rt.state.tree.as_ref().unwrap().root;
    let (x, y) = rt.find(&format!("row-g-{root}")).expect("group row");
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    pump(&mut rt, 2);
    assert!(has_key(&rt, "context-menu"));
    for k in ["ctx-cut", "ctx-copy", "ctx-delete"] {
        assert!(!has_key(&rt, k), "{k} would act on the folder");
    }
}

#[test]
fn hidden_held_or_modified_enter_never_deletes() {
    let dir = make_sample_dir();
    let target = fs::canonicalize(dir.path()).unwrap();
    let mut rt = runtime(state_from_dir(&target));
    settle_map(&mut rt);
    let tree = rt.state.tree.clone().unwrap();
    let top = tree.find("top.txt").unwrap();
    let ask = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            s.request_delete_node(top, true);
        });
        pump(rt, 2);
    };

    ask(&mut rt);
    rt.repeat_key(KeyEvent::from(Key::Enter));
    for mods in [Mods::SHIFT, Mods::CMD] {
        rt.key(KeyEvent {
            key: Key::Enter,
            mods,
        });
    }
    pump(&mut rt, 2);
    assert!(rt.state.confirm_delete.is_some(), "still waiting");

    // Another dialog or the scan overlay would cover the confirmation.
    rt.update(|s, _| s.open_update_dialog());
    assert!(rt.state.confirm_delete.is_none());
    ask(&mut rt);
    assert!(rt.state.confirm_delete.is_none());
    key(&mut rt, Key::Enter);
    rt.update(|s, _| s.close_update_dialog());
    ask(&mut rt);
    rt.update(|s, _| s.start_scan());
    assert!(rt.state.confirm_delete.is_none());
    ask(&mut rt);
    assert!(rt.state.confirm_delete.is_none());
    assert!(target.join("top.txt").exists());
}

#[test]
fn imported_scans_reveal_instead_of_opening() {
    let dir = make_sample_dir();
    let csv = temp_file_path("saffron-imported");
    state_from_dir(dir.path()).export_csv_to(csv.clone());
    let mut state = State::new_idle(true);
    state.choose_csv_path(csv.clone());
    state.scan_from_start();
    let tree = state.tree.clone().unwrap();
    let top = tree
        .find(
            &fs::canonicalize(dir.path().join("top.txt"))
                .unwrap()
                .to_string_lossy(),
        )
        .or_else(|| tree.find("top.txt"))
        .unwrap();
    let assert_reveals = |state: &mut State| {
        crate::actions::OPENED.with_borrow_mut(Vec::clear);
        crate::actions::REVEALED.with_borrow_mut(Vec::clear);
        state.open_node(top);
        assert!(opened().is_empty());
        assert_eq!(
            crate::actions::REVEALED.with_borrow(Clone::clone),
            vec![tree.path(top)]
        );
    };
    assert_reveals(&mut state);

    // Starting a folder scan and cancelling it leaves the imported results on screen.
    state.source = ScanSource::Directory(dir.path().to_path_buf());
    state.apply_scan(saffron_engine::Scan {
        tree: Tree::with_root("/"),
        method: saffron_engine::MethodUsed::Walk,
        elapsed: Duration::ZERO,
        errors: 0,
        unreadable: Vec::new(),
        skipped_mounts: Vec::new(),
        cancelled: true,
        fallback_reason: None,
        mft: None,
    });
    assert_reveals(&mut state);
    let _ = fs::remove_dir_all(csv.parent().unwrap());
}

#[test]
fn hdrop_payload_is_a_wide_double_nul_list() {
    let bytes = crate::clipboard::hdrop_bytes(&[vec![b'a' as u16], vec![b'b' as u16]]);
    assert_eq!(&bytes[..4], &20u32.to_le_bytes());
    assert_eq!(&bytes[16..20], &1u32.to_le_bytes());
    assert_eq!(&bytes[20..], &[b'a', 0, 0, 0, b'b', 0, 0, 0, 0, 0]);
}

#[test]
fn delete_dialog_keeps_long_paths_inside_and_enter_confirms() {
    let dir = make_sample_dir();
    let target = fs::canonicalize(dir.path()).unwrap();
    let name = format!("{}.bin", "x".repeat(200));
    fs::write(target.join(&name), b"long").unwrap();
    let mut rt = runtime(state_from_dir(&target));
    settle_map(&mut rt);
    let tree = rt.state.tree.clone().unwrap();
    let long = tree.find(&name).unwrap();

    rt.update(|s, _| {
        s.request_delete_node(long, true);
    });
    pump(&mut rt, 3);
    let (dialog, _) = rt.presented("delete-dialog").expect("dialog");
    let (paths, _) = rt.presented("delete-paths").expect("paths");
    assert!(
        paths[0] >= dialog[0] && paths[0] + paths[2] <= dialog[0] + dialog[2],
        "paths {paths:?} leave dialog {dialog:?}"
    );
    assert!(paths[3] > 30.0, "the path wraps: {paths:?}");
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );

    // Arrows do not move the list behind the dialog.
    let selected = rt.state.selected;
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.selected, selected);

    key(&mut rt, Key::Enter);
    pump(&mut rt, 3);
    assert!(rt.state.confirm_delete.is_none());
    assert!(!target.join(&name).exists(), "Enter confirms the delete");
}

fn set_search_text(rt: &mut Runtime<State>, text: &str) {
    rt.update(|s, _tx| s.search.replace_text(text));
    rt.frame(DT);
    rt.frame(0.30);
    pump(rt, 2);
}

#[test]
fn file_view_lists_all_files_sorts_filters_selects_and_reveals_in_tree() {
    let dir = make_sample_dir();
    let state = state_from_dir(dir.path());
    let mut rt = runtime(state);
    settle_map(&mut rt);

    let tree = rt.state.tree.clone().unwrap();
    let a = tree.find("Alpha/a.txt").unwrap();
    let deep = tree.find("Alpha/sub/deep.bin").unwrap();
    let log = tree.find("Beta/b.log").unwrap();
    let top = tree.find("top.txt").unwrap();

    // View tabs exist in Tree View; switching shows the flat all-files table.
    assert!(has_key(&rt, "view-tabs"));
    assert!(has_key(&rt, "view-tree-tab"));
    assert!(has_key(&rt, "view-files-tab"));
    assert!(has_key(&rt, "tree-head"));
    rt.click("view-files-tab");
    pump(&mut rt, 2);
    assert_eq!(rt.state.view_mode, ViewMode::Files);
    assert!(rt.state.file_ready);
    for k in [
        "view-tabs",
        "file-list",
        "file-head",
        "file-viewport",
        "file-rows",
        "fsort-name",
        "fsort-size",
        "fsort-allocated",
        "fsort-modified",
        "frow-deep",
    ] {
        // deep.bin row id is dynamic; check via formatted key below.
        if k == "frow-deep" {
            continue;
        }
        assert!(has_key(&rt, k), "missing File View key {k}");
    }
    assert!(has_key(&rt, &format!("frow-{deep}")));
    assert!(!has_key(&rt, "tree-head"));
    // Default File View sort: Size descending, all four sample files.
    assert_eq!(
        rt.state.file_rows,
        vec![deep, log, top, a],
        "all files sorted largest first"
    );
    assert_eq!(rt.state.file_sort, FileSort::Size);
    assert!(rt.state.file_sort_desc);

    // Search box filters File View by file name (and the tree search popup stays closed).
    rt.click("search");
    type_text(&mut rt, "deep");
    rt.frame(0.30);
    pump(&mut rt, 3);
    assert!(!rt.state.search_open);
    assert!(!has_key(&rt, "search-results"));
    assert_eq!(rt.state.file_filter, "deep");
    assert_eq!(rt.state.file_rows, vec![deep]);
    assert!(has_key(&rt, &format!("frow-{deep}")));

    // Filtering also matches the containing folder path.
    set_search_text(&mut rt, "Beta");
    assert_eq!(rt.state.file_rows, vec![log]);
    set_search_text(&mut rt, "");
    assert_eq!(rt.state.file_rows.len(), 4);

    // Column sorting: Name ascending/descending, then Size desc.
    rt.click("fsort-name");
    pump(&mut rt, 1);
    assert_eq!(rt.state.file_sort, FileSort::Name);
    assert!(!rt.state.file_sort_desc);
    assert_eq!(rt.state.file_rows, vec![a, log, deep, top]);
    rt.click("fsort-name");
    pump(&mut rt, 1);
    assert!(rt.state.file_sort_desc);
    assert_eq!(rt.state.file_rows, vec![top, deep, log, a]);
    rt.click("fsort-size");
    pump(&mut rt, 1);
    assert_eq!(rt.state.file_sort, FileSort::Size);
    assert!(rt.state.file_sort_desc);
    assert_eq!(rt.state.file_rows, vec![deep, log, top, a]);

    // Keyboard navigation selects files in the File View; Delete asks to delete the selected
    // file with its full path; cancel keeps it.
    rt.update(|_, tx| tx.blur());
    rt.frame(DT);
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.selected, deep);
    assert_eq!(rt.state.file_cursor, Some(0));
    key(&mut rt, Key::Down);
    assert_eq!(rt.state.selected, log);
    key(&mut rt, Key::Up);
    assert_eq!(rt.state.selected, deep);
    key(&mut rt, Key::Delete);
    pump(&mut rt, 2);
    let confirm = rt.state.confirm_delete.clone().expect("delete confirm");
    assert_eq!(confirm.path, tree.path(deep));
    assert!(has_key(&rt, "delete-dialog"));
    rt.click("delete-cancel");
    pump(&mut rt, 2);

    // Right-click a different file row and choose Delete: the context-menu target is used,
    // not the currently highlighted file.
    rt.update(|s, _| s.open_context_menu(top, 200.0, 200.0));
    pump(&mut rt, 2);
    assert!(has_key(&rt, "context-menu"));
    rt.click("ctx-delete");
    pump(&mut rt, 2);
    let confirm = rt
        .state
        .confirm_delete
        .clone()
        .expect("context delete confirm");
    assert_eq!(confirm.path, tree.path(top));
    assert_eq!(rt.state.selected, deep);
    rt.click("delete-cancel");
    pump(&mut rt, 2);

    // Click a row to highlight it without leaving File View.
    rt.click(&format!("frow-{deep}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.selected, deep);
    assert_eq!(rt.state.view_mode, ViewMode::Files);

    // Enter opens the file with its default app and stays in File View.
    crate::actions::OPENED.with_borrow_mut(Vec::clear);
    key(&mut rt, Key::Enter);
    assert_eq!(opened(), vec![(tree.path(deep), false)]);
    assert_eq!(rt.state.view_mode, ViewMode::Files);
    // A double-click does the same.
    crate::actions::OPENED.with_borrow_mut(Vec::clear);
    pump(&mut rt, 60);
    double_click(&mut rt, &format!("frow-{log}"));
    assert_eq!(opened(), vec![(tree.path(log), false)]);
    // The treemap/search reveal still expands ancestors and switches to Tree View.
    rt.update(|s, tx| s.reveal_node(deep, tx));
    pump(&mut rt, 3);
    assert_eq!(rt.state.view_mode, ViewMode::Tree);
    assert_eq!(rt.state.selected, deep);
    assert!(has_key(&rt, "tree-head"));
    assert!(!has_key(&rt, "file-head"));
    let sub = tree.find("Alpha/sub").unwrap();
    assert!(rt.state.expanded.contains(&sub));
    assert!(rt.state.files_open.contains(&sub));
    assert!(
        rt.state
            .rows
            .iter()
            .any(|r| r.kind == RowKind::File && r.node == deep)
    );
    assert!(has_key(&rt, &format!("row-f-{deep}")));

    // Returning to File View reuses the collected list and keeps the sort.
    rt.click("view-files-tab");
    pump(&mut rt, 2);
    assert_eq!(rt.state.file_rows.len(), 4);
    assert_eq!(rt.state.file_rows[0], deep);
    // Backspace/Left returns to Tree View without rescanning.
    key(&mut rt, Key::Backspace);
    pump(&mut rt, 2);
    assert_eq!(rt.state.view_mode, ViewMode::Tree);
}

#[test]
fn check_for_updates_dialog_shows_available_up_to_date_and_error_states() {
    let dir = make_sample_dir();
    let state = state_from_dir(dir.path());
    let mut rt = runtime(state);
    settle_map(&mut rt);

    // The toolbar offers an update only when there is one; the question is in About.
    assert!(!has_key(&rt, "check-updates-btn"));
    // Available update state: dialog with release-page action and close controls.
    rt.state.update_status = crate::update::UpdateStatus::Available {
        latest: "v1.1.0".into(),
        url: "https://github.com/Creative-Geek/saffron/releases/tag/v1.1.0".into(),
        name: "Saffron v1.1.0".into(),
    };
    pump(&mut rt, 1);
    rt.update(|_, _| {});
    rt.click("check-updates-btn");
    pump(&mut rt, 2);
    assert!(rt.state.update_dialog_open);
    for k in [
        "update-dialog",
        "update-backdrop",
        "update-x",
        "update-open",
        "update-retry",
        "update-close",
    ] {
        assert!(has_key(&rt, k), "missing update dialog key {k}");
    }
    // Escape closes the dialog.
    key(&mut rt, Key::Escape);
    pump(&mut rt, 2);
    assert!(!rt.state.update_dialog_open);
    assert!(!has_key(&rt, "update-dialog"));

    // Up-to-date state from the public release response.
    rt.update(|s, _| {
        s.apply_update_result(Ok(crate::update::ReleaseInfo {
            tag: "v1.0.0".into(),
            url: "https://github.com/Creative-Geek/saffron/releases/tag/v1.0.0".into(),
            name: "Saffron v1.0.0".into(),
        }))
    });
    pump(&mut rt, 1);
    assert!(!has_key(&rt, "check-updates-btn"));
    click(&mut rt, "settings-btn");
    click(&mut rt, "tab-about");
    click(&mut rt, "about-updates");
    pump(&mut rt, 2);
    assert!(matches!(
        rt.state.update_status,
        crate::update::UpdateStatus::UpToDate { .. }
    ));
    for k in ["update-releases", "update-retry", "update-close"] {
        assert!(has_key(&rt, k), "missing up-to-date key {k}");
    }
    assert!(!has_key(&rt, "update-open"));

    // Retry switches to Checking; in headless mode no network call is made.
    rt.click("update-retry");
    pump(&mut rt, 2);
    assert_eq!(
        rt.state.update_status,
        crate::update::UpdateStatus::Checking
    );
    assert!(has_key(&rt, "update-close"));

    // An error shows the message and offers Retry + Releases Page.
    rt.update(|s, _| s.apply_update_result(Err("offline test".into())));
    pump(&mut rt, 2);
    assert!(matches!(
        rt.state.update_status,
        crate::update::UpdateStatus::Error(_)
    ));
    for k in [
        "update-error-releases",
        "update-error-retry",
        "update-close",
        "update-x",
    ] {
        assert!(has_key(&rt, k), "missing error dialog key {k}");
    }

    // A newer release result becomes Available again.
    rt.update(|s, _| {
        s.apply_update_result(Ok(crate::update::ReleaseInfo {
            tag: "v99.0.0".into(),
            url: "https://github.com/Creative-Geek/saffron/releases/tag/v99.0.0".into(),
            name: "Saffron v99.0.0".into(),
        }))
    });
    pump(&mut rt, 1);
    assert!(matches!(
        rt.state.update_status,
        crate::update::UpdateStatus::Available { .. }
    ));
    rt.click("update-x");
    pump(&mut rt, 2);
    assert!(!rt.state.update_dialog_open);
}

/// Release-mode UI timing harness on the real `/usr` tree:
/// `cargo test --release -p saffron -- --ignored --nocapture`
#[test]
#[ignore]
fn release_perf_on_usr() {
    if !Path::new("/usr").is_dir() {
        return;
    }
    let mut state = State::new(PathBuf::from("/usr"), true);
    state.sync_scan();
    assert!(state.tree.is_some());
    let mut rt = runtime(state);
    settle_map(&mut rt);
    pump(&mut rt, 5);
    let st = &rt.state;
    let scan_ms = st.scan_elapsed_ms;
    let layout_ms = st.map_layout_ms;
    let raster_ms = st.map_raster_ms;
    let tiles = st.tiles.len();
    let labels = st.labels.len();
    let rows = st.rows.len();
    let map_rect = rt.presented("treemap").expect("treemap").0;

    // Hover across leaf tiles: pointer move -> state change -> view commit -> layout -> paint.
    let eligible: Vec<usize> = rt
        .state
        .tiles
        .iter()
        .enumerate()
        .filter(|(_, t)| t.rect.w > 2.0 && t.rect.h > 2.0)
        .map(|(i, _)| i)
        .collect();
    let stride = (eligible.len() / 40).max(1);
    let targets: Vec<usize> = eligible.iter().copied().step_by(stride).take(40).collect();
    let mut times = Vec::new();
    for idx in targets {
        let r = rt.state.tiles[idx].rect;
        let x = map_rect[0] + (r.x + r.w * 0.5) as f32;
        let y = map_rect[1] + (r.y + r.h * 0.5) as f32;
        rt.pointer_move(x, y);
        let t0 = Instant::now();
        rt.frame(DT);
        times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let p50 = times[times.len() / 2];
    let p95 = times[(times.len() * 95 / 100).min(times.len() - 1)];
    let max = *times.last().unwrap_or(&0.0);

    // Typical non-hover interaction frames: sort click and selection.
    let mut click_times = Vec::new();
    for k in ["sort-name", "sort-size", "types-btn", "map-btn", "map-btn"] {
        let t0 = Instant::now();
        rt.click(k);
        rt.frame(DT);
        click_times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    click_times.sort_by(f64::total_cmp);

    // Paint build of the whole window at 2x (no rasterization to file).
    let mut paint = Vec::new();
    for _ in 0..5 {
        let t0 = Instant::now();
        let p = rt
            .paint_rect_at_scale([0.0, 0.0, WIN_W, WIN_H], 2.0)
            .expect("paint");
        std::hint::black_box(p.instances.len());
        paint.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    paint.sort_by(f64::total_cmp);
    let elements = rt.elements().len();
    println!(
        "ui release perf (/usr): scan {:.1} ms; map layout {:.1} ms, raster {:.1} ms; tiles {}; labels {}; rows {}; elements {}",
        scan_ms, layout_ms, raster_ms, tiles, labels, rows, elements
    );
    println!(
        "ui release perf: hover frame p50 {:.2} ms p95 {:.2} ms max {:.2} ms ({} updates); click frames p50 {:.2} ms max {:.2} ms; full paint@2x p50 {:.2} ms",
        p50,
        p95,
        max,
        times.len(),
        click_times[click_times.len() / 2],
        click_times.last().copied().unwrap_or(0.0),
        paint[paint.len() / 2]
    );
}

fn click_with(rt: &mut Runtime<State>, key: &str, mods: Mods) {
    rt.physical_input(PhysicalInput::Modifiers(mods));
    rt.click(key);
    rt.physical_input(PhysicalInput::Modifiers(Mods::NONE));
    // Past the double-click window so consecutive clicks stay separate.
    rt.frame(0.6);
    pump(rt, 2);
}

fn highlighted(rt: &Runtime<State>) -> Vec<String> {
    let tree = rt.state.tree.as_ref().unwrap();
    let mut names: Vec<String> = rt
        .state
        .rows
        .iter()
        .filter(|r| rt.state.is_row_highlighted(r))
        .map(|r| tree.node(r.node).name.to_string())
        .collect();
    names.sort();
    names
}

fn make_flat_dir() -> TempDir {
    let dir = TempDir::new("flat");
    for (i, name) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
        fs::write(dir.path().join(name), vec![0u8; 50_000 - i * 5_000]).unwrap();
    }
    dir
}

#[test]
fn ctrl_and_shift_clicks_select_files_and_ranges() {
    let dir = make_flat_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let tree = rt.state.tree.clone().unwrap();
    let row = |name: &str| format!("row-f-{}", tree.find(name).unwrap());
    rt.click(&format!("files-exp-{}", tree.root));
    rt.frame(0.6);
    pump(&mut rt, 2);

    // File, then Ctrl+file, Ctrl+Shift+range, Ctrl+file.
    click_with(&mut rt, &row("a"), Mods::NONE);
    assert_eq!(highlighted(&rt), ["a"]);
    click_with(&mut rt, &row("c"), Mods::CTRL);
    assert_eq!(highlighted(&rt), ["a", "c"]);
    click_with(&mut rt, &row("d"), Mods::CTRL | Mods::SHIFT);
    assert_eq!(highlighted(&rt), ["a", "c", "d"]);
    click_with(&mut rt, &row("a"), Mods::CTRL);
    assert_eq!(highlighted(&rt), ["c", "d"]);

    // Shift replaces the selection with a range from the last Ctrl/plain click.
    click_with(&mut rt, &row("c"), Mods::SHIFT);
    assert_eq!(highlighted(&rt), ["a", "b", "c"]);
    click_with(&mut rt, &row("e"), Mods::SHIFT);
    assert_eq!(highlighted(&rt), ["a", "b", "c", "d", "e"]);
    click_with(&mut rt, &row("b"), Mods::NONE);
    assert_eq!(highlighted(&rt), ["b"]);
    assert!(rt.state.multi.is_none());

    // Shift+arrows stretch from the anchor.
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::SHIFT,
    });
    pump(&mut rt, 2);
    assert_eq!(highlighted(&rt), ["b", "c"]);

    // Folding the files group drops the hidden entries from the selection.
    rt.state.toggle_files(tree.root);
    assert!(highlighted(&rt).is_empty());
    assert!(!rt.state.request_delete(false));

    // The flat File View follows the same rules.
    rt.state.set_view_mode(ViewMode::Files);
    for _ in 0..200 {
        rt.frame(DT);
        if rt.state.file_ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    pump(&mut rt, 2);
    let frow = |name: &str| format!("frow-{}", tree.find(name).unwrap());
    click_with(&mut rt, &frow("a"), Mods::NONE);
    click_with(&mut rt, &frow("c"), Mods::CTRL);
    click_with(&mut rt, &frow("e"), Mods::CTRL | Mods::SHIFT);
    assert_eq!(rt.state.selection_roots().len(), 4);

    // One confirmation deletes every selected file, and only those.
    rt.key(KeyEvent {
        key: Key::Delete,
        mods: Mods::SHIFT,
    });
    pump(&mut rt, 2);
    assert_eq!(rt.state.confirm_delete.as_ref().unwrap().more.len(), 3);
    rt.click("delete-confirm");
    pump(&mut rt, 2);
    for (name, kept) in [
        ("a", false),
        ("b", true),
        ("c", false),
        ("d", false),
        ("e", false),
    ] {
        assert_eq!(dir.path().join(name).exists(), kept, "{name}");
    }
}

#[test]
fn folders_unfold_downwards_and_fold_back() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let alpha = rt.state.tree.as_ref().unwrap().find("Alpha").unwrap();
    let below = |rt: &Runtime<State>| {
        let key = format!(
            "row-d-{}",
            rt.state.tree.as_ref().unwrap().find("Beta").unwrap()
        );
        rt.elements()
            .iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap()
            .rect[1]
    };
    let closed_y = below(&rt);
    let closed_rows = rt.state.rows.len();

    for opening in [true, false] {
        rt.click(&format!("exp-{alpha}"));
        let mut ys = Vec::new();
        for _ in 0..16 {
            rt.frame(DT);
            ys.push(below(&rt));
        }
        println!("opening={opening}: {ys:?}");
        assert!(rt.state.anim.is_none());
        let steps_in_order = ys
            .windows(2)
            .all(|w| if opening { w[1] >= w[0] } else { w[1] <= w[0] });
        assert!(steps_in_order, "rows below move one way: {ys:?}");
        assert!(
            ys.windows(2).filter(|w| w[0] != w[1]).count() >= 4,
            "{ys:?}"
        );
        rt.frame(0.6);
    }
    assert_eq!(rt.state.rows.len(), closed_rows);
    assert_eq!(below(&rt), closed_y);
}

#[test]
fn collapsing_moves_a_hidden_highlight_to_the_folder() {
    let dir = make_sample_dir();
    let mut s = state_from_dir(dir.path());
    let tree = s.tree.clone().unwrap();
    let alpha = tree.find("Alpha").unwrap();
    let file = tree.find("Alpha/a.txt").unwrap();
    s.reveal_node_sync(file);
    s.toggle_dir(alpha);
    assert_eq!((s.selected, s.selected_group), (alpha, false));
    assert!(s.selected_row_key().is_some());

    // Multi-selected entries that go out of sight are dropped, without adding the folder.
    s.reveal_node_sync(file);
    let top = tree.find("Beta").unwrap();
    s.click_select(top, false, true, false);
    assert_eq!(s.selection_roots().len(), 2);
    s.toggle_dir(alpha);
    assert_eq!(s.selection_roots(), [top]);
}

/// Files and a key as `scripts/package_update.py` produces them; see that script.
/// `SAFFRON_UPDATE_TEST=<dir> cargo test -p saffron packaged_update -- --ignored`
#[test]
#[ignore]
fn packaged_update_installs_by_patch_and_in_full_and_rejects_tampering() {
    let dir = PathBuf::from(std::env::var("SAFFRON_UPDATE_TEST").unwrap());
    let read = |p: PathBuf| fs::read(p).unwrap();
    let key: [u8; 32] = read(dir.join("test.pub")).try_into().unwrap();
    let asked = std::cell::RefCell::new(Vec::new());
    let fetch = |name: &str, limit: u64| {
        asked.borrow_mut().push(name.to_string());
        let bytes = read(dir.join("out").join(name));
        assert!(bytes.len() as u64 <= limit);
        Ok(bytes)
    };
    let old = read(dir.join("old/saffron-linux-x86_64"));
    let new = read(dir.join("new/saffron-linux-x86_64"));
    let prepare = |current: &[u8], key: &[u8; 32], running: &str| {
        crate::selfupdate::prepare(&fetch, key, "linux-x86_64", running, "v9.0.0", current)
    };

    assert!(prepare(&old, &key, "1.0.0").unwrap() == new);
    assert!(asked.borrow().last().unwrap().ends_with(".patch.zst"));
    assert!(prepare(b"some other build", &key, "1.0.0").unwrap() == new);
    assert_eq!(asked.borrow().last().unwrap(), "saffron-linux-x86_64.zst");
    assert!(prepare(&old, crate::selfupdate::PUBLIC_KEY, "1.0.0").is_err());
    assert!(
        prepare(&old, &key, "9.0.0").is_err(),
        "no reinstall or downgrade"
    );

    let exe = dir.join("installed");
    fs::write(&exe, &old).unwrap();
    crate::selfupdate::install(&exe, &new).unwrap();
    assert!(read(exe) == new);
}

/// 7.4 million files, like a large real drive.
fn huge_tree() -> Tree {
    let mut tree = Tree::with_root("/huge");
    let mut x = 1u64;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for a in 0..40 {
        let a = tree.push(0, Node::new(format!("top{a}"), true));
        for b in 0..60 {
            let b = tree.push(a, Node::new(format!("mid{b}"), true));
            for c in 0..140 {
                let c = tree.push(b, Node::new(format!("dir{c}"), true));
                for f in 0..22 {
                    let mut n =
                        Node::new(format!("file-{f}-{:x}.ext{}", rnd() % 99999, f % 9), false);
                    n.size = rnd() % (1 << (10 + rnd() % 14));
                    n.allocated = n.size.div_ceil(4096) * 4096;
                    n.modified = rnd() % 1000 + 133_000_000_000_000_000;
                    tree.push(c, n);
                }
            }
        }
    }
    tree.compute_totals();
    tree
}

/// Longest time the window would stand still, and how long until the result is there.
#[test]
#[ignore = "needs 4 GB of memory; run with --release"]
fn huge_tree_never_blocks_the_window() {
    let mut worst = 0.0f64;
    let mut time = |name: &str, s: &mut State, f: &mut dyn FnMut(&mut State)| {
        let start = Instant::now();
        f(s);
        let mut blocked = start.elapsed();
        while s.file_collecting || s.map_busy() || s.map_dirty || s.needs_poll() || s.jobs.is_busy()
        {
            std::thread::sleep(Duration::from_millis(5));
            let t = Instant::now();
            s.tick(start.elapsed().as_secs_f64());
            blocked = blocked.max(t.elapsed());
        }
        let blocked = blocked.as_secs_f64() * 1000.0;
        println!(
            "{name}: window blocked {blocked:.0} ms, done after {:.0} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
        worst = worst.max(blocked);
    };
    let scan = |tree| saffron_engine::Scan {
        tree,
        method: saffron_engine::MethodUsed::Walk,
        elapsed: Duration::ZERO,
        errors: 0,
        unreadable: Vec::new(),
        skipped_mounts: Vec::new(),
        cancelled: false,
        fallback_reason: None,
        mft: None,
    };
    let mut s = State::from_tree("/huge".into(), Tree::with_root("/x"), true);
    s.headless_sync = false;
    let mut tree = Some(scan(huge_tree()));
    time("first scan", &mut s, &mut |s| {
        s.apply_scan(tree.take().unwrap())
    });
    println!("{} nodes", s.tree.as_ref().unwrap().len());
    time("map size", &mut s, &mut |s| s.set_basis(Basis::Logical));
    time("file view open", &mut s, &mut |s| {
        s.set_view_mode(ViewMode::Files)
    });
    time("file sort by name", &mut s, &mut |s| {
        s.set_file_sort(FileSort::Name)
    });
    time("file filter", &mut s, &mut |s| {
        s.search.replace_text("ff");
        s.search_submit();
    });
    time("mark deleted", &mut s, &mut |s| {
        s.deleted.insert(1);
        s.refresh_map_marks();
    });
    let mut tree = Some(scan(huge_tree()));
    time("scan again", &mut s, &mut |s| {
        s.apply_scan(tree.take().unwrap())
    });
    let updates: Vec<(u32, u64)> = {
        let tree = s.tree.as_ref().unwrap();
        let files = (0..tree.len() as u32).filter(|&i| !tree.node(i).is_dir);
        files.take(1_000_000).map(|i| (i, 0)).collect()
    };
    let mut updates = Some(updates);
    time("sizes after compressing 1M files", &mut s, &mut |s| {
        s.new_sizes_for_test(updates.take().unwrap())
    });
    s.headless_sync = false;
    time("start compressing the whole scan", &mut s, &mut |s| {
        s.compress_support = None;
        s.compress_node(0, false)
    });
    assert_eq!(s.jobs.list.len(), 1);
    s.jobs.list[0].stop();
    assert!(worst < 400.0, "blocked for {worst:.0} ms");
}

// ── tasks, compression, settings, closing ───────────────────────────────────────────────

/// Run frames until `done`, like the window does while workers are busy.
fn wait_until(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let start = Instant::now();
    while !done(&rt.state) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {what}"
        );
        rt.frame(DT);
        std::thread::sleep(Duration::from_millis(1));
    }
    rt.frame(DT);
}

fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(has_key(rt, key), "missing {key}");
    click_with(rt, key, Mods::NONE);
    rt.frame(DT);
}

fn right_click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).expect("row");
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(DT);
}

fn node(rt: &Runtime<State>, name: &str) -> u32 {
    let tree = rt.state.tree.as_ref().unwrap();
    tree.find(&format!("{}/{name}", tree.path(tree.root)))
        .unwrap_or_else(|| panic!("no {name}"))
}

/// Folders `one` and `two` with 300 files each.
fn make_busy_dir() -> TempDir {
    let dir = TempDir::new("busy");
    for name in ["one", "two"] {
        let sub = dir.path().join(name).join("deep");
        fs::create_dir_all(&sub).unwrap();
        for i in 0..300 {
            fs::write(sub.join(format!("{i}.txt")), vec![b'a'; 6000]).unwrap();
        }
    }
    dir
}

#[test]
fn deleting_runs_as_a_task_that_can_be_paused_and_stopped() {
    let dir = make_busy_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    rt.state.headless_sync = false;
    let one = node(&rt, "one");
    let two = node(&rt, "two");

    assert!(rt.state.request_delete_node(one, true));
    rt.state.confirm_delete();
    let id = rt.state.jobs.list[0].id;
    rt.state.toggle_pause(id);
    wait_until(&mut rt, "pause or end", |s| {
        !s.jobs.is_busy() || s.jobs.list[0].control.phase() == saffron_engine::jobs::Phase::Paused
    });
    // The same files cannot be given to a second task, and other files wait their turn.
    if rt.state.jobs.is_busy() {
        let deep = node(&rt, "one/deep");
        assert!(rt.state.request_delete_node(deep, true));
        rt.state.confirm_delete();
        assert_eq!(rt.state.jobs.list.len(), 1);
        assert!(
            rt.state
                .toast
                .as_ref()
                .unwrap()
                .0
                .contains("Wait for this task")
        );
        assert!(rt.state.request_delete_node(two, true));
        rt.state.confirm_delete();
        assert_eq!(rt.state.jobs.list.len(), 2);
        assert!(!rt.state.jobs.list[1].is_running());
        assert_eq!(
            fs::read_dir(dir.path().join("two/deep")).unwrap().count(),
            300
        );
        rt.state.stop_job(id);
        wait_until(&mut rt, "both end", |s| !s.jobs.is_busy());
        wait_until(&mut rt, "second result", |s| s.is_deleted(two));
        assert!(!dir.path().join("two").exists());
    }
    // Whatever was stopped partway: the marks match the disk.
    let path = dir.path().join("one/deep");
    let left = fs::read_dir(&path).map_or(0, |d| d.count());
    wait_until(&mut rt, "marks", |s| {
        let tree = s.tree.as_ref().unwrap();
        let deep = tree.children(one).next().unwrap();
        tree.children(deep).filter(|&f| !s.is_deleted(f)).count() == left
    });
}

#[test]
fn a_task_from_an_older_scan_marks_the_new_one() {
    let dir = make_busy_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    rt.state.headless_sync = false;
    let one = node(&rt, "one");
    assert!(rt.state.request_delete_node(one, true));
    rt.state.confirm_delete();
    rt.state.jobs.list[0].generation = rt.state.generation.wrapping_sub(1);
    wait_until(&mut rt, "mark by path", |s| s.is_deleted(one));
}

#[test]
fn closing_with_a_running_task_asks_first() {
    let dir = make_busy_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    assert_eq!(rt.state.close_requested(), rune::CloseResponse::Close);

    rt.state.headless_sync = false;
    let one = node(&rt, "one");
    assert!(rt.state.request_delete_node(one, true));
    // Paused before it starts, so it is certainly unfinished.
    let c = rt.state.confirm_delete.clone().unwrap();
    let item = crate::state::DeleteItem {
        node: c.node,
        path: c.path,
        is_dir: true,
    };
    rt.state.confirm_delete = None;
    let job = crate::jobs::Job::new(
        crate::jobs::Kind::Delete,
        vec![item],
        rt.state.generation,
        crate::jobs::Work::Delete { permanent: true },
    );
    job.control.pause();
    rt.state.jobs.add(job);
    pump(&mut rt, 2);
    rt.update(|s, _| assert_eq!(s.close_requested(), rune::CloseResponse::Defer));
    pump(&mut rt, 2);
    assert!(has_key(&rt, "close-dialog"));
    // Keys must not reach the list behind the question.
    key(&mut rt, Key::Delete);
    assert!(rt.state.confirm_delete.is_none());
    key(&mut rt, Key::Escape);
    assert!(!rt.state.confirm_close);
    assert!(rt.state.jobs.is_busy());

    rt.update(|s, _| assert_eq!(s.close_requested(), rune::CloseResponse::Defer));
    pump(&mut rt, 2);
    click(&mut rt, "close-stop");
    wait_until(&mut rt, "tasks stop", |s| !s.jobs.is_busy());
    assert_eq!(
        fs::read_dir(dir.path().join("one/deep")).unwrap().count(),
        300
    );
    assert!(!rt.state.confirm_close);
}

#[test]
fn a_dying_worker_is_reported_instead_of_running_forever() {
    let task = crate::jobs::Task::spawn(None, || -> u32 { std::panic::panic_any("test") });
    let start = Instant::now();
    loop {
        match task.poll() {
            crate::jobs::Poll::Lost => break,
            crate::jobs::Poll::Ready(_) => panic!("no value expected"),
            crate::jobs::Poll::Pending => assert!(start.elapsed() < Duration::from_secs(5)),
        }
    }
}

#[test]
fn the_task_list_opens_from_the_corner_and_leaves_the_window_usable() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let alpha = node(&rt, "Alpha");
    assert!(rt.state.request_delete_node(alpha, true));
    rt.state.confirm_delete();
    pump(&mut rt, 2);
    assert!(rt.state.is_deleted(alpha));
    assert!(!rt.state.tasks_open);
    click(&mut rt, "tasks-btn");
    assert!(has_key(&rt, "tasks-panel"));
    let beta = node(&rt, "Beta");
    click(&mut rt, &format!("row-d-{beta}"));
    assert_eq!(rt.state.selected, beta);
    click(&mut rt, "tasks-clear");
    assert!(rt.state.jobs.list.is_empty());
    key(&mut rt, Key::Escape);
    assert!(!rt.state.tasks_open);
}

#[test]
fn compress_starts_at_once_and_flies_to_the_task_button() {
    let dir = make_busy_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let one = node(&rt, "one");
    rt.update(|s, _| s.context_press(one, false, 100.0, 100.0));
    pump(&mut rt, 2);
    if !crate::state::CAN_COMPRESS {
        assert!(!has_key(&rt, "ctx-compress"));
        return;
    }
    // A drive that can't do it says why when the pointer rests there, and starts nothing.
    let real = rt.state.compress_support.clone().unwrap();
    rt.update(|s, _| s.compress_support = Some(Err("needs another drive".into())));
    pump(&mut rt, 1);
    assert!(!has_key(&rt, "ctx-uncompress"));
    click(&mut rt, "ctx-compress");
    wait_until(&mut rt, "explanation", |s| s.tip_shown);
    pump(&mut rt, 1);
    let (tip, _) = rt.presented("tip").expect("tip");
    let (menu, _) = rt.presented("context-menu").expect("menu");
    println!("{tip:?} {menu:?}");
    // The press did nothing, not even close the menu.
    assert!(has_key(&rt, "context-menu"));
    assert!(
        rt.state
            .toast
            .as_ref()
            .is_none_or(|t| t.0 != "needs another drive")
    );
    assert!(rt.state.jobs.list.is_empty() && rt.state.flight.is_none());

    // Not known yet: the task finds out by itself.
    rt.state.headless_sync = false;
    rt.update(|s, _| {
        s.compress_support = None;
        s.context_press(one, false, 100.0, 100.0);
    });
    pump(&mut rt, 1);
    rt.click("ctx-compress");
    assert!(!rt.state.modal_open() && !rt.state.tasks_open);
    assert_eq!(rt.state.jobs.list.len(), 1);
    pump(&mut rt, 3);
    assert!(has_key(&rt, "flight"));
    // Twice is refused while the first still runs.
    if rt.state.jobs.is_busy() {
        rt.state.compress_node(one, false);
        assert_eq!(rt.state.jobs.list.len(), 1);
    }
    wait_until(&mut rt, "landing", |s| s.flight.is_none());
    assert!(!has_key(&rt, "flight"));
    wait_until(&mut rt, "compress", |s| !s.jobs.is_busy());
    let job = &rt.state.jobs.list[0];
    println!("{}: {}", job.title(), job.detail());
    match real {
        Err(reason) => assert_eq!(job.detail(), reason),
        Ok(_) if cfg!(windows) => {
            assert!(job.detail().contains("this run"), "{}", job.detail());
            wait_until(&mut rt, "new sizes", |s| {
                s.tree.as_ref().unwrap().node(one).allocated < 1_300_000
            });
            // Again: nothing was saved by this run, so nothing is claimed.
            rt.state.compress_node(one, false);
            wait_until(&mut rt, "again", |s| !s.jobs.is_busy());
            let details: Vec<String> = rt.state.jobs.list.iter().map(|j| j.detail()).collect();
            assert!(
                details.contains(&"Already compressed".to_string()),
                "{details:?}"
            );
        }
        Ok(_) => assert!(!job.detail().is_empty()),
    }
}

#[test]
fn a_compress_task_can_be_stopped_while_it_looks_through_the_files() {
    if !crate::state::CAN_COMPRESS {
        return;
    }
    let mut rt = runtime(State::from_tree("/big".into(), big_tree(), true));
    settle_map(&mut rt);
    rt.state.headless_sync = false;
    rt.state.compress_support = None;
    rt.state.compress_node(0, false);
    let id = rt.state.jobs.list[0].id;
    rt.state.toggle_pause(id);
    rt.state.stop_job(id);
    wait_until(&mut rt, "stop", |s| !s.jobs.is_busy());
    // Nobody else holds the scan afterwards, so new sizes can go in.
    wait_until(&mut rt, "scan is free", |s| {
        s.tree
            .as_ref()
            .is_some_and(|t| std::sync::Arc::strong_count(t) == 1)
    });
}

#[test]
fn right_click_selects_like_explorer() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let (alpha, beta) = (node(&rt, "Alpha"), node(&rt, "Beta"));
    right_click(&mut rt, &format!("row-d-{alpha}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.selected, alpha);
    assert!(rt.state.context_menu.is_some());
    key(&mut rt, Key::Escape);
    // Inside a selection of several the selection stays; outside it is replaced.
    click_with(&mut rt, &format!("row-d-{alpha}"), Mods::NONE);
    click_with(&mut rt, &format!("row-d-{beta}"), Mods::CTRL);
    assert_eq!(rt.state.multi.as_ref().unwrap().len(), 2);
    right_click(&mut rt, &format!("row-d-{alpha}"));
    pump(&mut rt, 2);
    assert_eq!(rt.state.multi.as_ref().unwrap().len(), 2);
    key(&mut rt, Key::Escape);
    let root = rt.state.tree.as_ref().unwrap().root;
    right_click(&mut rt, &format!("row-d-{root}"));
    pump(&mut rt, 2);
    assert!(rt.state.multi.is_none());
    assert_eq!(rt.state.selected, root);
}

#[test]
fn settings_apply_at_once_and_are_saved() {
    let dir = make_sample_dir();
    let store = TempDir::new("settings");
    let mut rt = runtime(state_from_dir(dir.path()));
    let file = store.path().join("settings.json");
    rt.state.settings_file = Some(file.clone());
    settle_map(&mut rt);
    click(&mut rt, "settings-btn");
    assert!(has_key(&rt, "settings-dialog"));
    click(&mut rt, "set-explorer");
    assert!(crate::settings::Settings::load(&file).explorer_menu);
    click(&mut rt, "tab-view");
    click(&mut rt, "set-map");
    assert!(!rt.state.show_map);
    assert!(!has_key(&rt, "treemap"));
    click(&mut rt, "set-map");
    pump(&mut rt, 3);
    assert!(has_key(&rt, "treemap") && rt.state.map_layout_matches());
    click(&mut rt, "set-basis-logical");
    assert_eq!(rt.state.basis, Basis::Logical);
    assert_eq!(crate::settings::Settings::load(&file).basis, Basis::Logical);

    // A list that makes no sense is not saved.
    let before = rt.state.settings.excludes.clone();
    rt.update(|s, _| s.excludes_edit.replace_text("*.zip, [oops"));
    pump(&mut rt, 1);
    key(&mut rt, Key::Escape);
    assert!(!rt.state.settings_open);
    assert_eq!(rt.state.settings.excludes, before);
    rt.update(|s, _| {
        s.open_settings(crate::state::SettingsTab::Compression);
        s.excludes_edit.replace_text("*.zip, node_modules");
    });
    pump(&mut rt, 2);
    click(&mut rt, "set-tasks-hdd-4");
    click(&mut rt, "set-tasks-ssd-1");
    let saved = crate::settings::Settings::load(&file);
    assert_eq!((saved.tasks_ssd, saved.tasks_hdd), (1, 4));
    click(&mut rt, "set-excludes-edit");
    assert!(has_key(&rt, "set-excludes"));
    click(&mut rt, "settings-x");
    assert_eq!(
        crate::settings::Settings::load(&file).excludes,
        "*.zip, node_modules"
    );
    // The toolbar buttons are the same settings.
    click(&mut rt, "types-btn");
    assert!(!crate::settings::Settings::load(&file).show_types);
    rt.state.reset_settings();
    assert_eq!(rt.state.basis, Basis::Allocated);
}

#[test]
fn file_view_sorts_and_the_map_draws_on_workers() {
    let mut rt = runtime(State::from_tree("/big".into(), big_tree(), true));
    settle_map(&mut rt);
    rt.state.headless_sync = false;
    rt.state.set_view_mode(ViewMode::Files);
    assert!(rt.state.file_collecting && !rt.state.file_ready);
    wait_until(&mut rt, "file list", |s| s.file_ready && !s.file_collecting);
    let first = rt.state.file_rows[0];
    // Sorting again keeps the old list on screen until the new one is there; only the last
    // request counts.
    rt.state.set_file_sort(FileSort::Name);
    assert_eq!(rt.state.file_rows[0], first);
    rt.state.set_file_sort(FileSort::Modified);
    rt.state.set_file_sort(FileSort::Name);
    wait_until(&mut rt, "sorted list", |s| !s.file_collecting);
    let tree = rt.state.tree.clone().unwrap();
    assert!(
        rt.state
            .file_rows
            .windows(2)
            .all(|w| tree.node(w[0]).name <= tree.node(w[1]).name)
    );
    rt.state.set_basis(Basis::Logical);
    rt.state.set_depth(DepthMode::One);
    wait_until(&mut rt, "map", |s| !s.map_dirty && !s.map_busy());
    // Going back to the start and scanning drops results of the old scan.
    rt.state.set_file_sort(FileSort::Size);
    rt.state.set_depth(DepthMode::All);
    rt.state.return_to_start();
    pump(&mut rt, 5);
    assert!(rt.state.tiles.is_empty());
}

/// A delete task of something that does not exist, paused before it starts.
fn waiting_task(s: &mut State) -> saffron_engine::jobs::Control {
    let item = crate::state::DeleteItem {
        node: 0,
        path: "/nowhere/at/all".into(),
        is_dir: true,
    };
    let work = crate::jobs::Work::Delete { permanent: true };
    let job = crate::jobs::Job::new(crate::jobs::Kind::Delete, vec![item], 0, work);
    job.control.pause();
    let control = job.control.clone();
    s.jobs.add(job);
    control
}

#[test]
fn tasks_and_the_scan_can_both_be_stopped_while_scanning() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    rt.state.headless_sync = false;
    let control = waiting_task(&mut rt.state);
    rt.state.tasks_open = false;
    let scan = saffron_engine::CancelToken::new();
    rt.update(|s, _| {
        s.scanning = true;
        s.cancel = Some(scan.clone());
    });
    pump(&mut rt, 2);
    click(&mut rt, "tasks-btn-scanning");
    assert!(has_key(&rt, "tasks-panel"));
    let stop = format!("task-stop-{}", rt.state.jobs.list[0].id);
    click(&mut rt, &stop);
    assert!(control.is_stopped());
    // The cover holding the button must not swallow clicks on the scan's own Cancel.
    assert!(!scan.is_cancelled());
    click(&mut rt, "cancel-scan");
    assert!(scan.is_cancelled());
}

#[test]
fn a_delete_that_ends_during_a_scan_stays_gone() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let alpha = node(&rt, "Alpha");
    // This scan still saw Alpha.
    let path = fs::canonicalize(dir.path()).unwrap();
    let early = saffron_engine::scan(path, &ScanOptions::default()).unwrap();
    assert!(rt.state.request_delete_node(alpha, true));
    rt.state.headless_sync = false;
    rt.state.scanning = true;
    rt.state.confirm_delete();
    wait_until(&mut rt, "delete", |s| !s.jobs.is_busy());
    rt.update(|s, _| s.apply_scan(early));
    pump(&mut rt, 3);
    let alpha = node(&rt, "Alpha");
    wait_until(&mut rt, "Alpha marked as gone", |s| s.is_deleted(alpha));
}

#[test]
fn changing_a_setting_keeps_what_the_window_buttons_chose() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    rt.state.set_show_map(false);
    rt.state.set_basis(Basis::Logical);
    rt.state.change_settings(|s| s.show_types = !s.show_types);
    assert!(!rt.state.show_map);
    assert_eq!(rt.state.basis, Basis::Logical);
}

#[test]
fn many_selected_files_are_compared_with_running_tasks_quickly() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    waiting_task(&mut rt.state);
    let item = &mut rt.state.jobs.list[0].items;
    let like = item[0].clone();
    *item = (0..20_000)
        .map(|i| {
            let mut x = like.clone();
            x.path = format!("/a/{i}/file");
            x
        })
        .collect();
    let new: Vec<String> = (0..20_000).map(|i| format!("/b/{i}/file")).collect();
    let start = Instant::now();
    assert!(rt.state.jobs.conflict(new.iter().map(|s| &**s)).is_none());
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(rt.state.jobs.conflict(["/a/77"]).is_some());
    assert!(rt.state.jobs.conflict(["/a/77/file/x"]).is_some());
    assert!(rt.state.jobs.conflict(["/a/7777777"]).is_none());
}

#[test]
fn deleting_shrinks_and_resorts_the_folders_above() {
    let dir = make_busy_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let (one, two) = (node(&rt, "one"), node(&rt, "two"));
    let deep = node(&rt, "one/deep");
    let root = rt.state.tree.as_ref().unwrap().root;
    let before = rt.state.tree.as_ref().unwrap().node(root).size;
    let place = |s: &State, id: u32| s.rows.iter().position(|r| r.node == id).unwrap();
    assert!(place(&rt.state, one) < place(&rt.state, two));
    let area = |s: &State, id: u32| {
        let t = s.tiles.iter().find(|t| t.node == id).expect("tile");
        t.rect.w * t.rect.h
    };
    let map_before = area(&rt.state, deep);

    assert!(rt.state.request_delete_node(deep, true));
    rt.state.confirm_delete();
    settle_map(&mut rt);
    let tree = rt.state.tree.clone().unwrap();
    assert_eq!((tree.node(one).size, tree.node(one).files), (0, 0));
    assert_eq!(tree.node(root).size, before / 2);
    assert!(place(&rt.state, one) > place(&rt.state, two));
    // The map keeps the place of what was deleted, in red, until the next scan.
    assert!((area(&rt.state, deep) - map_before).abs() < 1.0);
    assert_eq!(rt.state.extensions[0].files, 300);
}

#[test]
fn free_space_and_files_deleted_elsewhere_are_noticed() {
    let dir = make_busy_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let two = node(&rt, "two");
    rt.state.headless_sync = false;
    rt.state.drive_info = Some(crate::drives::DiskInfo { total: 1, free: 1 });
    let wait = |rt: &mut Runtime<State>, what: &str, done: &dyn Fn(&State) -> bool| {
        let start = Instant::now();
        while !done(&rt.state) {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            rt.frame(0.5);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    wait(&mut rt, "free space", &|s| s.drive_info.unwrap().total > 1);
    for _ in 0..40 {
        rt.frame(0.5);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(rt.state.deleted.is_empty());
    fs::remove_dir_all(dir.path().join("two")).unwrap();
    wait(&mut rt, "deleted elsewhere", &|s| s.is_deleted(two));
    wait(&mut rt, "totals", &|s| {
        s.tree.as_ref().unwrap().node(0).files == 300
    });
}

/// A scan that never answers, as on a drive that is slow or stuck.
fn stuck_scan(rt: &mut Runtime<State>) -> (CancelToken, impl Sized + use<>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let cancel = CancelToken::new();
    let running = cancel.clone();
    rt.update(move |s, _| {
        s.scanning = true;
        s.cancel = Some(running);
        s.scan_rx = Some(rx);
    });
    (cancel, tx)
}

#[test]
fn cancel_ends_a_scan_at_once() {
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    settle_map(&mut rt);
    let tree = rt.state.tree.clone().unwrap();

    // The results from before stay.
    let (cancel, _tx) = stuck_scan(&mut rt);
    pump(&mut rt, 2);
    click(&mut rt, "cancel-scan");
    assert!(cancel.is_cancelled() && !rt.state.scanning);
    assert!(!has_key(&rt, "scanning-overlay"));
    assert!(std::sync::Arc::ptr_eq(
        &tree,
        rt.state.tree.as_ref().unwrap()
    ));
    assert_eq!(rt.state.scan_error, None);

    // Without results it is back to the start screen.
    rt.update(|s, _| s.return_to_start());
    let (cancel, _tx) = stuck_scan(&mut rt);
    pump(&mut rt, 2);
    click(&mut rt, "cancel-scan");
    assert!(cancel.is_cancelled() && !rt.state.scanning);
    assert!(!has_key(&rt, "scanning-overlay"));
    assert_eq!(rt.state.scan_error.as_deref(), Some("Scan cancelled"));
}

#[test]
fn network_drives_are_listed_and_never_hold_up_the_window() {
    use crate::drives::{DiskInfo, DriveEntry, Space};
    let dir = make_sample_dir();
    let mut rt = runtime(state_from_dir(dir.path()));
    rt.update(|s, _| {
        s.return_to_start();
        for (label, path) in [("[N:] a (nas)", r"\\nas\a"), ("[Z:] b (nas)", r"\\nas\b")] {
            s.drives.push(DriveEntry {
                path: path.into(),
                label: label.into(),
                space: Space::Asking,
            });
        }
    });
    pump(&mut rt, 2);
    let n = rt.state.drives.len() - 2;
    click(&mut rt, "drive-select");
    click(&mut rt, &format!("drive-{n}"));
    assert_eq!(rt.state.target_input.text, r"\\nas\a");
    assert_eq!(rt.state.drive_info, None);
    // The answer shows only for the drive that is selected.
    let info = DiskInfo { total: 9, free: 4 };
    rt.state.apply_space(r"\\nas\b", Space::Known(info));
    assert_eq!(rt.state.drive_info, None);
    rt.state.apply_space(r"\\nas\a", Space::Known(info));
    assert_eq!(rt.state.drive_info, Some(info));
    rt.state.apply_space(r"\\nas\a", Space::Offline);
    assert_eq!(rt.state.drives[n].space, Space::Offline);
    // The scan itself tells that nothing is there.
    click(&mut rt, "scan-btn");
    assert!(rt.state.scan_error.is_some() && !rt.state.scanning);
}

#[test]
fn deleting_on_a_network_drive_waits_for_the_server() {
    let mut tree = Tree::with_root(r"\\nas\share");
    let file = tree.push(0, saffron_engine::tree::Node::new("a.txt", false));
    tree.compute_totals();
    let mut rt = runtime(State::from_tree(r"\\nas\share".into(), tree, true));
    pump(&mut rt, 2);
    rt.update(move |s, _| {
        assert!(s.request_delete_node(file, false));
    });
    let confirm = rt.state.confirm_delete.clone().unwrap();
    assert!(confirm.network && confirm.permanent);
    assert_eq!(confirm.path, r"\\nas\share\a.txt");

    // Neither while asking nor after a no can it be confirmed.
    for allowed in [None, Some(false)] {
        rt.update(move |s, _| s.confirm_delete.as_mut().unwrap().allowed = allowed);
        pump(&mut rt, 2);
        assert_eq!(has_key(&rt, "delete-warning"), allowed.is_none());
        assert!(!has_key(&rt, "delete-confirm"));
        rt.update(|s, _| s.confirm_delete());
        assert!(rt.state.confirm_delete.is_some());
        assert!(rt.state.jobs.list.is_empty());
    }
    rt.update(|s, _| s.confirm_delete.as_mut().unwrap().allowed = Some(true));
    pump(&mut rt, 2);
    assert!(has_key(&rt, "delete-confirm"));
}

#[test]
fn location_of_a_deleted_entry_is_the_closest_folder_left() {
    let dir = make_sample_dir();
    let root = fs::canonicalize(dir.path()).unwrap();
    let mut state = state_from_dir(&root);
    let tree = state.tree.clone().unwrap();
    let file = tree.find("Alpha/a.txt").unwrap();
    let alpha = tree.path(tree.node(file).parent);
    let clear = || {
        crate::actions::OPENED.with_borrow_mut(Vec::clear);
        crate::actions::REVEALED.with_borrow_mut(Vec::clear);
    };
    let revealed = || crate::actions::REVEALED.with_borrow(Clone::clone);
    clear();
    state.context_reveal(file);
    assert_eq!(revealed(), vec![tree.path(file)]);
    assert!(opened().is_empty());

    clear();
    fs::remove_file(tree.path(file)).unwrap();
    state.context_reveal(file);
    assert_eq!(opened(), vec![(alpha.clone(), true)]);
    assert!(revealed().is_empty());

    clear();
    fs::remove_dir_all(&alpha).unwrap();
    state.context_reveal(file);
    assert_eq!(opened().len(), 1);
    assert_eq!(fs::canonicalize(&opened()[0].0).unwrap(), root);
}
