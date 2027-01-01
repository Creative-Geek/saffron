//! Rune view for saffron: start screen, one toolbar, tree table with icons, full-width
//! cached treemap, resizable extensions panel, path bar with the task button, context menu,
//! properties dialog, search popup, tooltip and scanning overlay.

mod dialogs;

use std::borrow::Cow;
use std::sync::atomic::Ordering;

use rune::tok::type_;
use rune::{
    Align, Color, Cursor, Cx, Drag, El, FileDialogOptions, GrowthSpec, Icon, Mods, Phase,
    PointerEvent, PointerPress, ScrollSpec, Side, TextStyle, Tx, col, el, icon, row, text,
    text_input,
};
use saffron_engine::SortKey;
use saffron_engine::treemap;

use crate::drives::Space;
use crate::icons;
use crate::state::{
    CAN_COMPRESS, FLY_SECS, FileSort, MapLabel, Row, RowKind, ScanSource, SettingsTab, State,
    ViewMode, row_key,
};
use crate::update::{self, UpdateStatus};
use crate::util::*;

fn body_style() -> TextStyle {
    TextStyle::new(12.5, 400.0)
}
fn small_style() -> TextStyle {
    TextStyle::new(11.5, 400.0)
}
fn small_bold() -> TextStyle {
    TextStyle::new(11.5, 600.0)
}
fn bold_style() -> TextStyle {
    TextStyle::new(12.5, 600.0)
}
fn dir_style() -> TextStyle {
    TextStyle::new(12.5, 450.0)
}
fn title_style() -> TextStyle {
    TextStyle::new(14.5, 700.0)
}
fn label_style() -> TextStyle {
    TextStyle::new(10.5, 500.0)
}

fn black_alpha(a: f32) -> Color {
    Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a,
    }
}

fn fmt_modified(filetime: u64) -> String {
    if filetime == 0 {
        String::new()
    } else {
        let secs =
            (filetime as f64 - saffron_engine::tree::FILETIME_UNIX_EPOCH as f64) / 10_000_000.0;
        fmt_time(Some(secs))
    }
}

fn divider() -> El {
    el().w_full().h(1.0).fill(DIVIDER)
}

fn button_style(e: El, active: bool) -> El {
    e.role("button")
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .items_center()
        .justify_center()
        .radius(4.0)
        .fill(if active { PANEL3 } else { PANEL2 })
        .border(1.0, if active { rgb(0x8c8c95) } else { BORDER })
        .hover_fill(if active { rgb(0x4a4a54) } else { rgb(0x41414b) })
}

fn button(key: &str, label: &str, active: bool) -> El {
    button_style(el().key(key), active).child(text(label).font(small_bold()).color(if active {
        Color::WHITE
    } else {
        TEXT
    }))
}

fn icon_button(key: &str, ic: &'static Icon, label: &str, active: bool) -> El {
    button_style(el().key(key), active)
        .child(icon(ic, 14.0).color(if active { Color::WHITE } else { DIM }))
        .child(
            text(label)
                .font(small_bold())
                .color(if active { Color::WHITE } else { TEXT }),
        )
}

fn seg_button(key: &str, label: &str, active: bool) -> El {
    el().key(key)
        .role("button")
        .h(21.0)
        .px(8.0)
        .center()
        .radius(3.0)
        .fill(if active { PANEL3 } else { PANEL })
        .border(1.0, if active { rgb(0x8c8c95) } else { DIVIDER })
        .hover_fill(if active { rgb(0x4a4a54) } else { rgb(0x41414b) })
        .child(
            text(label)
                .font(if active { small_bold() } else { small_style() })
                .color(if active { Color::WHITE } else { DIM }),
        )
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    if s.tree.is_none() {
        let mut root = start_screen(s).on_layout(|s: &mut State, rect: [f32; 4]| {
            if (s.win_w - rect[2]).abs() > 0.5 || (s.win_h - rect[3]).abs() > 0.5 {
                s.win_w = rect[2];
                s.win_h = rect[3];
            }
        });
        if s.scanning {
            root = root.child(scanning_overlay(s));
            root = dialogs::tasks_while_scanning(s, root);
        }
        if let Some(props) = properties_dialog(s) {
            root = root.child(props);
        }
        if let Some(del) = delete_confirm_dialog(s) {
            root = root.child(del);
        }
        root = dialogs::overlays(s, root);
        if let Some(up) = update_dialog(s) {
            root = root.child(up);
        }
        if let Some(close) = dialogs::close_dialog(s) {
            root = root.child(close);
        }
        return root;
    }

    let win_w = cx.window_width();
    let types_max = (win_w * TYPES_MAX_FRAC).max(TYPES_MIN_W);
    let types_w = s.types_w.clamp(TYPES_MIN_W, types_max);
    let main_h = (cx.window_height() - HEADER_H - FOOTER_H - 2.0).max(120.0);
    let tree_h = ((main_h - SPLITTER_H) * s.split_frac)
        .round()
        .clamp(60.0, (main_h - SPLITTER_H - 90.0).max(60.0));

    let mut root = col()
        .key("app")
        .w_full()
        .h_full()
        .fill(BG)
        .on_layout(|s: &mut State, rect: [f32; 4]| {
            if (s.win_w - rect[2]).abs() > 0.5 || (s.win_h - rect[3]).abs() > 0.5 {
                s.win_w = rect[2];
                s.win_h = rect[3];
            }
        })
        .child(header(s))
        .child(divider());

    // Results layout: tree + resizable extensions panel side by side on top; the treemap spans
    // the full window width below both the tree and the extensions panel.
    let main = {
        let mut top = row().key("top-row").w_full().min_h(0.0).child(tree_pane(s));
        top = if s.show_map {
            top.h(tree_h)
        } else {
            top.grow(1.0)
        };
        if s.show_types {
            top = top.child(types_splitter(s)).child(types_panel(s, types_w));
        }
        let main = col()
            .key("main")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .on_layout(|s: &mut State, rect: [f32; 4]| {
                if (s.main_h - rect[3]).abs() > 0.5 {
                    s.main_h = rect[3];
                }
            })
            .child(top);
        if s.show_map {
            main.child(splitter(s)).child(map_pane(s))
        } else {
            main
        }
    };

    root = root.child(main).child(divider()).child(footer(s));

    if s.picker_open {
        root = root.child(scan_dropdown(s));
    }
    if let Some(popup) = search_popup(s) {
        root = root.child(popup);
    }
    if let Some(menu) = context_menu(s) {
        root = root.child(menu);
    }
    root = dialogs::overlays(s, root);
    if let Some(props) = properties_dialog(s) {
        root = root.child(props);
    }
    if let Some(del) = delete_confirm_dialog(s) {
        root = root.child(del);
    }
    if let Some(up) = update_dialog(s) {
        root = root.child(up);
    }
    if s.scanning {
        root = root.child(scanning_overlay(s));
        root = dialogs::tasks_while_scanning(s, root);
    }
    if let Some(close) = dialogs::close_dialog(s) {
        root = root.child(close);
    }
    if let Some(icon) = flight(s) {
        root = root.child(icon);
    }
    if let Some(tip) = tip(s) {
        root = root.child(tip);
    }
    root
}

/// The icon of a new task flying in an arc from where it was started to the task button.
fn flight(s: &State) -> Option<El> {
    let f = s.flight.as_ref()?;
    let t = ((s.now - f.start?) / FLY_SECS) as f32;
    if t >= 1.0 {
        return None;
    }
    let t = t.max(0.0);
    let e = t * t * (3.0 - 2.0 * t);
    let (x0, y0) = f.from;
    let (x1, y1) = (s.win_w - 26.0, s.win_h - FOOTER_H / 2.0);
    // Lift off first, then fall towards the button.
    let top = (y0.min(y1) - 220.0).max(-0.6 * y0);
    let (xm, ym) = (x0 + (x1 - x0) * 0.45, top);
    let at = |a: f32, b: f32, c: f32| (1.0 - e).powi(2) * a + 2.0 * e * (1.0 - e) * b + e * e * c;
    let size = 34.0 - 14.0 * e;
    Some(
        el().key("flight")
            .absolute(at(x0, xm, x1) - size / 2.0, at(y0, ym, y1) - size / 2.0)
            .size(size, size)
            .center()
            .radius(size / 2.0)
            .fill(rgb(0xf0c04a))
            .shadow(3.0, 10.0, black_alpha(0.5))
            .opacity((t * 8.0).min(1.0))
            .child(icon(dialogs::job_icon(f.kind), size * 0.58).color(BG)),
    )
}

/// The name of the icon button the pointer rests on, or why a menu entry is greyed out.
fn tip(s: &State) -> Option<El> {
    let (key, mut label, _) = s.tip.filter(|_| s.tip_shown)?;
    let mut side = Side::Bottom;
    if key == "tasks-btn" {
        side = Side::Top;
    } else if key == "ctx-compress" {
        // Why this entry is greyed out, next to the menu, on the side with room for it.
        let menu = s.context_menu?;
        label = s.compress_blocker()?;
        let room = s.win_w - menu.x - CONTEXT_W - 12.0;
        side = if room > label.chars().count() as f32 * 7.0 + 18.0 {
            Side::Right
        } else {
            Side::Left
        };
    }
    Some(
        el().key("tip")
            .anchored(key, side, Align::Center, 6.0)
            .px(8.0)
            .py(4.0)
            .radius(4.0)
            .fill(PANEL3)
            .border(1.0, BORDER)
            .shadow(3.0, 10.0, black_alpha(0.4))
            .child(text(label).font(small_style()).color(TEXT)),
    )
}

/// Show `label` when the pointer rests on `button`, which has the key `key`.
fn with_tip(button: El, key: &'static str, label: &'static str) -> El {
    button
        .label(label)
        .on_hover_change(move |s: &mut State, inside: bool, _tx: &mut Tx| {
            s.tip_shown = false;
            if inside {
                s.tip = Some((key, label, None));
            } else if s.tip.is_some_and(|t| t.0 == key) {
                s.tip = None;
            }
        })
}

/// A quiet icon-only button for the toolbar.
fn tool_button(key: &'static str, ic: &'static Icon, label: &'static str, on: bool) -> El {
    let b = el()
        .key(key)
        .role("button")
        .size(30.0, 28.0)
        .center()
        .radius(4.0)
        .fill(if on { PANEL3 } else { PANEL })
        .hover_fill(rgb(0x41414b))
        .child(icon(ic, 16.0).color(if on { TEXT } else { DIM }));
    with_tip(b, key, label)
}

fn current_dir_hint(s: &State) -> Option<std::path::PathBuf> {
    if let ScanSource::Directory(p) = displayed_source(s)
        && p.is_dir()
    {
        return Some(p.clone());
    }
    let raw = s
        .target_input
        .text
        .trim()
        .trim_matches('"')
        .trim()
        .to_string();
    let p = std::path::PathBuf::from(&raw);
    p.is_dir().then_some(p)
}

fn picker_sep() -> El {
    row()
        .w_full()
        .py(4.0)
        .child(el().w_full().h(1.0).fill(DIVIDER))
}

