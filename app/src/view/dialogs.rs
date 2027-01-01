//! Task list, settings and the question before closing.

use rune::{Color, El, Icon, ScrollSpec, Tx, col, el, icon, row, text, text_input, tok::type_};
use saffron_engine::compress::Codec;
use saffron_engine::jobs::Phase;

use super::{
    black_alpha, body_style, bold_style, button, destructive_button, divider, seg_button,
    small_bold, small_style, title_style, with_tip,
};
use crate::icons;
use crate::jobs::{End, Job, Kind, Status};
use crate::settings::{DEPTHS, MAX_TASKS, SORTS, Settings};
use crate::state::{Basis, FLY_SECS, GLOW_SECS, SettingsTab, State};
use crate::util::*;

const AMBER: u32 = 0xf0c04a;

/// Everything drawn above the window contents, lowest first.
pub fn overlays(s: &State, mut root: El) -> El {
    for layer in [
        // While scanning it goes above that overlay instead.
        tasks_panel(s).filter(|_| !s.scanning),
        settings_dialog(s),
    ]
    .into_iter()
    .flatten()
    {
        root = root.child(layer);
    }
    root
}

/// The task list and its button above the scanning overlay, so running tasks stay in reach.
pub fn tasks_while_scanning(s: &State, mut root: El) -> El {
    if !s.jobs.is_busy() {
        return root;
    }
    if let Some(panel) = tasks_panel(s) {
        root = root.child(panel);
    }
    root.child(
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .items_end()
            .justify_end()
            .px(10.0)
            .pb((FOOTER_H - 22.0) / 2.0)
            .child(tasks_button(s, "tasks-btn-scanning")),
    )
}

struct Dialog {
    key: &'static str,
    width: f32,
    icon: &'static Icon,
    title: String,
    close: fn(&mut State),
}

impl Dialog {
    fn build(self, body: El, footer: Option<El>) -> El {
        let close = self.close;
        let backdrop = el()
            .key(format!("{}-backdrop", self.key))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(black_alpha(0.5))
            .on_press(move |s: &mut State| close(s));
        let header = row()
            .w_full()
            .h(40.0)
            .px(12.0)
            .gap(8.0)
            .items_center()
            .fill(PANEL2)
            .child(icon(self.icon, 16.0).color(TEXT))
            .child(
                text(self.title)
                    .font(bold_style())
                    .color(TEXT)
                    .grow(1.0)
                    .shrink()
                    .truncate(),
            )
            .child(small_icon_button(
                format!("{}-x", self.key),
                &icons::CLOSE,
                "Close",
                close,
            ));
        let mut dialog = col()
            .key(format!("{}-dialog", self.key))
            .w(self.width)
            .fill(PANEL)
            .border(1.0, BORDER)
            .radius(8.0)
            .clip_rounded(8.0)
            .shadow(10.0, 24.0, black_alpha(0.6))
            .on_press(|_: &mut State| {})
            .child(header)
            .child(divider())
            .child(body);
        if let Some(footer) = footer {
            dialog = dialog.child(footer.w_full().px(16.0).pb(14.0).gap(8.0).items_center());
        }
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(backdrop)
            .child(dialog)
    }
}

fn small_icon_button(
    key: String,
    ic: &'static Icon,
    label: &'static str,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .size(26.0, 26.0)
        .center()
        .radius(3.0)
        .hover_fill(HOVER)
        .child(icon(ic, 14.0).color(DIM))
        .on_press(move |s: &mut State| on_press(s))
}

fn note(value: impl Into<String>, color: Color) -> El {
    paragraph(value).font(small_style()).color(color)
}

fn paragraph(value: impl Into<String>) -> El {
    text(value.into())
        .font(body_style())
        .color(DIM)
        .w_full()
        .wrap()
}

fn switch(key: &str, label: &str, on: bool, on_press: impl Fn(&mut State) + 'static) -> El {
    el().key(key)
        .role("switch")
        .label(label)
        .w(36.0)
        .h(20.0)
        .radius(10.0)
        .fill(if on { rgb(0xb8862a) } else { PANEL3 })
        .border(1.0, if on { rgb(AMBER) } else { BORDER })
        .on_press(move |s: &mut State| on_press(s))
        .child(
            el().absolute(if on { 18.0 } else { 2.0 }, 2.0)
                .size(16.0, 16.0)
                .radius(8.0)
                .fill(if on { Color::WHITE } else { DIM }),
        )
}

fn bar(s: &State, key: String, share: Option<f32>, width: f32, color: Color) -> El {
    let (x, w) = match share {
        Some(share) => (0.0, width * share.clamp(0.0, 1.0)),
        None => {
            let seg = width * 0.3;
            ((s.now * 0.55).fract() as f32 * (width - seg), seg)
        }
    };
    el().key(key)
        .w(width)
        .h(6.0)
        .radius(3.0)
        .fill(PANEL3)
        .clip_rounded(3.0)
        .child(el().absolute(x, 0.0).w(w).h(6.0).radius(3.0).fill(color))
}

// ── tasks ───────────────────────────────────────────────────────────────────────────────

/// The button in the lower right corner, with a small bar for the task that is running.
pub fn tasks_button(s: &State, key: &'static str) -> El {
    let running = s.jobs.active().find(|j| j.is_running());
    let count = s.jobs.active().count();
    let troubled = s.jobs.list.iter().any(|j| {
        matches!(
            j.status,
            Status::Ended {
                end: End::Partly | End::Failed,
                ..
            }
        )
    });
    // Lights up when the icon of a new task lands on it.
    let glow = s
        .flight
        .as_ref()
        .and_then(|f| Some((s.now - f.start? - FLY_SECS) / GLOW_SECS))
        .filter(|t| (0.0..1.0).contains(t))
        .map_or(0.0, |t| 1.0 - t as f32);
    let color = if glow > 0.0 {
        TEXT
    } else if count > 0 {
        rgb(AMBER)
    } else if troubled {
        DANGER
    } else {
        DIM
    };
    let mut b = row()
        .key(key)
        .role("button")
        .h(22.0)
        .px(6.0)
        .gap(6.0)
        .items_center()
        .radius(3.0)
        .fill(if glow > 0.0 {
            rgb(AMBER).alpha(glow * 0.6)
        } else if s.tasks_open {
            PANEL3
        } else {
            PANEL
        })
        .hover_fill(rgb(0x41414b))
        .on_press(|s: &mut State| s.tasks_open = !s.tasks_open)
        .child(icon(&icons::TASKS, 15.0).color(color));
    if let Some(job) = running {
        b = b.child(bar(
            s,
            "tasks-mini".into(),
            job.shown.fraction(),
            46.0,
            rgb(AMBER),
        ));
    }
    if count > 1 {
        b = b.child(text(count.to_string()).font(small_bold()).color(TEXT));
    }
    with_tip(b, key, "Tasks")
}

const TASKS_W: f32 = 380.0;