fn picker_option(
    key: &'static str,
    ic: &'static Icon,
    label: &'static str,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(3.0)
        .fill(MENU)
        .hover_fill(rgb(0x4a4a54))
        .on_press(move |s: &mut State, tx: &mut Tx| on_press(s, tx))
        .child(icon(ic, 15.0))
        .child(
            text(label)
                .font(body_style())
                .color(TEXT)
                .shrink()
                .truncate(),
        )
}

fn file_name_string(p: &std::path::Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

fn displayed_source(s: &State) -> &ScanSource {
    s.start_source.as_ref().unwrap_or(&s.source)
}

fn source_menu_label(s: &State) -> String {
    match displayed_source(s) {
        ScanSource::Directory(p) => {
            let text = p.to_string_lossy();
            s.drives
                .iter()
                .find(|d| d.path.eq_ignore_ascii_case(&text))
                .map(|d| d.label.clone())
                .unwrap_or_else(|| text.into_owned())
        }
        ScanSource::Multiple(v) => format!("{} folders", v.len()),
        ScanSource::MftFile(p) | ScanSource::CsvFile(p) => file_name_string(p),
    }
}

/// What to scan, the Scan button and how full the drive is.
fn scan_controls(s: &State, bar: El) -> El {
    let menu_label = source_menu_label(s);
    let menu_icon = match displayed_source(s) {
        ScanSource::Directory(p)
            if s.drives
                .iter()
                .any(|d| d.path.eq_ignore_ascii_case(&p.to_string_lossy())) =>
        {
            &icons::DRIVE
        }
        ScanSource::Directory(_) => &icons::FOLDER_OPEN,
        ScanSource::Multiple(_) => &icons::FOLDER,
        ScanSource::MftFile(_) => &icons::DRIVE,
        ScanSource::CsvFile(_) => &icons::TYPE_LIST,
    };
    let select_btn = el()
        .key("drive-select")
        .role("button")
        .w((s.win_w * 0.18).clamp(130.0, 260.0))
        .h(28.0)
        .px(9.0)
        .items_center()
        .justify_between()
        .radius(4.0)
        .fill(PANEL2)
        .border(1.0, BORDER)
        .hover_fill(rgb(0x41414b))
        .child(
            row()
                .gap(7.0)
                .items_center()
                .grow(1.0)
                .shrink()
                .child(icon(menu_icon, 15.0))
                .child(
                    text(menu_label)
                        .font(body_style())
                        .color(TEXT)
                        .shrink()
                        .truncate(),
                ),
        )
        .child(icon(&icons::CHEVRON_DOWN, 11.0).color(DIM))
        .on_press(|s: &mut State| s.toggle_picker());

    let scan_btn = el()
        .key("scan-btn")
        .role("button")
        .h(28.0)
        .px(14.0)
        .gap(6.0)
        .items_center()
        .justify_center()
        .radius(4.0)
        .fill(PANEL3)
        .border(1.0, BORDER)
        .hover_fill(rgb(0x55555f))
        .child(icon(&icons::SEARCH, 14.0).color(Color::WHITE))
        .child(text("Scan").font(bold_style()).color(Color::WHITE))
        .on_press(|s: &mut State| s.scan_from_start());

    bar.child(select_btn).child(scan_btn).child(capacity(s))
}

fn capacity(s: &State) -> El {
    let mut out = row()
        .key("scan-info")
        .pl(6.0)
        .gap(9.0)
        .items_center()
        .shrink()
        .min_w(0.0)
        .clip_soft(0.0);
    // The first thing to go in a narrow window.
    if let Some(d) = s
        .drive_info
        .filter(|_| s.win_w >= 960.0 || s.tree.is_none())
    {
        const W: f32 = 130.0;
        let used = (d.used_pct() as f32 / 100.0).clamp(0.0, 1.0);
        let color = if used > 0.9 { DANGER } else { rgb(0x8c8c97) };
        out = out
            .child(
                el().w(W)
                    .h(6.0)
                    .radius(3.0)
                    .fill(PANEL3)
                    .clip_rounded(3.0)
                    .child(el().absolute(0.0, 0.0).w(W * used).h(6.0).fill(color)),
            )
            .child(
                text(format!(
                    "{} free of {}",
                    fmt_bytes(d.free),
                    fmt_bytes(d.total)
                ))
                .font(small_style())
                .color(DIM)
                .shrink()
                .truncate(),
            );
    }
    out
}

fn start_center(s: &State) -> El {
    let mut center = col()
        .key("start-ready")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(8.0)
        .child(icon(&icons::BRAND, 48.0))
        .child(
            text("Ready to Scan")
                .font(TextStyle::new(22.0, 700.0))
                .color(TEXT),
        );
    if let Some(err) = &s.scan_error {
        let cancelled = err == "Scan cancelled";
        let msg = if cancelled {
            "Scan cancelled — choose a drive or source, then click Scan.".to_string()
        } else {
            format!("Scan failed: {err}")
        };
        center =
            center.child(
                text(msg)
                    .font(body_style())
                    .color(if cancelled { TEXT } else { DANGER }),
            );
    } else {
        center = center.child(
            text("Choose a drive or folder, then press Scan.")
                .font(body_style())
                .color(DIM),
        );
    }
    center
}

fn scan_dropdown(s: &State) -> El {
    let mut list = col()
        .key("drive-list")
        .anchored("drive-select", Side::Bottom, Align::Start, 4.0)
        .w(390.0)
        .padding(4.0)
        .fill(MENU)
        .border(1.0, BORDER)
        .radius(6.0)
        .shadow(8.0, 18.0, black_alpha(0.45));
    if s.drives.is_empty() {
        list = list.child(
            row()
                .w_full()
                .h(30.0)
                .px(8.0)
                .items_center()
                .child(text("No drives found").font(body_style()).color(DIM)),
        );
    }
    for (i, d) in s.drives.iter().enumerate() {
        let active = i == s.drive_index;
        list = list.child(
            row()
                .key(format!("drive-{i}"))
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(8.0)
                .items_center()
                .justify_between()
                .radius(3.0)
                .fill(if active { PANEL3 } else { MENU })
                .hover_fill(rgb(0x4a4a54))
                .on_press(move |s: &mut State| s.select_drive(i))
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .shrink()
                        .min_w(0.0)
                        .child(icon(&icons::DRIVE, 15.0))
                        .child(
                            text(d.label.clone())
                                .font(body_style())
                                .color(TEXT)
                                .shrink()
                                .truncate(),
                        ),
                )
                .child(
                    text(match d.space {
                        Space::Known(info) => format!("{} free", fmt_bytes(info.free)),
                        Space::Asking => "…".to_string(),
                        Space::SignIn => "Sign-in needed".to_string(),
                        Space::Offline => "Not available".to_string(),
                    })
                    .font(small_style())
                    .color(DIM),
                ),
        );
    }
    list = list
        .child(picker_sep())
        .child(picker_option(
            "pick-folder",
            &icons::FOLDER_OPEN,
            "Select Folder...",
            |s: &mut State, tx: &mut Tx| {
                s.picker_open = false;
                let mut opts = FileDialogOptions::new();
                opts.title = "Select Folder".into();
                opts.directory = current_dir_hint(s);
                opts.confirm_label = Some("Select".into());
                tx.open_folder(opts, |s: &mut State, result, _tx| match result {
                    Ok(Some(path)) => {
                        s.choose_folder_path(path);
                        s.scan_from_start();
                    }
                    Ok(None) => {}
                    Err(e) => s.scan_error = Some(format!("Folder dialog failed: {e}")),
                });
            },
        ))
        .child(picker_option(
            "pick-multi",
            &icons::FOLDER,
            "Select Multiple...",
            |s: &mut State, tx: &mut Tx| {
                s.picker_open = false;
                let mut opts = FileDialogOptions::new();
                opts.title = "Select Folders to Scan".into();
                opts.directory = current_dir_hint(s);
                opts.confirm_label = Some("Select".into());
                tx.open_folders(opts, |s: &mut State, result, _tx| match result {
                    Ok(Some(paths)) => {
                        s.choose_folders_paths(paths);
                        s.scan_from_start();
                    }
                    Ok(None) => {}
                    Err(e) => s.scan_error = Some(format!("Folders dialog failed: {e}")),
                });
            },
        ))
        .child(picker_option(
            "pick-mft",
            &icons::DRIVE,
            "Open MFT file...",
            |s: &mut State, tx: &mut Tx| {
                s.picker_open = false;
                let mut opts = FileDialogOptions::new()
                    .filter(
                        "MFT dumps and NTFS images",
                        &["mft", "bin", "img", "raw", "dd"],
                    )
                    .filter("All files", &["*"]);
                opts.title = "Open MFT File".into();
                opts.directory = current_dir_hint(s);
                tx.open_file(opts, |s: &mut State, result, _tx| match result {
                    Ok(Some(path)) => {
                        s.choose_mft_path(path);
                        s.scan_from_start();
                    }
                    Ok(None) => {}
                    Err(e) => s.scan_error = Some(format!("MFT file dialog failed: {e}")),
                });
            },
        ))
        .child(picker_option(
            "pick-csv",
            &icons::TYPE_LIST,
            "Open CSV file...",
            |s: &mut State, tx: &mut Tx| {
                s.picker_open = false;
                let mut opts = FileDialogOptions::new()
                    .filter("CSV files", &["csv"])
                    .filter("All files", &["*"]);
                opts.title = "Open CSV File".into();
                opts.directory = current_dir_hint(s);
                tx.open_file(opts, |s: &mut State, result, _tx| match result {
                    Ok(Some(path)) => {
                        s.choose_csv_path(path);
                        s.scan_from_start();
                    }
                    Ok(None) => {}
                    Err(e) => s.scan_error = Some(format!("CSV file dialog failed: {e}")),
                });
            },
        ));
    if s.tree.is_some() {
        list = list.child(picker_sep()).child(picker_option(
            "export-csv-btn",
            &icons::SAVE,
            "Export this scan as CSV...",
            |s: &mut State, tx: &mut Tx| {
                s.picker_open = false;
                let mut opts = FileDialogOptions::new().filter("CSV files", &["csv"]);
                opts.title = "Export Scan to CSV".into();
                opts.confirm_label = Some("Export".into());
                opts.file_name = Some(s.suggested_csv_name());
                tx.save_file(opts, |s: &mut State, result, _tx| match result {
                    Ok(Some(path)) => s.export_csv_to(path),
                    Ok(None) => {}
                    Err(e) => {
                        s.toast = Some((format!("CSV export dialog failed: {e}"), s.now + 4.0));
                    }
                });
            },
        ));
    }
    list
}

fn start_screen(s: &State) -> El {
    let mut root = col()
        .key("start-screen")
        .w_full()
        .h_full()
        .fill(BG)
        .child(header(s))
        .child(divider())
        .child(start_center(s));
    if s.picker_open {
        root = root.child(scan_dropdown(s));
    }
    root
}

fn header(s: &State) -> El {
    let bar = row()
        .key("header")
        .w_full()
        .h(HEADER_H)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .fill(PANEL);
    let mut r = scan_controls(s, bar).child(el().grow(1.0));
    if matches!(s.update_status, UpdateStatus::Available { .. }) {
        r = r.child(
            icon_button("check-updates-btn", &icons::UPDATE, "Update", true)
                .on_press(|s: &mut State| s.open_update_dialog()),
        );
    }
    if s.tree.is_some() {
        let files = s.view_mode == ViewMode::Files;
        let search_w = (s.win_w * 0.16).clamp(110.0, 230.0);
        let search = text_input(&s.search, type_::BODY)
            .key("search")
            .label(if files {
                "Filter files by name or path"
            } else {
                "Search this scan"
            })
            .placeholder(if files { "Filter" } else { "Search" }, DIM2)
            .color(TEXT)
            .align_y(Align::Center)
            .w(search_w)
            .h(28.0)
            .pl(28.0)
            .pr(8.0)
            .radius(4.0)
            .fill(PANEL2)
            .border(1.0, BORDER)
            .focus_border(ACCENT)
            .on_edit(|s: &mut State| &mut s.search)
            .on_submit(|s: &mut State, _tx: &mut Tx| s.search_submit());
        r =
            r.child(view_tabs(s))
                .child(
                    el().w(search_w)
                        .h(28.0)
                        .child(search)
                        .child(icon(&icons::SEARCH, 14.0).color(DIM2).absolute(8.0, 7.0)),
                )
                .child(
                    row()
                        .gap(2.0)
                        .items_center()
                        .child(
                            tool_button("map-btn", &icons::MAP, "Map", s.show_map).on_press(
                                |s: &mut State| {
                                    let show = !s.show_map;
                                    s.change_settings(|v| v.show_map = show);
                                    s.set_show_map(show);
                                },
                            ),
                        )
                        .child(
                            tool_button("types-btn", &icons::PIE, "File types", s.show_types)
                                .on_press(|s: &mut State| {
                                    let show = !s.show_types;
                                    s.change_settings(|v| v.show_types = show);
                                    s.show_types = show;
                                }),
                        ),
                );
    }
    r.child(
        tool_button(
            "settings-btn",
            &icons::SETTINGS,
            "Settings",
            s.settings_open,
        )
        .on_press(|s: &mut State| s.open_settings(SettingsTab::General)),
    )
}

fn crumbs(s: &State) -> El {
    let mut r = row()
        .key("crumbs")
        .h_full()
        .items_center()
        .shrink()
        .min_w(0.0)
        .clip_soft(0.0);
    let Some(tree) = &s.tree else {
        return r;
    };
    let chain = tree.path_nodes(s.cur_folder);
    for (i, id) in chain.iter().enumerate() {
        if i > 0 {
            r = r.child(icon(&icons::CHEVRON_RIGHT, 9.0).color(DIM2));
        }
        let name = tree.node(*id).name.to_string();
        let active = *id == s.cur_folder;
        let id_c = *id;
        r = r.child(
            text(name)
                .key(format!("crumb-{}", id_c))
                .font(small_style())
                .color(if active { TEXT } else { DIM })
                .px(5.0)
                .py(2.0)
                .radius(3.0)
                .hover_fill(HOVER)
                .shrink()
                .truncate()
                .on_press(move |s: &mut State, tx: &mut Tx| s.reveal_node(id_c, tx)),
        );
    }
    r
}

fn sort_header_cell(
    s: &State,
    header_key: &'static str,
    key: SortKey,
    width: Option<f32>,
    label: &'static str,
) -> El {
    let active = s.sort_key == key;
    let color = if active { TEXT } else { DIM };
    let mut content = row().h_full().items_center().gap(3.0);
    if let Some(w) = width {
        content = content.w(w).justify_end().px(6.0);
    } else {
        content = content.grow(1.0).shrink().px(8.0);
    }
    content = content.child(text(label).font(small_style()).color(color));
    if active {
        let arrow = if s.sort_desc {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_UP
        };
        content = content.child(icon(arrow, 10.0).color(color));
    }
    content
        .key(header_key)
        .on_press(move |s: &mut State| s.set_sort(key))
}

/// Folders or a flat list of files.
fn view_tabs(s: &State) -> El {
    let tab = |key: &str, ic: &'static Icon, label: &str, mode: ViewMode| -> El {
        let on = s.view_mode == mode;
        row()
            .key(key)
            .role("button")
            .h(24.0)
            .px(9.0)
            .gap(5.0)
            .items_center()
            .radius(3.0)
            .fill(if on { PANEL3 } else { PANEL2 })
            .hover_fill(rgb(0x41414b))
            .child(icon(ic, 14.0).color(if on { TEXT } else { DIM }))
            .child(
                text(label)
                    .font(small_style())
                    .color(if on { TEXT } else { DIM }),
            )
            .on_press(move |s: &mut State| s.set_view_mode(mode))
    };
    row()
        .key("view-tabs")
        .h(28.0)
        .px(2.0)
        .gap(2.0)
        .items_center()
        .radius(4.0)
        .fill(PANEL2)
        .child(tab(
            "view-tree-tab",
            &icons::VIEW_TREE,
            "Folders",
            ViewMode::Tree,
        ))
        .child(tab(
            "view-files-tab",
            &icons::VIEW_FILES,
            "Files",
            ViewMode::Files,
        ))
}

fn tree_pane(s: &State) -> El {
    if s.view_mode == ViewMode::Files {
        return col()
            .key("tree-pane")
            .grow(1.0)
            .shrink()
            .h_full()
            .min_w(0.0)
            .min_h(0.0)
            .fill(PANEL)
            .child(file_list(s));
    }

    let head = row()
        .key("tree-head")
        .w_full()
        .h(27.0)
        .items_center()
        .fill(PANEL2)
        .child(sort_header_cell(
            s,
            "sort-name",
            SortKey::Name,
            None,
            "Name",
        ))
        .child(sort_header_cell(
            s,
            "sort-pct",
            SortKey::Size,
            Some(COL_PCT),
            "% of Parent",
        ))
        .child(sort_header_cell(
            s,
            "sort-size",
            SortKey::Size,
            Some(COL_SIZE),
            "Size",
        ))
        .child(sort_header_cell(
            s,
            "sort-allocated",
            SortKey::Allocated,
            Some(COL_ALLOC),
            "Allocated",
        ))
        .child(fit(
            s,
            Column::Files,
            sort_header_cell(s, "sort-files", SortKey::Files, Some(COL_FILES), "Files"),
        ))
        .child(fit(
            s,
            Column::Folders,
            sort_header_cell(
                s,
                "sort-folders",
                SortKey::Folders,
                Some(COL_FOLDERS),
                "Folders",
            ),
        ))
        .child(fit(
            s,
            Column::Modified,
            sort_header_cell(
                s,
                "sort-modified",
                SortKey::Modified,
                Some(COL_MODIFIED),
                "Modified",
            ),
        ))
        .child(fit(
            s,
            Column::Attr,
            row()
                .w(COL_ATTR)
                .h_full()
                .items_center()
                .justify_end()
                .px(6.0)
                .child(text("Attr").font(small_style()).color(DIM)),
        ));

    let rows = col()
        .key("tree-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.display_len(),
            ROW_H,
            |s: &State, i| Cow::Owned(row_key(&s.display_row(i).0)),
            animated_tree_row,
        );
    let viewport = col()
        .key("tree-viewport")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(rows);
    col()
        .key("tree-pane")
        .grow(1.0)
        .shrink()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(PANEL)
        .child(head)
        .child(el().w_full().h(1.0).fill(DIVIDER))
        .child(viewport)
}

const FILE_NAME_W: f32 = 220.0;
const FILE_EXT_W: f32 = 54.0;
const FILE_PCT_W: f32 = 64.0;

fn file_sort_header_cell(
    s: &State,
    header_key: &'static str,
    key: FileSort,
    width: f32,
    label: &'static str,
    align_end: bool,
) -> El {
    let active = s.file_sort == key;
    let color = if active { TEXT } else { DIM };
    let mut content = row().h_full().items_center().gap(3.0).w(width);
    content = if align_end {
        content.justify_end().px(6.0)
    } else {
        content.px(8.0)
    };
    content = content.child(text(label).font(small_style()).color(color));
    if active {
        let arrow = if s.file_sort_desc {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_UP
        };
        content = content.child(icon(arrow, 10.0).color(color));
    }
    content
        .key(header_key)
        .on_press(move |s: &mut State| s.set_file_sort(key))
}

fn file_head(s: &State) -> El {
    row()
        .key("file-head")
        .w_full()
        .h(27.0)
        .items_center()
        .fill(PANEL2)
        .child(file_sort_header_cell(
            s,
            "fsort-name",
            FileSort::Name,
            file_name_w(s),
            "Name",
            false,
        ))
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .items_center()
                .px(6.0)
                .child(text("Folder").font(small_style()).color(DIM)),
        )
        .child(fit(
            s,
            Column::FileExt,
            row()
                .w(FILE_EXT_W)
                .h_full()
                .items_center()
                .px(6.0)
                .child(text("Ext").font(small_style()).color(DIM)),
        ))
        .child(file_sort_header_cell(
            s,
            "fsort-size",
            FileSort::Size,
            COL_SIZE,
            "Size",
            true,
        ))
        .child(file_sort_header_cell(
            s,
            "fsort-allocated",
            FileSort::Allocated,
            COL_ALLOC,
            "Allocated",
            true,
        ))
        .child(fit(
            s,
            Column::FileShare,
            row()
                .w(FILE_PCT_W)
                .h_full()
                .items_center()
                .justify_end()
                .px(6.0)
                .child(text("% of Scan").font(small_style()).color(DIM)),
        ))
        .child(fit(
            s,
            Column::FileModified,
            file_sort_header_cell(
                s,
                "fsort-modified",
                FileSort::Modified,
                COL_MODIFIED,
                "Modified",
                true,
            ),
        ))
        .child(fit(
            s,
            Column::FileAttr,
            row()
                .w(COL_ATTR)
                .h_full()
                .items_center()
                .justify_end()
                .px(6.0)
                .child(text("Attr").font(small_style()).color(DIM)),
        ))
}