fn tasks_panel(s: &State) -> Option<El> {
    if !s.tasks_open {
        return None;
    }
    let ended = s.jobs.list.iter().any(|j| !j.is_active());
    let mut head = row()
        .w_full()
        .h(34.0)
        .px(12.0)
        .gap(6.0)
        .items_center()
        .fill(PANEL2)
        .child(
            text("Tasks")
                .font(bold_style())
                .color(TEXT)
                .grow(1.0)
                .shrink(),
        );
    if ended {
        head = head.child(
            seg_button("tasks-clear", "Clear finished", false)
                .on_press(|s: &mut State| s.jobs.clear_ended()),
        );
    }
    head = head.child(small_icon_button(
        "tasks-x".into(),
        &icons::CLOSE,
        "Close",
        |s| s.tasks_open = false,
    ));

    let mut list = col()
        .key("tasks-list")
        .w_full()
        .max_h((s.win_h * 0.55).max(160.0))
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if s.jobs.list.is_empty() {
        list = list.child(
            row()
                .w_full()
                .h(76.0)
                .center()
                .child(text("No tasks").font(body_style()).color(DIM)),
        );
    }
    // Unfinished ones first in the order they run, then the latest results.
    let active = s.jobs.active();
    let done = s.jobs.list.iter().rev().filter(|j| !j.is_active());
    for (i, job) in active.chain(done).enumerate() {
        if i > 0 {
            list = list.child(divider());
        }
        list = list.child(job_row(s, job));
    }

    let panel = col()
        .key("tasks-panel")
        .w(TASKS_W)
        .fill(MENU)
        .border(1.0, BORDER)
        .radius(8.0)
        .shadow(8.0, 20.0, black_alpha(0.5))
        .clip_rounded(8.0)
        .on_press(|_: &mut State| {})
        .child(head)
        .child(divider())
        .child(list);
    Some(
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .items_end()
            .justify_end()
            .px(8.0)
            .pb(FOOTER_H + 7.0)
            .child(panel),
    )
}

pub fn job_icon(kind: Kind) -> &'static Icon {
    match kind {
        Kind::Trash | Kind::Delete => &icons::TRASH,
        Kind::Compress => &icons::COMPRESS,
        Kind::Uncompress => &icons::EXPAND,
    }
}

fn job_row(s: &State, job: &Job) -> El {
    let id = job.id;
    let phase = job.control.phase();
    let (ic, color) = match &job.status {
        Status::Ended { end, .. } => match end {
            End::Done => (&icons::CHECK, rgb(0x76c47a)),
            End::Stopped => (job_icon(job.kind), DIM),
            End::Partly | End::Failed => (job_icon(job.kind), DANGER),
        },
        _ => (job_icon(job.kind), rgb(AMBER)),
    };
    let mut head = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .min_h(26.0)
        .child(icon(ic, 15.0).color(color))
        .child(
            text(job.title())
                .font(bold_style())
                .color(TEXT)
                .grow(1.0)
                .shrink()
                .truncate(),
        );
    if job.is_active() && phase != Phase::Stopping {
        if job.kind.can_pause() {
            let (ic, label): (&'static Icon, _) = if phase == Phase::Running {
                (&icons::PAUSE, "Pause")
            } else {
                (&icons::PLAY, "Resume")
            };
            head = head.child(small_icon_button(
                format!("task-pause-{id}"),
                ic,
                label,
                move |s| s.toggle_pause(id),
            ));
        }
        head = head.child(small_icon_button(
            format!("task-stop-{id}"),
            &icons::STOP,
            "Stop",
            move |s| s.stop_job(id),
        ));
    }
    let mut out = col()
        .key(format!("task-{id}"))
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(6.0)
        .child(head);
    if job.is_active() {
        let share = if job.is_running() {
            job.shown.fraction()
        } else {
            Some(0.0)
        };
        let moving = matches!(phase, Phase::Running);
        out = out.child(bar(
            s,
            format!("task-bar-{id}"),
            share,
            TASKS_W - 26.0,
            if moving { rgb(AMBER) } else { DIM2 },
        ));
    }
    out = out.child(
        text(job.detail())
            .font(small_style())
            .color(DIM)
            .w_full()
            .wrap_anywhere(),
    );
    out
}

// ── settings ────────────────────────────────────────────────────────────────────────────

fn codec_text(codec: Codec) -> (&'static str, &'static str) {
    match codec {
        Codec::Xpress4k => ("XPRESS4K", "Fastest, saves the least"),
        Codec::Xpress8k => ("XPRESS8K", "Fast"),
        Codec::Xpress16k => ("XPRESS16K", "Saves a little more"),
        Codec::Lzx => ("LZX", "Saves the most"),
        Codec::Lzo => ("LZO", "Fastest, saves less"),
        Codec::Zstd => ("ZSTD", "Saves the most"),
    }
}