fn file_list(s: &State) -> El {
    let rows = col()
        .key("file-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            s.file_rows.len(),
            ROW_H,
            |s: &State, i| Cow::Owned(format!("frow-{}", s.file_rows[i])),
            file_row,
        );
    let mut viewport = col()
        .key("file-viewport")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if s.file_collecting && !s.file_ready {
        viewport = viewport.child(
            row()
                .key("file-loading")
                .w_full()
                .h(84.0)
                .center()
                .child(text("Collecting files…").font(body_style()).color(DIM)),
        );
    } else if s.file_rows.is_empty() {
        let msg = if s.file_filter.is_empty() {
            "No files in this scan".to_string()
        } else {
            format!("No files match \"{}\"", s.file_filter)
        };
        viewport = viewport.child(
            row()
                .key("file-empty")
                .w_full()
                .h(84.0)
                .center()
                .child(text(msg).font(body_style()).color(DIM)),
        );
    }
    viewport = viewport.child(rows);
    col()
        .key("file-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(file_head(s))
        .child(el().w_full().h(1.0).fill(DIVIDER))
        .child(viewport)
}

fn file_row(s: &State, i: usize) -> El {
    let Some(tree) = &s.tree else {
        return el().w_full().h(ROW_H);
    };
    let Some(&id) = s.file_rows.get(i) else {
        return el().w_full().h(ROW_H);
    };
    let node = tree.node(id);
    let selected = s.is_file_highlighted(id);
    let hidden = crate::state::node_hidden(node);
    let deleted = s.is_deleted(id);
    let bg = if selected { SEL } else { PANEL };
    let hover_bg = if selected { SEL } else { HOVER };
    let primary = if selected {
        Color::WHITE
    } else if deleted || hidden {
        DIM2
    } else {
        TEXT
    };
    let secondary = if selected { Color::WHITE } else { DIM };

    let parent_path = if node.parent != saffron_engine::NONE {
        tree.path(node.parent)
    } else {
        String::new()
    };
    let ext = node.extension().unwrap_or_default();
    let ext_display = if ext.is_empty() {
        "—".to_string()
    } else {
        ext
    };
    let root_size = tree.node(tree.root).size;
    // Deleted entries no longer are a part of the total.
    let share = if root_size > 0 && !deleted {
        node.size as f64 * 100.0 / root_size as f64
    } else {
        0.0
    };
    let pct = if share >= 0.05 {
        format!("{share:.1}%")
    } else {
        String::new()
    };

    let icon_el = icon(icons::file_icon(node.name.as_ref()), 16.0);
    let icon_opacity = if deleted {
        if selected { 0.35 } else { 0.28 }
    } else if hidden {
        if selected { 0.72 } else { 0.5 }
    } else {
        1.0
    };
    let icon_el = if icon_opacity < 1.0 {
        icon_el.opacity(icon_opacity)
    } else {
        icon_el
    };
    let node_name = node.name.to_string();
    let name_len = node_name.len();
    let mut name_text = text(node_name)
        .font(body_style())
        .color(primary)
        .shrink()
        .truncate();
    if deleted {
        name_text = name_text.strike(
            0,
            name_len,
            Some(if selected { Color::WHITE } else { DANGER }),
        );
    }
    let name_cell = row()
        .w(file_name_w(s))
        .h_full()
        .items_center()
        .shrink()
        .pl(8.0)
        .pr(6.0)
        .gap(5.0)
        .child(icon_el)
        .child(name_text);
    let folder_cell = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .items_center()
        .px(6.0)
        .child(
            text(parent_path)
                .font(small_style())
                .color(secondary)
                .truncate(),
        );
    let ext_cell = row().w(FILE_EXT_W).h_full().items_center().px(6.0).child(
        text(ext_display)
            .font(small_style())
            .color(secondary)
            .truncate(),
    );
    let pct_cell = row()
        .w(FILE_PCT_W)
        .h_full()
        .items_center()
        .justify_end()
        .px(6.0)
        .child(text(pct).font(small_style()).color(secondary).truncate());

    let shell = row()
        .w_full()
        .h(ROW_H)
        .items_center()
        .fill(bg)
        .hover_fill(hover_bg)
        .on_press(move |s: &mut State, tx: &mut Tx| s.select_file_list(id, tx))
        .on_double_press(move |s: &mut State, tx: &mut Tx| {
            if tx.mods().is_empty() {
                s.open_node(id);
            }
        });
    selectable(shell, id, false)
        .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
            s.context_press(id, false, p.x, p.y)
        })
        .child(name_cell)
        .child(folder_cell)
        .child(fit(s, Column::FileExt, ext_cell))
        .child(num_cell(COL_SIZE, fmt_bytes(node.size), primary))
        .child(num_cell(COL_ALLOC, fmt_bytes(node.allocated), secondary))
        .child(fit(s, Column::FileShare, pct_cell))
        .child(fit(
            s,
            Column::FileModified,
            num_cell(COL_MODIFIED, fmt_modified(node.modified), secondary),
        ))
        .child(fit(
            s,
            Column::FileAttr,
            num_cell(COL_ATTR, attr_text(node.attributes), secondary),
        ))
}

/// Read-only, hidden and system. What every folder or file has goes without saying.
fn attr_text(attributes: u32) -> String {
    [(1, 'R'), (2, 'H'), (4, 'S')]
        .into_iter()
        .filter(|(bit, _)| attributes & bit != 0)
        .map(|(_, letter)| letter)
        .collect()
}

/// Ctrl-click, Shift-click and Ctrl+Shift-click multi-selection.
fn selectable(row: El, id: u32, group: bool) -> El {
    row.on_press_with(Mods::CMD, move |s: &mut State| {
        s.click_select(id, group, true, false)
    })
    .on_press_with(Mods::SHIFT, move |s: &mut State| {
        s.click_select(id, group, false, true)
    })
    .on_press_with(Mods::CMD | Mods::SHIFT, move |s: &mut State| {
        s.click_select(id, group, true, true)
    })
}

/// Width of the table, next to the file types.
fn table_w(s: &State) -> f32 {
    s.win_w
        - if s.show_types {
            s.types_w + SPLITTER_H
        } else {
            0.0
        }
}

/// Leave a column out when the names would get too little room. The least useful go first.
fn fit(s: &State, column: Column, cell: El) -> El {
    let sizes = COL_SIZE + COL_ALLOC;
    let folders = 220.0 + COL_PCT + sizes + COL_FILES;
    let files = FILE_NAME_W + 60.0 + sizes;
    let needs = match column {
        Column::Files => folders,
        Column::Modified => folders + COL_MODIFIED,
        Column::Folders => folders + COL_MODIFIED + COL_FOLDERS,
        Column::Attr => folders + COL_MODIFIED + COL_FOLDERS + COL_ATTR,
        Column::FileModified => files + COL_MODIFIED,
        Column::FileShare => files + COL_MODIFIED + FILE_PCT_W,
        Column::FileExt => files + COL_MODIFIED + FILE_PCT_W + FILE_EXT_W,
        Column::FileAttr => files + COL_MODIFIED + FILE_PCT_W + FILE_EXT_W + COL_ATTR,
    };
    if table_w(s) >= needs { cell } else { el() }
}

/// Name column of the file list; the folder gets the rest.
fn file_name_w(s: &State) -> f32 {
    (table_w(s) - COL_SIZE - COL_ALLOC - 60.0).clamp(120.0, FILE_NAME_W)
}

#[derive(Clone, Copy)]
enum Column {
    Files,
    Modified,
    Folders,
    Attr,
    FileModified,
    FileShare,
    FileExt,
    FileAttr,
}

fn num_cell(width: f32, value: String, color: Color) -> El {
    row()
        .w(width)
        .h_full()
        .items_center()
        .justify_end()
        .px(6.0)
        .child(text(value).font(body_style()).color(color).truncate())
}

fn pct_cell(share: f64, label: String, selected: bool) -> El {
    let mut cell = el().w(COL_PCT).h_full();
    let frac = (share / 100.0).clamp(0.0, 1.0) as f32;
    let bar_w = ((COL_PCT - 10.0) * frac).max(0.0);
    if share >= 0.05 && bar_w > 1.0 {
        cell = cell.child(
            el().absolute(4.0, 6.0)
                .w(bar_w)
                .h(ROW_H - 12.0)
                .radius(2.0)
                .fill(if selected { rgb(0x3b6c9a) } else { BAR }),
        );
    }
    cell.child(
        row()
            .absolute(0.0, 0.0)
            .w(COL_PCT)
            .h_full()
            .items_center()
            .justify_end()
            .px(6.0)
            .child(
                text(label)
                    .font(small_style())
                    .color(if selected { Color::WHITE } else { DIM })
                    .truncate(),
            ),
    )
}

fn is_drive_root_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// A row clipped to its current height while unfolding or folding: its bottom edge stays
/// visible, so entries slide out from under their folder and back into it. The wrapper is
/// always present so a row keeps its identity when the animation ends.
fn animated_tree_row(s: &State, i: usize) -> El {
    let (r, frac) = s.display_row(i);
    col()
        .w_full()
        .h(ROW_H * frac)
        .clip_y()
        .justify_end()
        .child(tree_row(s, r).key("cells"))
}

fn tree_row(s: &State, r: Row) -> El {
    let Some(tree) = &s.tree else {
        return el().w_full().h(ROW_H);
    };
    let node = tree.node(r.node);
    let parent_size = if node.parent != saffron_engine::NONE {
        tree.node(node.parent).size
    } else {
        node.size
    };
    let loose = if r.kind == RowKind::FilesGroup {
        crate::state::loose_file_stats(tree, r.node)
    } else {
        crate::state::LooseStats::default()
    };
    let selected = s.is_row_highlighted(&r);
    let hidden = crate::state::node_hidden(node);
    let deleted = s.is_deleted(r.node);
    let bg = if selected { SEL } else { PANEL };
    let hover_bg = if selected { SEL } else { HOVER };

    let mut name_cell = row()
        .grow(1.0)
        .shrink()
        .h_full()
        .items_center()
        .pl(4.0)
        .pr(6.0);
    // Vertical tree guide lines for ancestor levels.
    for _ in 0..r.depth {
        name_cell = name_cell.child(
            row()
                .w(15.0)
                .h_full()
                .justify_center()
                .child(el().w(1.0).h_full().fill(GUIDE)),
        );
    }

    let marker: El = match r.kind {
        RowKind::Dir => {
            let expanded = s.expanded.contains(&r.node);
            let id = r.node;
            let chev = if expanded {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            };
            row().w(19.0).h_full().center().child(
                el().key(format!("exp-{id}"))
                    .size(14.0, 14.0)
                    .center()
                    .radius(2.0)
                    .fill(PANEL2)
                    .border(1.0, GUIDE)
                    .hover_fill(PANEL3)
                    .child(icon(chev, 9.0).color(DIM))
                    .on_press(move |s: &mut State| s.toggle_dir(id)),
            )
        }
        RowKind::FilesGroup => {
            let open = s.files_open.contains(&r.node);
            let id = r.node;
            let chev = if open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            };
            row().w(19.0).h_full().center().child(
                el().key(format!("files-exp-{id}"))
                    .size(14.0, 14.0)
                    .center()
                    .radius(2.0)
                    .fill(PANEL2)
                    .border(1.0, GUIDE)
                    .hover_fill(PANEL3)
                    .child(icon(chev, 9.0).color(DIM))
                    .on_press(move |s: &mut State| s.toggle_files(id)),
            )
        }
        RowKind::File => row().w(19.0).h_full(),
    };
    name_cell = name_cell.child(marker);

    // Folder/file icon slot: vertically centered in the row (files groups have no icon).
    if r.kind != RowKind::FilesGroup {
        let icon_el = match r.kind {
            RowKind::Dir => {
                let is_drive = r.node == tree.root && is_drive_root_name(node.name.as_ref());
                let expanded = s.expanded.contains(&r.node);
                let ic = if is_drive {
                    &icons::DRIVE
                } else if expanded {
                    &icons::FOLDER_OPEN
                } else {
                    &icons::FOLDER
                };
                icon(ic, 16.0)
            }
            RowKind::File => icon(icons::file_icon(node.name.as_ref()), 16.0),
            RowKind::FilesGroup => unreachable!(),
        };
        let icon_opacity = if deleted {
            if selected { 0.35 } else { 0.28 }
        } else if hidden {
            if selected { 0.72 } else { 0.5 }
        } else {
            1.0
        };
        let icon_el = if icon_opacity < 1.0 {
            icon_el.opacity(icon_opacity)
        } else {
            icon_el
        };
        name_cell = name_cell.child(
            row()
                .w(19.0)
                .h_full()
                .items_center()
                .justify_center()
                .child(icon_el),
        );
    }

    let (label, style) = match r.kind {
        RowKind::Dir => (node.name.to_string(), dir_style()),
        RowKind::File => (node.name.to_string(), body_style()),
        RowKind::FilesGroup => {
            let word = if loose.files == 1 { "File" } else { "Files" };
            (
                format!(
                    "[{} {} in {}]",
                    fmt_thousands(loose.files),
                    word,
                    tree.path(r.node)
                ),
                body_style(),
            )
        }
    };
    let text_color = if deleted {
        if selected { Color::WHITE } else { DIM2 }
    } else if selected {
        Color::WHITE
    } else if hidden || r.kind == RowKind::FilesGroup {
        DIM
    } else {
        TEXT
    };
    let text_ml = if r.kind == RowKind::FilesGroup {
        2.0
    } else {
        4.0
    };
    let label_len = label.len();
    let mut label_el = text(label)
        .font(if hidden && r.kind == RowKind::Dir && !selected {
            TextStyle::new(12.5, 400.0)
        } else {
            style
        })
        .color(text_color)
        .shrink()
        .truncate()
        .ml(text_ml);
    if deleted {
        label_el = label_el.strike(
            0,
            label_len,
            Some(if selected { Color::WHITE } else { DANGER }),
        );
    }
    name_cell = name_cell.child(label_el);

    let share = if deleted {
        0.0
    } else if r.kind == RowKind::FilesGroup {
        // Loose files are a share of the containing folder, not of its parent folder.
        if node.size > 0 {
            loose.size as f64 * 100.0 / node.size as f64
        } else {
            0.0
        }
    } else if r.kind == RowKind::Dir || r.kind == RowKind::File {
        if parent_size > 0 {
            node.size as f64 * 100.0 / parent_size as f64
        } else {
            0.0
        }
    } else {
        0.0
    };
    let pct = if share >= 0.05 {
        format!("{share:.1}%")
    } else {
        String::new()
    };
    let blank = String::new();
    let files = match r.kind {
        RowKind::File => blank.clone(),
        RowKind::FilesGroup => fmt_compact(loose.files),
        RowKind::Dir => fmt_compact(node.files),
    };
    let folders = match r.kind {
        RowKind::File => blank.clone(),
        RowKind::FilesGroup => "0".to_string(),
        RowKind::Dir => fmt_compact(node.dirs),
    };
    let display_size = if r.kind == RowKind::FilesGroup {
        loose.size
    } else {
        node.size
    };
    let display_alloc = if r.kind == RowKind::FilesGroup {
        loose.allocated
    } else {
        node.allocated
    };
    let display_modified = if r.kind == RowKind::FilesGroup {
        loose.modified
    } else {
        node.modified
    };
    let attr = match r.kind {
        RowKind::FilesGroup => String::new(),
        _ => attr_text(node.attributes),
    };

    let primary = if selected {
        Color::WHITE
    } else if hidden {
        DIM2
    } else {
        TEXT
    };
    let secondary = if selected { Color::WHITE } else { DIM };

    let shell = row()
        .w_full()
        .h(ROW_H)
        .items_center()
        .fill(bg)
        .hover_fill(hover_bg);
    let shell = match r.kind {
        RowKind::Dir => {
            let id = r.node;
            shell
                .on_press(move |s: &mut State, tx: &mut Tx| s.select_node(id, tx))
                .on_double_press(move |s: &mut State, tx: &mut Tx| {
                    if tx.mods().is_empty() {
                        s.open_node(id);
                    }
                })
                .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                    s.context_press(id, false, p.x, p.y)
                })
        }
        RowKind::File => {
            let id = r.node;
            shell
                .on_press(move |s: &mut State, tx: &mut Tx| s.select_file(id, tx))
                .on_double_press(move |s: &mut State, tx: &mut Tx| {
                    if tx.mods().is_empty() {
                        s.open_node(id);
                    }
                })
                .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                    s.context_press(id, false, p.x, p.y)
                })
        }
        RowKind::FilesGroup => {
            let id = r.node;
            shell
                .on_press(move |s: &mut State, tx: &mut Tx| s.select_group(id, tx))
                .on_double_press(move |s: &mut State, tx: &mut Tx| {
                    if tx.mods().is_empty() {
                        s.toggle_files(id);
                    }
                })
                .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                    s.context_press(id, true, p.x, p.y)
                })
        }
    };
    selectable(shell, r.node, r.kind == RowKind::FilesGroup)
        .child(name_cell)
        .child(pct_cell(share, pct, selected))
        .child(num_cell(COL_SIZE, fmt_bytes(display_size), primary))
        .child(num_cell(COL_ALLOC, fmt_bytes(display_alloc), secondary))
        .child(fit(s, Column::Files, num_cell(COL_FILES, files, secondary)))
        .child(fit(
            s,
            Column::Folders,
            num_cell(COL_FOLDERS, folders, secondary),
        ))
        .child(fit(
            s,
            Column::Modified,
            num_cell(COL_MODIFIED, fmt_modified(display_modified), secondary),
        ))
        .child(fit(s, Column::Attr, num_cell(COL_ATTR, attr, secondary)))
}

fn splitter(s: &State) -> El {
    let _ = s;
    el().key("splitter")
        .w_full()
        .h(SPLITTER_H)
        .fill(BORDER)
        .hover_fill(rgb(0x8c8c95))
        .cursor(Cursor::ResizeRow)
        .on_drag(|s: &mut State, d: &mut Drag, _tx: &mut Tx| match d.phase {
            Phase::Down => {
                s.split_start = s.split_frac;
                s.dragging_split = true;
            }
            Phase::Move => {
                let delta = d.dy / s.main_h.max(1.0);
                s.split_frac = (s.split_start + delta).clamp(0.15, 0.85);
                s.dragging_split = true;
            }
            Phase::Up => {
                s.finish_split_drag();
            }
        })
}

fn types_splitter(s: &State) -> El {
    let _ = s;
    el().key("types-splitter")
        .w(SPLITTER_H)
        .h_full()
        .fill(DIVIDER)
        .hover_fill(rgb(0x8c8c95))
        .cursor(Cursor::ResizeColumn)
        .on_drag(|s: &mut State, d: &mut Drag, _tx: &mut Tx| match d.phase {
            Phase::Down => {
                s.types_drag_start_w = s.types_w;
            }
            Phase::Move => {
                let max = (s.win_w * TYPES_MAX_FRAC).max(TYPES_MIN_W);
                s.types_w = (s.types_drag_start_w - d.dx).clamp(TYPES_MIN_W, max);
            }
            Phase::Up => {}
        })
}

fn map_pane(s: &State) -> El {
    col()
        .key("map-pane")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(MAP_BG)
        .child(map_element(s))
}

fn map_element(s: &State) -> El {
    let mut m = el()
        .key("treemap")
        .w_full()
        .h_full()
        .min_h(0.0)
        .on_layout(|s: &mut State, rect: [f32; 4]| s.resize_map(rect[2], rect[3]))
        .on_pointer_move_local(|s: &mut State, p: PointerEvent, _tx: &mut Tx| {
            if !s.map_layout_matches() {
                return;
            }
            let hit = treemap::hit_test(&s.tiles, p.x, p.y);
            if s.hover_tile != hit
                || (s.hover_pos.0 - p.x).abs() > 0.5
                || (s.hover_pos.1 - p.y).abs() > 0.5
            {
                s.hover_tile = hit;
                s.hover_pos = (p.x, p.y);
            }
        })
        .on_hover_change(|s: &mut State, inside: bool, _tx: &mut Tx| {
            if !inside && s.hover_tile.is_some() {
                s.hover_tile = None;
            }
        })
        .on_press(|s: &mut State, tx: &mut Tx| {
            if let Some(i) = s.hover_tile
                && let Some(node) = s.tiles.get(i).map(|t| t.node)
            {
                s.reveal_node(node, tx);
            }
        })
        .on_secondary_press_local(|s: &mut State, p: PointerEvent, tx: &mut Tx| {
            if !s.map_layout_matches() {
                return;
            }
            if let Some(i) = treemap::hit_test(&s.tiles, p.x, p.y)
                && let Some(node) = s.tiles.get(i).map(|t| t.node)
            {
                let wp = p.window();
                if !s.multi.as_ref().is_some_and(|m| m.contains(&node)) {
                    s.reveal_node(node, tx);
                }
                s.open_context_menu(node, wp.x, wp.y);
            }
        });

    if let Some(base) = &s.base {
        m = m.child(
            el().key("treemap-base")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .pixels(base),
        );
    }
    if s.base.is_none() && s.map_busy() {
        m = m.child(
            row()
                .absolute(8.0, 8.0)
                .child(text("Drawing the map…").font(body_style()).color(DIM)),
        );
    }
    if s.map_layout_matches() {
        for l in &s.labels {
            m = m.child(map_label_el(l));
        }
        if s.tiles.is_empty() {
            m = m.child(
                row()
                    .absolute(8.0, 8.0)
                    .child(text("no tiles").font(body_style()).color(DIM)),
            );
        }
        if let Some(t) = s.hover_tile.and_then(|i| s.tiles.get(i)) {
            let r = t.rect;
            m = m.child(
                el().key("hover-overlay")
                    .absolute(r.x as f32, r.y as f32)
                    .size((r.w as f32).max(1.0), (r.h as f32).max(1.0))
                    .border(1.0, Color::WHITE.alpha(0.55)),
            );
        }
        let outline = |i: usize, key: String| {
            s.tiles.get(i).map(|t| {
                let r = t.rect;
                el().key(key)
                    .absolute(r.x as f32, r.y as f32)
                    .size((r.w as f32).max(1.0), (r.h as f32).max(1.0))
                    .border(2.0, Color::WHITE)
            })
        };
        if let Some(multi) = &s.multi {
            for i in multi.iter().filter_map(|&id| s.tile_for_node(id)).take(500) {
                if let Some(o) = outline(i, format!("selection-{i}")) {
                    m = m.child(o);
                }
            }
        } else if let Some(o) = s
            .sel_tile
            .and_then(|i| outline(i, "selection-overlay".into()))
        {
            m = m.child(o);
        }
        if let Some(tip) = map_tooltip(s) {
            m = m.child(tip);
        }
    }
    m
}

fn map_label_el(l: &MapLabel) -> El {
    row().absolute(l.x, l.y).w(l.w).h(l.h).items_center().child(
        text(l.text.clone())
            .font(label_style())
            .color(Color::WHITE.alpha(if l.header { 0.96 } else { 0.92 }))
            .text_shadow(0.0, 1.0, 2.0, black_alpha(0.75))
            .truncate(),
    )
}