fn setting(label: &str, hint: &str, control: El) -> El {
    let mut words = col()
        .grow(1.0)
        .shrink()
        .gap(1.0)
        .child(text(label).font(body_style()).color(TEXT));
    if !hint.is_empty() {
        words = words.child(note(hint, DIM2));
    }
    row()
        .w_full()
        .min_h(34.0)
        .gap(16.0)
        .items_center()
        .child(words)
        .child(control)
}

macro_rules! setting_switch {
    ($s:expr, $key:literal, $label:literal, $hint:literal, $field:ident) => {
        setting(
            $label,
            $hint,
            switch($key, $label, $s.settings.$field, |s| {
                s.change_settings(|v| v.$field = !v.$field)
            }),
        )
    };
}

fn settings_dialog(s: &State) -> Option<El> {
    if !s.settings_open {
        return None;
    }
    let mut tabs = col().w(148.0).h_full().padding(8.0).gap(2.0).fill(PANEL2);
    for (tab, key, ic, label) in [
        (
            SettingsTab::General,
            "tab-general",
            &icons::SETTINGS,
            "General",
        ),
        (SettingsTab::View, "tab-view", &icons::MAP, "View"),
        (
            SettingsTab::Compression,
            "tab-compression",
            &icons::COMPRESS,
            "Compression",
        ),
        (SettingsTab::About, "tab-about", &icons::INFO, "About"),
    ] {
        if tab == SettingsTab::Compression && !crate::state::CAN_COMPRESS {
            continue;
        }
        let on = s.settings_tab == tab;
        tabs = tabs.child(
            row()
                .key(key)
                .role("tab")
                .label(label)
                .w_full()
                .h(30.0)
                .px(9.0)
                .gap(9.0)
                .items_center()
                .radius(4.0)
                .fill(if on { PANEL3 } else { PANEL2 })
                .hover_fill(HOVER)
                .child(icon(ic, 15.0).color(if on { rgb(AMBER) } else { DIM }))
                .child(
                    text(label)
                        .font(body_style())
                        .color(if on { TEXT } else { DIM }),
                )
                .on_press(move |s: &mut State| s.settings_tab = tab),
        );
    }
    let page = match s.settings_tab {
        SettingsTab::General => general_page(s),
        SettingsTab::View => view_page(s),
        SettingsTab::Compression => compression_page(s),
        SettingsTab::About => about_page(),
    };
    let body = row()
        .w_full()
        .h(300.0f32.min((s.win_h - 80.0).max(200.0)))
        .child(tabs)
        .child(
            page.key("settings-page")
                .grow(1.0)
                .shrink()
                .h_full()
                .px(18.0)
                .py(12.0)
                .gap(8.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        );
    Some(
        Dialog {
            key: "settings",
            width: 600.0,
            icon: &icons::SETTINGS,
            title: "Settings".into(),
            close: State::close_settings,
        }
        .build(body, None),
    )
}

fn general_page(s: &State) -> El {
    let mut page = col().child(setting_switch!(
        s,
        "set-updates",
        "Check for updates at startup",
        "",
        check_updates
    ));
    if cfg!(windows) || cfg!(test) {
        page = page
            .child(setting_switch!(
                s,
                "set-elevate",
                "Ask for administrator rights",
                "Makes scanning whole drives much faster",
                elevate
            ))
            .child(setting_switch!(
                s,
                "set-explorer",
                "Scan with Saffron",
                "In Explorer's right-click menu",
                explorer_menu
            ));
    }
    page.child(el().grow(1.0)).child(
        row().child(
            button("settings-reset", "Reset all settings", false)
                .on_press(|s: &mut State| s.reset_settings()),
        ),
    )
}

fn view_page(s: &State) -> El {
    let v = &s.settings;
    let mut basis = row().gap(4.0);
    for (key, label, value) in [
        ("set-basis-allocated", "Allocated", Basis::Allocated),
        ("set-basis-logical", "Logical", Basis::Logical),
    ] {
        basis = basis.child(
            seg_button(key, label, v.basis == value)
                .on_press(move |s: &mut State| s.change_settings(|v| v.basis = value)),
        );
    }
    let mut depth = row().gap(4.0);
    for value in DEPTHS {
        depth = depth.child(
            seg_button(
                &format!("set-{}", value.key()),
                value.label(),
                v.depth == value,
            )
            .on_press(move |s: &mut State| s.change_settings(|v| v.depth = value)),
        );
    }
    let mut sort = row().gap(4.0);
    for (value, id, label) in SORTS {
        sort = sort.child(
            seg_button(&format!("set-sort-{id}"), label, v.sort == value)
                .on_press(move |s: &mut State| s.change_settings(|v| v.sort = value)),
        );
    }
    col()
        .child(setting_switch!(s, "set-map", "Map", "", show_map))
        .child(setting("Map sizes", "", basis))
        .child(setting("Map depth", "", depth))
        .child(setting_switch!(
            s,
            "set-types",
            "File types",
            "",
            show_types
        ))
        .child(setting("Sort by", "", sort))
}

fn compression_page(s: &State) -> El {
    let (codecs, codec): (&'static [Codec], _) = if cfg!(windows) {
        (&Codec::WINDOWS, s.settings.codec_windows)
    } else {
        (&Codec::BTRFS, s.settings.codec_btrfs)
    };
    let mut choice = row().gap(4.0);
    for &c in codecs {
        choice = choice.child(
            seg_button(&format!("set-{}", c.id()), codec_text(c).0, c == codec)
                .on_press(move |s: &mut State| s.change_settings(|v| v.set_codec(c))),
        );
    }
    let mut page = col().child(setting("Method", codec_text(codec).1, choice));
    page = page.child(if cfg!(windows) {
        setting_switch!(
            s,
            "set-games",
            "Skip DirectStorage games",
            "They could load slower",
            protect_games
        )
    } else {
        setting_switch!(
            s,
            "set-new-files",
            "Also compress files added later",
            "In the folders you compress",
            compress_new_files
        )
    });
    // btrfs keeps all cores busy with one task.
    if cfg!(windows) || cfg!(test) {
        page = page
            .child(tasks_setting(
                "ssd",
                "Tasks at once on an SSD",
                s.settings.tasks_ssd,
                |v, n| v.tasks_ssd = n,
            ))
            .child(tasks_setting(
                "hdd",
                "Tasks at once on a hard disk",
                s.settings.tasks_hdd,
                |v, n| v.tasks_hdd = n,
            ));
    }
    page.child(excludes_field(s))
}

fn tasks_setting(id: &str, label: &str, now: usize, set: fn(&mut Settings, usize)) -> El {
    let mut choice = row().gap(4.0);
    for n in 1..=MAX_TASKS {
        choice = choice.child(
            seg_button(&format!("set-tasks-{id}-{n}"), &n.to_string(), n == now)
                .on_press(move |s: &mut State| s.change_settings(|v| set(v, n))),
        );
    }
    setting(label, "", choice)
}

/// The names never compressed: a count, and the whole list once it is unfolded.
fn excludes_field(s: &State) -> El {
    let error = s.excludes_error();
    let count = s
        .excludes_edit
        .text
        .split([',', '\n'])
        .filter(|p| !p.trim().is_empty())
        .count();
    let line = setting(
        "Never compress",
        &if s.excludes_open {
            "File types or folder names, separated by commas".to_string()
        } else {
            format!("{count} file types and names")
        },
        button(
            "set-excludes-edit",
            if s.excludes_open { "Hide" } else { "Edit" },
            false,
        )
        .on_press(|s: &mut State| s.excludes_open = !s.excludes_open),
    );
    let mut out = col().w_full().gap(6.0).child(line);
    if s.excludes_open {
        out = out.child(
            text_input(&s.excludes_edit, type_::BODY)
                .key("set-excludes")
                .label("Never compress")
                .return_inserts_newline(true)
                .color(TEXT)
                .w_full()
                .min_h(84.0)
                .padding(8.0)
                .radius(4.0)
                .fill(PANEL2)
                .border(1.0, if error.is_some() { DANGER } else { BORDER })
                .focus_border(ACCENT)
                .on_edit(|s: &mut State| &mut s.excludes_edit),
        );
    }
    if let Some(error) = error {
        out = out.child(note(format!("Can't be used: {error}"), DANGER));
    }
    out
}

const REPO_URL: &str = "https://github.com/Creative-Geek/saffron";

fn about_page() -> El {
    let link = |key: &str, label: &str, url: &'static str| {
        button(key, label, false).on_press(move |s: &mut State| {
            if !crate::actions::open_with_default(url) {
                s.toast = Some((format!("Could not open {url}"), s.now + 4.0));
            }
        })
    };
    col()
        .items_center()
        .child(icon(&icons::BRAND, 60.0))
        .child(
            text(format!("Saffron {APP_VERSION}"))
                .font(title_style())
                .color(TEXT),
        )
        .child(text(APP_TAGLINE).font(body_style()).color(DIM))
        .child(
            row().pt(4.0).child(
                button("about-updates", "Check for updates", true)
                    .on_press(|s: &mut State| s.open_update_dialog()),
            ),
        )
        .child(
            row()
                .gap(6.0)
                .child(link("about-repo", "Website", REPO_URL))
                .child(link(
                    "about-issues",
                    "Report a problem",
                    "https://github.com/Creative-Geek/saffron/issues",
                ))
                .child(
                    button("about-logs", "Logs", false).on_press(|s: &mut State| {
                        let dir = crate::logging::resolve_log_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        if !crate::actions::open_folder_in_file_manager(&dir.to_string_lossy()) {
                            s.toast = Some((format!("Logs are in {}", dir.display()), s.now + 8.0));
                        }
                    }),
                ),
        )
        .child(el().grow(1.0))
        .child(
            text("Compression from Compactor by Thomas Hurst  ·  Made with Rune")
                .font(small_style())
                .color(DIM2),
        )
}

// ── closing ─────────────────────────────────────────────────────────────────────────────

pub fn close_dialog(s: &State) -> Option<El> {
    if !s.confirm_close {
        return None;
    }
    let mut body = col().w_full().padding(16.0).gap(8.0);
    let mut footer = row().child(el().grow(1.0));
    if s.closing {
        body = body
            .child(
                text("Finishing the current files…")
                    .font(title_style())
                    .color(TEXT),
            )
            .child(note("Saffron closes by itself in a moment.", DIM));
        footer = footer.child(
            destructive_button("close-now", "Close Now")
                .on_press(|_: &mut State, tx: &mut Tx| tx.close_window()),
        );
    } else {
        body = body.child(
            text("Saffron is still working. Stop and close?")
                .font(title_style())
                .color(TEXT),
        );
        for job in s.jobs.active().take(4) {
            body = body.child(note(job.title(), DIM).truncate());
        }
        body = body.child(note(
            "What is already done stays done. The files being worked on are finished first.",
            DIM,
        ));
        footer = footer
            .child(
                button("close-keep", "Keep Working", true).on_press(|s: &mut State| s.keep_open()),
            )
            .child(
                destructive_button("close-stop", "Stop and Close")
                    .on_press(|s: &mut State| s.stop_and_close()),
            );
    }
    Some(
        Dialog {
            key: "close",
            width: 460.0,
            icon: &icons::TASKS,
            title: "Close Saffron".into(),
            close: State::keep_open,
        }
        .build(body, Some(footer)),
    )
}