fn map_tooltip(s: &State) -> Option<El> {
    let tree = s.tree.as_ref()?;
    let i = s.hover_tile?;
    let t = s.tiles.get(i)?;
    let n = tree.node(t.node);
    let w = 330.0;
    let h = 66.0;
    let mut x = s.hover_pos.0 + 14.0;
    let mut y = s.hover_pos.1 + 16.0;
    if x + w > s.map_w - 4.0 {
        x = s.hover_pos.0 - w - 12.0;
    }
    if y + h > s.map_h - 4.0 {
        y = s.hover_pos.1 - h - 12.0;
    }
    let x = x.max(4.0);
    let y = y.max(4.0);
    let ic = if n.is_dir {
        if t.subdivided {
            &icons::FOLDER_OPEN
        } else {
            &icons::FOLDER
        }
    } else {
        icons::file_icon(n.name.as_ref())
    };
    Some(
        col()
            .key("map-tip")
            .absolute(x, y)
            .w(w)
            .padding(7.0)
            .gap(3.0)
            .radius(5.0)
            .fill(PANEL2)
            .border(1.0, BORDER)
            .shadow(4.0, 12.0, black_alpha(0.4))
            .child(
                row().gap(6.0).items_center().child(icon(ic, 16.0)).child(
                    text(n.name.to_string())
                        .font(bold_style())
                        .color(TEXT)
                        .shrink()
                        .truncate(),
                ),
            )
            .child(
                text(tree.path(t.node))
                    .font(small_style())
                    .color(DIM)
                    .truncate(),
            )
            .child(
                text({
                    let mut line = format!(
                        "{} logical · {} allocated{}",
                        fmt_bytes(n.size),
                        fmt_bytes(n.allocated),
                        if n.is_dir { " · folder" } else { "" }
                    );
                    if s.is_deleted(t.node) {
                        line.push_str(" · deleted (Scan to refresh)");
                    }
                    line
                })
                .font(small_style())
                .color(if s.is_deleted(t.node) { DANGER } else { TEXT })
                .truncate(),
            ),
    )
}

fn types_panel(s: &State, width: f32) -> El {
    let list_head = row()
        .key("ext-head")
        .w_full()
        .h(27.0)
        .px(6.0)
        .gap(5.0)
        .items_center()
        .fill(PANEL2)
        .child(
            text("File type")
                .font(small_style())
                .color(DIM)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            row()
                .w(36.0)
                .justify_end()
                .child(text("%").font(small_style()).color(DIM)),
        )
        .child(
            row()
                .w(54.0)
                .justify_end()
                .child(text("Size").font(small_style()).color(DIM)),
        )
        .child(
            row()
                .w(62.0)
                .justify_end()
                .child(text("Allocated").font(small_style()).color(DIM)),
        )
        .child(
            row()
                .w(40.0)
                .justify_end()
                .child(text("Files").font(small_style()).color(DIM)),
        );
    let body: El = if s.extensions.is_empty() {
        let msg = if s.ext_pending == Some(s.cur_folder) {
            "computing…"
        } else {
            "no files"
        };
        col()
            .key("ext-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(text(msg).font(body_style()).color(DIM))
    } else {
        let count = s.extensions.len().min(EXT_ROWS_CAP);
        let rows = col()
            .key("ext-rows")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                count,
                24.0,
                |_: &State, i| Cow::Owned(format!("ext-{i}")),
                ext_row,
            );
        col()
            .key("ext-viewport")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
    };
    col()
        .key("types-panel")
        .w(width)
        .h_full()
        .min_h(0.0)
        .fill(PANEL)
        .child(list_head)
        .child(divider())
        .child(body)
}

fn ext_row(s: &State, i: usize) -> El {
    let Some(e) = s.extensions.get(i) else {
        return el().w_full().h(24.0);
    };
    let total = s
        .tree
        .as_ref()
        .map(|t| t.node(s.cur_folder).size)
        .unwrap_or(1)
        .max(1);
    let pct = e.size as f64 * 100.0 / total as f64;
    let [r, g, b] = treemap::file_rgb(&e.extension);
    let label = if e.extension.is_empty() {
        "(none)".to_string()
    } else {
        format!(".{}", e.extension)
    };
    row()
        .w_full()
        .h(24.0)
        .items_center()
        .px(6.0)
        .gap(5.0)
        .hover_fill(HOVER)
        // The colour these files have on the map.
        .child(
            row().w(16.0).justify_center().child(
                el().size(10.0, 10.0)
                    .radius(2.0)
                    .fill(rgb(u32::from_be_bytes([0, r, g, b]))),
            ),
        )
        .child(
            text(label)
                .font(body_style())
                .color(if e.extension.is_empty() { DIM } else { TEXT })
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            row().w(36.0).justify_end().child(
                text(if pct >= 0.05 {
                    format!("{pct:.0}%")
                } else {
                    String::new()
                })
                .font(small_style())
                .color(DIM),
            ),
        )
        .child(
            row().w(54.0).justify_end().child(
                text(fmt_bytes(e.size))
                    .font(small_style())
                    .color(TEXT)
                    .truncate(),
            ),
        )
        .child(
            row().w(62.0).justify_end().child(
                text(fmt_bytes(e.allocated))
                    .font(small_style())
                    .color(DIM)
                    .truncate(),
            ),
        )
        .child(
            row().w(40.0).justify_end().child(
                text(fmt_compact(e.files))
                    .font(small_style())
                    .color(DIM)
                    .truncate(),
            ),
        )
}

/// Where the selection is, what just happened, and the task button.
fn footer(s: &State) -> El {
    row()
        .key("footer")
        .w_full()
        .h(FOOTER_H)
        .pl(6.0)
        .pr(10.0)
        .gap(12.0)
        .items_center()
        .fill(PANEL)
        .child(crumbs(s))
        .child(el().grow(1.0))
        .child(
            text(status_text(s))
                .key("status")
                .font(small_style())
                .color(DIM)
                .shrink()
                .truncate(),
        )
        .child(dialogs::tasks_button(s, "tasks-btn"))
}

fn status_text(s: &State) -> String {
    if let Some((message, _)) = &s.toast {
        return message.clone();
    }
    let Some(tree) = &s.tree else {
        return String::new();
    };
    if let Some(multi) = &s.multi {
        let (mut size, mut allocated) = (0u64, 0u64);
        for id in s.selection_roots() {
            size += tree.node(id).size;
            allocated += tree.node(id).allocated;
        }
        return format!(
            "{} selected  ·  {} ({} allocated)",
            fmt_thousands(multi.len() as u64),
            fmt_bytes(size),
            fmt_bytes(allocated)
        );
    }
    if s.view_mode == ViewMode::Files {
        if s.file_collecting {
            return if s.file_ready {
                "Updating the list…".into()
            } else {
                String::new()
            };
        }
        if !s.file_filter.is_empty() {
            return format!(
                "{} of {} files",
                fmt_thousands(s.file_rows.len() as u64),
                fmt_thousands(tree.node(tree.root).files)
            );
        }
    }
    String::new()
}

fn search_popup(s: &State) -> Option<El> {
    if s.view_mode == ViewMode::Files {
        return None;
    }
    let q = s.search.text.trim();
    if !s.search_open || q.chars().count() < SEARCH_MIN_LEN {
        return None;
    }
    let mut box_el = col()
        .key("search-results")
        .absolute((s.win_w - 612.0).max(8.0), HEADER_H + 4.0)
        .w(600.0)
        .fill(MENU)
        .border(1.0, BORDER)
        .radius(6.0)
        .shadow(8.0, 18.0, black_alpha(0.45));
    let stale = s
        .search_results
        .as_ref()
        .map(|_| s.search_query != q || s.search_pending)
        .unwrap_or(true);
    if stale {
        box_el = box_el.child(
            row()
                .w_full()
                .px(10.0)
                .py(9.0)
                .child(text("searching…").font(body_style()).color(DIM)),
        );
    } else if let Some(res) = &s.search_results {
        if res.hits.is_empty() {
            box_el = box_el.child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(9.0)
                    .child(text("no matches").font(body_style()).color(DIM)),
            );
        } else {
            let count = res.hits.len();
            let list_h = (count as f32 * 40.0).clamp(40.0, 440.0);
            let rows = col()
                .key("search-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    count,
                    40.0,
                    |_: &State, i| Cow::Owned(format!("hit-{i}")),
                    hit_row,
                );
            box_el = box_el.child(
                col()
                    .key("search-list")
                    .w_full()
                    .h(list_h)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(rows),
            );
        }
    } else {
        box_el = box_el.child(
            row()
                .w_full()
                .px(10.0)
                .py(9.0)
                .child(text("type to search").font(body_style()).color(DIM)),
        );
    }
    Some(box_el)
}

fn hit_row(s: &State, i: usize) -> El {
    let Some(tree) = &s.tree else {
        return el().w_full().h(40.0);
    };
    let Some(res) = &s.search_results else {
        return el().w_full().h(40.0);
    };
    let Some(&id) = res.hits.get(i) else {
        return el().w_full().h(40.0);
    };
    let n = tree.node(id);
    let ic = if n.is_dir {
        &icons::FOLDER
    } else {
        icons::file_icon(n.name.as_ref())
    };
    row()
        .w_full()
        .h(40.0)
        .px(10.0)
        .gap(9.0)
        .items_center()
        .hover_fill(SEL)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.close_search();
            s.reveal_node(id, tx);
        })
        .child(icon(ic, 16.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .gap(1.0)
                .child(
                    text(n.name.to_string())
                        .font(body_style())
                        .color(TEXT)
                        .truncate(),
                )
                .child(
                    text(tree.path(id))
                        .font(small_style())
                        .color(DIM)
                        .truncate(),
                ),
        )
        .child(text(fmt_bytes(n.size)).font(body_style()).color(DIM))
}

fn context_menu_row(
    key: &str,
    ic: &'static Icon,
    label: &'static str,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("menuitem")
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(9.0)
        .items_center()
        .radius(3.0)
        .hover_fill(SEL)
        .on_press(move |s: &mut State, tx: &mut Tx| on_press(s, tx))
        .child(icon(ic, 15.0).color(TEXT))
        .child(
            text(label)
                .font(body_style())
                .color(TEXT)
                .shrink()
                .truncate(),
        )
}

/// An entry that can't be used: no highlight, a press does nothing and leaves the menu open, and
/// resting on it says why (see [`tip`]).
fn disabled_menu_row(key: &'static str, ic: &'static Icon, label: &'static str) -> El {
    let entry = context_menu_row(key, ic, label, |_, _| {})
        .hover_fill(MENU)
        .opacity(0.5);
    with_tip(entry, key, "").label(label)
}

const CONTEXT_W: f32 = 226.0;

fn context_sep() -> El {
    row()
        .w_full()
        .py(4.0)
        .child(el().w_full().h(1.0).fill(DIVIDER))
}

fn context_menu(s: &State) -> Option<El> {
    let menu = s.context_menu?;
    let tree = s.tree.as_ref()?;
    let node = tree.node(menu.node);
    let is_dir = node.is_dir;
    let id = menu.node;

    let backdrop = el()
        .key("context-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(black_alpha(0.002))
        .on_press(|s: &mut State| s.close_context_menu())
        .on_secondary_press(|s: &mut State, _p: PointerPress, _tx: &mut Tx| s.close_context_menu());

    // 8 items (28 px) + 3 separators (9 px) + panel padding (8 px) = 259 px; a files group
    // drops Cut, Copy, Delete and one separator.
    let can_compress = CAN_COMPRESS && !menu.group && !s.tree_imported;
    let can_uncompress = can_compress && s.compress_blocker().is_none() && s.can_uncompress();
    let w = CONTEXT_W;
    let h = if menu.group { 166.0 } else { 260.0 }
        + if can_compress { 28.0 } else { 0.0 }
        + if can_uncompress { 28.0 } else { 0.0 };
    let x = menu.x.min((s.win_w - w - 6.0).max(4.0)).max(4.0);
    let y = menu.y.min((s.win_h - h - 6.0).max(4.0)).max(4.0);

    let mut panel = col()
        .key("context-menu")
        .absolute(x, y)
        .w(w)
        .padding(4.0)
        .fill(MENU)
        .border(1.0, BORDER)
        .radius(6.0)
        .shadow(6.0, 18.0, black_alpha(0.5));

    if is_dir {
        panel = panel
            .child(context_menu_row(
                "ctx-open",
                &icons::FOLDER_OPEN,
                "Open in File Explorer",
                move |s, _tx| s.context_open(id),
            ))
            .child(context_menu_row(
                "ctx-reveal",
                &icons::FOLDER_LOCATE,
                "Open file location",
                move |s, _tx| s.context_reveal(id),
            ));
    } else {
        panel = panel
            .child(context_menu_row(
                "ctx-open",
                &icons::OPEN_EXTERNAL,
                "Open",
                move |s, _tx| s.context_open(id),
            ))
            .child(context_menu_row(
                "ctx-reveal",
                &icons::FOLDER_LOCATE,
                "Open file location",
                move |s, _tx| s.context_reveal(id),
            ));
    }
    panel = panel.child(context_sep());
    if !menu.group {
        panel = panel
            .child(context_menu_row(
                "ctx-cut",
                &icons::CUT,
                "Cut",
                move |s, tx| s.context_clipboard(id, true, tx),
            ))
            .child(context_menu_row(
                "ctx-copy",
                &icons::COPY,
                "Copy",
                move |s, tx| s.context_clipboard(id, false, tx),
            ));
    }
    panel = panel
        .child(context_menu_row(
            "ctx-copy-path",
            &icons::COPY,
            "Copy path",
            move |s, tx| s.context_copy_path(id, tx),
        ))
        .child(context_menu_row(
            "ctx-copy-name",
            &icons::COPY,
            "Copy name",
            move |s, tx| s.context_copy_name(id, tx),
        ))
        .child(context_sep());
    if can_compress {
        panel = panel.child(if s.compress_blocker().is_some() {
            disabled_menu_row("ctx-compress", &icons::COMPRESS, "Compress")
        } else {
            context_menu_row(
                "ctx-compress",
                &icons::COMPRESS,
                "Compress",
                move |s, _tx| s.compress_node(id, false),
            )
        });
    }
    if can_uncompress {
        panel = panel.child(context_menu_row(
            "ctx-uncompress",
            &icons::EXPAND,
            "Uncompress",
            move |s, _tx| s.compress_node(id, true),
        ));
    }
    panel = panel.child(context_menu_row(
        "ctx-properties",
        &icons::INFO,
        "Properties",
        move |s, _tx| s.context_properties(id),
    ));
    if !menu.group {
        panel = panel.child(context_sep()).child(context_menu_row(
            "ctx-delete",
            &icons::TRASH,
            "Delete",
            move |s, _tx| {
                let asked = if s.multi.as_ref().is_some_and(|m| m.contains(&id)) {
                    s.request_delete_selection(false)
                } else {
                    s.request_delete_node(id, false)
                };
                if !asked {
                    s.close_context_menu();
                }
            },
        ));
    }

    Some(
        col()
            .key("context-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .child(backdrop)
            .child(panel),
    )
}

fn prop_row(label: &str, value: String) -> El {
    row()
        .w_full()
        .items_start()
        .gap(10.0)
        .child(text(label).font(small_style()).color(DIM).w(104.0).shrink())
        .child(
            text(value)
                .font(body_style())
                .color(TEXT)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
}

fn properties_dialog(s: &State) -> Option<El> {
    let id = s.properties_node?;
    let info = s.properties_info(id)?;
    let kind = if info.is_dir { "Folder" } else { "File" };
    let ic = if info.is_dir {
        &icons::FOLDER
    } else {
        icons::file_icon(&info.name)
    };

    let backdrop = el()
        .key("properties-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(black_alpha(0.45))
        .on_press(|s: &mut State| s.close_properties());

    let header = row()
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(PANEL2)
        .child(icon(ic, 18.0))
        .child(
            text(format!("{} Properties", info.name))
                .font(bold_style())
                .color(TEXT)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            el().key("props-close")
                .role("button")
                .size(26.0, 26.0)
                .center()
                .radius(3.0)
                .hover_fill(HOVER)
                .child(icon(&icons::CLOSE, 14.0).color(DIM))
                .on_press(|s: &mut State| s.close_properties()),
        );

    let size_line = format!("{} ({})", fmt_bytes(info.size), info.size);
    let alloc_line = format!("{} ({})", fmt_bytes(info.allocated), info.allocated);
    let body = col()
        .w_full()
        .padding(14.0)
        .gap(8.0)
        .child(prop_row("Name:", info.name.clone()))
        .child(prop_row("Path:", info.path.clone()))
        .child(prop_row("Type:", kind.to_string()))
        .child(prop_row("Size:", size_line))
        .child(prop_row("Allocated:", alloc_line))
        .child(prop_row(
            "Contents:",
            format!(
                "{} items · {} files · {} folders",
                info.items, info.files, info.folders
            ),
        ))
        .child(prop_row(
            "Modified:",
            if info.modified.is_empty() {
                "—".to_string()
            } else {
                info.modified.clone()
            },
        ))
        .child(prop_row("Attributes:", info.attr.clone()));

    let footer_row =
        row().w_full().px(14.0).pb(12.0).justify_end().child(
            button("props-ok", "Close", false).on_press(|s: &mut State| s.close_properties()),
        );

    let dialog = col()
        .key("properties-dialog")
        .w(520.0)
        .fill(PANEL)
        .border(1.0, BORDER)
        .radius(8.0)
        .shadow(10.0, 24.0, black_alpha(0.55))
        .on_press(|_: &mut State| {})
        .child(header)
        .child(divider())
        .child(body)
        .child(footer_row);

    Some(
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(backdrop)
            .child(dialog),
    )
}

fn destructive_button(key: &str, label: &str) -> El {
    el().key(key)
        .role("button")
        .h(28.0)
        .px(14.0)
        .center()
        .radius(4.0)
        .fill(rgb(0x8f302c))
        .border(1.0, rgb(0xb84a45))
        .hover_fill(rgb(0xa83c37))
        .child(text(label).font(bold_style()).color(Color::WHITE))
}

fn delete_confirm_dialog(s: &State) -> Option<El> {
    let c = s.confirm_delete.as_ref()?;
    let trash = trash_label();
    let count = c.more.len() + 1;
    let mut title = if c.permanent {
        "Delete permanently?".to_string()
    } else {
        format!("Move to {trash}?")
    };
    let mut message = match (c.permanent, c.is_dir) {
        (true, true) => "Delete this folder and everything inside it?".to_string(),
        (true, false) => "Delete this file?".to_string(),
        (false, true) => format!("Move this folder and its contents to the {trash}?"),
        (false, false) => format!("Move this file to the {trash}?"),
    };
    if count > 1 {
        let folders = c.more.iter().filter(|i| i.is_dir).count() + usize::from(c.is_dir);
        let contents = match folders {
            0 => "",
            1 => " (including a folder and everything inside it)",
            _ => " (including folders and everything inside them)",
        };
        title = if c.permanent {
            format!("Delete {count} items permanently?")
        } else {
            format!("Move {count} items to {trash}?")
        };
        message = if c.permanent {
            format!("Delete these {count} items{contents}?")
        } else {
            format!("Move these {count} items to the {trash}{contents}?")
        };
    }
    if c.allowed == Some(false) {
        title = "Can't delete".to_string();
        message = "You can only read here. The server does not allow deleting.".to_string();
    }
    let ic = if c.is_dir {
        &icons::FOLDER
    } else {
        icons::file_icon(&c.name)
    };

    let backdrop = el()
        .key("delete-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(black_alpha(0.5))
        .on_press(|s: &mut State| s.close_delete_confirm());

    let header = row()
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(PANEL2)
        .child(icon(ic, 18.0))
        .child(
            text(title)
                .font(bold_style())
                .color(TEXT)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            el().key("delete-x")
                .role("button")
                .size(26.0, 26.0)
                .center()
                .radius(3.0)
                .hover_fill(HOVER)
                .child(icon(&icons::CLOSE, 14.0).color(DIM))
                .on_press(|s: &mut State| s.close_delete_confirm()),
        );

    // Paths often have no spaces, so they must be allowed to break anywhere.
    let path_line = |path: String| {
        text(path)
            .font(body_style())
            .color(TEXT)
            .w_full()
            .wrap_anywhere()
    };
    let mut paths = col()
        .key("delete-paths")
        .w_full()
        .max_h((s.win_h - 320.0).clamp(80.0, 300.0))
        .gap(3.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(path_line(c.path.clone()));
    const LISTED: usize = 8;
    for item in c.more.iter().take(LISTED - 1) {
        paths = paths.child(path_line(item.path.clone()));
    }
    let mut path_box = col()
        .key("delete-path")
        .w_full()
        .padding(10.0)
        .gap(3.0)
        .radius(4.0)
        .fill(PANEL2)
        .border(1.0, DIVIDER)
        .child(
            text(if count > 1 { "Full paths" } else { "Full path" })
                .font(small_style())
                .color(DIM),
        )
        .child(paths);
    if count > LISTED {
        path_box = path_box.child(
            text(format!("…and {} more", count - LISTED))
                .font(small_style())
                .color(DIM),
        );
    }

    let mut body = col()
        .w_full()
        .padding(14.0)
        .gap(10.0)
        .child(text(message).font(body_style()).color(TEXT))
        .child(path_box);
    let warning = match (c.allowed, c.network) {
        // Said above.
        (Some(false), _) => "",
        (None, _) => "Asking the server…",
        (_, true) => "Network drives have no Recycle Bin. This cannot be undone.",
        _ if c.permanent => "This cannot be undone.",
        _ => "",
    };
    if !warning.is_empty() {
        body = body.child(
            text(warning)
                .key("delete-warning")
                .font(small_bold())
                .color(if c.allowed.is_none() { DIM } else { DANGER }),
        );
    }

    let mut footer_row = row()
        .w_full()
        .px(14.0)
        .pb(12.0)
        .gap(8.0)
        .justify_end()
        .child(
            button("delete-cancel", "Cancel", false)
                .on_press(|s: &mut State| s.close_delete_confirm()),
        );
    if c.allowed == Some(true) {
        footer_row = footer_row.child(
            destructive_button(
                "delete-confirm",
                &if c.permanent {
                    "Delete Permanently".to_string()
                } else {
                    format!("Move to {trash}")
                },
            )
            .on_press(|s: &mut State| s.confirm_delete()),
        );
    }

    let dialog = col()
        .key("delete-dialog")
        .w(560.0)
        .fill(PANEL)
        .border(1.0, BORDER)
        .radius(8.0)
        .shadow(10.0, 24.0, black_alpha(0.6))
        .on_press(|_: &mut State| {})
        .child(header)
        .child(divider())
        .child(body)
        .child(footer_row);

    Some(
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(backdrop)
            .child(dialog),
    )
}

fn update_dialog(s: &State) -> Option<El> {
    if !s.update_dialog_open {
        return None;
    }
    let current = update::version_display(update::CURRENT_VERSION);
    let backdrop = el()
        .key("update-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(black_alpha(0.5))
        .on_press(|s: &mut State| s.close_update_dialog());

    let header = row()
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(PANEL2)
        .child(icon(&icons::UPDATE, 16.0).color(TEXT))
        .child(
            text("Check for Updates")
                .font(bold_style())
                .color(TEXT)
                .grow(1.0)
                .shrink()
                .truncate(),
        )
        .child(
            el().key("update-x")
                .role("button")
                .size(26.0, 26.0)
                .center()
                .radius(3.0)
                .hover_fill(HOVER)
                .child(icon(&icons::CLOSE, 14.0).color(DIM))
                .on_press(|s: &mut State| s.close_update_dialog()),
        );

    let mut body = col().key("update-body").w_full().padding(16.0).gap(8.0);
    let mut footer = row().w_full().px(16.0).pb(14.0).gap(8.0).items_center();

    match &s.update_status {
        UpdateStatus::Idle | UpdateStatus::Checking => {
            body = body
                .child(
                    text("Checking for updates…")
                        .font(title_style())
                        .color(TEXT),
                )
                .child(
                    text("Contacting GitHub Releases for the latest stable version of Saffron.")
                        .font(body_style())
                        .color(DIM),
                );
            footer = footer.child(el().grow(1.0)).child(
                button("update-close", "Close", false)
                    .on_press(|s: &mut State| s.close_update_dialog()),
            );
        }
        UpdateStatus::UpToDate { latest } => {
            body = body
                .child(
                    row()
                        .gap(10.0)
                        .items_center()
                        .child(icon(&icons::CHECK, 24.0).color(rgb(0x76c47a)))
                        .child(
                            text(format!("Saffron {current} is up to date"))
                                .font(title_style())
                                .color(TEXT)
                                .grow(1.0)
                                .shrink()
                                .truncate(),
                        ),
                )
                .child(
                    text(format!(
                        "Latest published release: {}.",
                        update::version_display(latest)
                    ))
                    .font(body_style())
                    .color(DIM),
                );
            footer = footer
                .child(
                    button("update-releases", "Releases Page", false)
                        .on_press(|s: &mut State| s.open_update_page()),
                )
                .child(el().grow(1.0))
                .child(
                    button("update-retry", "Check Again", false)
                        .on_press(|s: &mut State| s.start_update_check()),
                )
                .child(
                    button("update-close", "Close", true)
                        .on_press(|s: &mut State| s.close_update_dialog()),
                );
        }
        UpdateStatus::Available { latest, .. } if s.installing.is_some() => {
            let (title, detail, footer_row) = install_view(s, latest, footer);
            body = body
                .child(text(title).font(title_style()).color(TEXT))
                .child(detail);
            footer = footer_row;
        }
        UpdateStatus::Available {
            latest,
            url: _,
            name,
        } => {
            body = body
                .child(
                    row()
                        .gap(10.0)
                        .items_center()
                        .child(icon(&icons::UPDATE, 24.0).color(rgb(0xf0c04a)))
                        .child(
                            text(format!(
                                "Saffron {} is available",
                                update::version_display(latest)
                            ))
                            .font(title_style())
                            .color(TEXT)
                            .grow(1.0)
                            .shrink()
                            .truncate(),
                        ),
                )
                .child(
                    text(format!(
                        "You are running {current}. Saffron restarts after updating."
                    ))
                    .font(body_style())
                    .color(TEXT),
                );
            if !name.is_empty() {
                body = body.child(text(name.clone()).font(small_style()).color(DIM).truncate());
            }
            let can_install = crate::selfupdate::PLATFORM.is_some();
            footer = footer
                .child(
                    button("update-close", "Later", false)
                        .on_press(|s: &mut State| s.close_update_dialog()),
                )
                .child(el().grow(1.0))
                .child(
                    button("update-retry", "Check Again", false)
                        .on_press(|s: &mut State| s.start_update_check()),
                )
                .child(
                    button("update-open", "Release Page", !can_install)
                        .on_press(|s: &mut State| s.open_update_page()),
                );
            if can_install {
                footer = footer.child(
                    button("update-install", "Update Now", true)
                        .on_press(|s: &mut State| s.start_update_install()),
                );
            }
        }
        UpdateStatus::Error(err) => {
            body = body
                .child(
                    row()
                        .gap(10.0)
                        .items_center()
                        .child(icon(&icons::UPDATE, 24.0).color(DANGER))
                        .child(
                            text("Couldn't check for updates")
                                .font(title_style())
                                .color(TEXT)
                                .grow(1.0)
                                .shrink()
                                .truncate(),
                        ),
                )
                .child(text(err.clone()).font(body_style()).color(DIM))
                .child(
                    text(format!("Current version: {current}"))
                        .font(small_style())
                        .color(DIM2),
                );
            footer = footer
                .child(
                    button("update-close", "Close", false)
                        .on_press(|s: &mut State| s.close_update_dialog()),
                )
                .child(el().grow(1.0))
                .child(
                    button("update-error-releases", "Releases Page", false)
                        .on_press(|s: &mut State| s.open_update_page()),
                )
                .child(
                    button("update-error-retry", "Retry", true)
                        .on_press(|s: &mut State| s.start_update_check()),
                );
        }
    }

    let dialog = col()
        .key("update-dialog")
        .w(500.0)
        .fill(PANEL)
        .border(1.0, BORDER)
        .radius(8.0)
        .shadow(10.0, 24.0, black_alpha(0.6))
        .on_press(|_: &mut State| {})
        .child(header)
        .child(divider())
        .child(body)
        .child(footer);

    Some(
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(backdrop)
            .child(dialog),
    )
}

/// Title, body and buttons of the update dialog while installing, or after that failed.
fn install_view(s: &State, latest: &str, footer: El) -> (String, El, El) {
    let version = update::version_display(latest);
    let Some(install) = &s.installing else {
        return (version, el(), footer);
    };
    if let Some(error) = &install.error {
        let footer = footer
            .child(
                button("update-close", "Close", false)
                    .on_press(|s: &mut State| s.close_update_dialog()),
            )
            .child(el().grow(1.0))
            .child(
                button("update-open", "Release Page", false)
                    .on_press(|s: &mut State| s.open_update_page()),
            )
            .child(
                button("update-install", "Try Again", true)
                    .on_press(|s: &mut State| s.start_update_install()),
            );
        let detail = text(error.clone()).font(body_style()).color(DANGER);
        return (format!("Couldn't install {version}"), detail, footer);
    }
    let done = install.progress.done.load(Ordering::Relaxed);
    let total = install.progress.total.load(Ordering::Relaxed);
    let track_w = 468.0f32;
    let frac = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
    let detail = col()
        .gap(8.0)
        .child(
            el().key("update-track")
                .w(track_w)
                .h(8.0)
                .radius(4.0)
                .fill(PANEL3)
                .child(
                    el().key("update-fill")
                        .absolute(0.0, 0.0)
                        .w(track_w * frac)
                        .h(8.0)
                        .radius(4.0)
                        .fill(rgb(0xf0c04a)),
                ),
        )
        .child(
            text(format!(
                "{} of {} · Saffron restarts when this finishes",
                fmt_bytes(done),
                fmt_bytes(total)
            ))
            .font(small_style())
            .color(DIM),
        );
    (format!("Downloading {version}…"), detail, footer)
}

/// Where a piece `w` wide is in an endless bar: it leaves at the right end and comes back in from
/// the left.
fn loop_x(secs: f64, track: f32, w: f32) -> f32 {
    (secs * 0.45).fract() as f32 * (track + w) - w
}

fn scanning_overlay(s: &State) -> El {
    let snap = s.progress_snapshot;
    let stats = if snap.files == 0 && snap.dirs == 0 && snap.elapsed_ms < 50.0 {
        "starting…".to_string()
    } else {
        format!(
            "{} files · {} folders · {}  ·  {:.1} s",
            fmt_compact(snap.files),
            fmt_compact(snap.dirs),
            fmt_bytes(snap.bytes),
            snap.elapsed_ms / 1000.0
        )
    };
    let track_w = 476.0f32;
    let has_total = snap.total_io_bytes > 0;
    let frac = if has_total {
        (snap.io_bytes as f64 / snap.total_io_bytes as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let fill = if has_total {
        let w = (track_w * frac).max(if frac > 0.0 { 2.0 } else { 0.0 });
        el().key("scan-progress-fill")
            .absolute(0.0, 0.0)
            .w(w)
            .h(8.0)
            .radius(4.0)
            .fill(rgb(0xf0c04a))
    } else {
        let seg = 136.0f32;
        el().key("scan-progress-fill")
            .absolute(loop_x(snap.elapsed_ms / 1000.0, track_w, seg), 0.0)
            .w(seg)
            .h(8.0)
            .radius(4.0)
            .fill(rgb(0xf0c04a))
    };
    let finalizing = has_total && snap.io_bytes >= snap.total_io_bytes;
    let mut track = el()
        .key("scan-progress-track")
        .w(track_w)
        .h(8.0)
        .radius(4.0)
        .fill(PANEL3)
        .clip_rounded(4.0)
        .child(fill);
    if finalizing {
        // The read is done but the tree is still being built: sweep a highlight across the
        // full bar so the window visibly keeps working.
        let seg = 120.0f32;
        let x = (s.now * 0.9 + 0.35).fract() as f32 * (track_w + seg) - seg;
        for (i, (inset, alpha)) in [(0.0, 0.35), (22.0, 0.4), (44.0, 0.55)]
            .into_iter()
            .enumerate()
        {
            track = track.child(
                el().key(format!("scan-progress-sweep-{i}"))
                    .absolute(x + inset, 0.0)
                    .w(seg - 2.0 * inset)
                    .h(8.0)
                    .radius(4.0)
                    .fill(Color::WHITE.alpha(alpha)),
            );
        }
    }
    let progress_text = if has_total {
        let pct = (frac * 100.0).round() as u32;
        if finalizing {
            format!(
                "Finalizing scan · {pct}% · {} read",
                fmt_bytes(snap.io_bytes)
            )
        } else {
            format!(
                "Reading MFT · {pct}% · {} of {} read",
                fmt_bytes(snap.io_bytes),
                fmt_bytes(snap.total_io_bytes)
            )
        }
    } else {
        "Scanning folders…".to_string()
    };
    col()
        .key("scanning-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .fill(black_alpha(0.55))
        .on_press(|_: &mut State| {})
        .child(
            col()
                .key("scan-box")
                .w(520.0)
                .padding(22.0)
                .gap(12.0)
                .radius(8.0)
                .fill(PANEL2)
                .border(1.0, BORDER)
                .shadow(10.0, 24.0, black_alpha(0.5))
                .child(
                    text(format!("Scanning {}", s.source.label()))
                        .font(title_style())
                        .color(TEXT),
                )
                .child(text(stats).font(body_style()).color(DIM))
                .child(track)
                .child(text(progress_text).font(small_style()).color(DIM))
                .child(
                    row().w_full().justify_end().child(
                        button("cancel-scan", "Cancel", false)
                            .on_press(|s: &mut State| s.cancel_scan()),
                    ),
                ),
        )
}
