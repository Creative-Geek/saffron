//! Task list, compress dialog, settings, about and the question before closing.

use rune::{Color, El, Icon, ScrollSpec, Tx, col, el, icon, row, text, text_input, tok::type_};
use saffron_engine::compress::{Backend, Codec};
use saffron_engine::jobs::Phase;

use super::{
    black_alpha, body_style, bold_style, button, button_style, destructive_button, divider,
    seg_button, small_bold, small_style, title_style,
};
use crate::icons;
use crate::jobs::{End, Job, Kind, Status};
use crate::settings::{DEPTHS, SORTS};
use crate::state::{Basis, State};
use crate::util::*;

const AMBER: u32 = 0xf0c04a;

/// Everything drawn above the window contents, lowest first.
pub fn overlays(s: &State, mut root: El) -> El {
    for layer in [
        // While scanning it goes above that overlay instead.
        tasks_panel(s).filter(|_| !s.scanning),
        compress_dialog(s),
        settings_dialog(s),
        about_dialog(s),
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
            .px(12.0)
            .pb((FOOTER_H - 21.0) / 2.0)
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
    fn build(self, body: El, footer: El) -> El {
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
        let dialog = col()
            .key(format!("{}-dialog", self.key))
            .w(self.width)
            .fill(PANEL)
            .border(1.0, BORDER)
            .radius(8.0)
            .shadow(10.0, 24.0, black_alpha(0.6))
            .on_press(|_: &mut State| {})
            .child(header)
            .child(divider())
            .child(body)
            .child(footer.w_full().px(16.0).pb(14.0).gap(8.0).items_center());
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

/// An unavailable look for a button that would do nothing.
fn off_button(key: &str, label: &str) -> El {
    el().key(key)
        .h(28.0)
        .px(10.0)
        .center()
        .radius(4.0)
        .fill(PANEL2)
        .border(1.0, DIVIDER)
        .child(text(label).font(small_bold()).color(DIM2))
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
    let color = if count > 0 {
        rgb(AMBER)
    } else if troubled {
        DANGER
    } else {
        DIM
    };
    let mut b = row()
        .key(key)
        .role("button")
        .label("Tasks")
        .h(21.0)
        .px(6.0)
        .gap(6.0)
        .items_center()
        .radius(3.0)
        .fill(if s.tasks_open { PANEL3 } else { PANEL })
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
    b
}

const TASKS_W: f32 = 430.0;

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
            row().w_full().h(76.0).center().child(
                text("Deleting and compressing shows up here")
                    .font(body_style())
                    .color(DIM),
            ),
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

fn job_icon(kind: Kind) -> &'static Icon {
    match kind {
        Kind::Trash | Kind::Delete => &icons::TRASH,
        Kind::Compress | Kind::Uncompress => &icons::COMPRESS,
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
    if job.is_running() && !job.shown.current.is_empty() {
        out = out.child(
            text(job.shown.current.clone())
                .font(small_style())
                .color(DIM2)
                .w_full()
                .truncate(),
        );
    }
    out
}

// ── compress ────────────────────────────────────────────────────────────────────────────

fn codec_text(codec: Codec) -> (&'static str, &'static str) {
    match codec {
        Codec::Xpress4k => ("Light", "XPRESS4K: the fastest, saves the least."),
        Codec::Xpress8k => ("Balanced", "XPRESS8K: a good middle ground."),
        Codec::Xpress16k => (
            "Strong",
            "XPRESS16K: saves a little more, with slightly more work to read.",
        ),
        Codec::Lzx => (
            "Smallest",
            "LZX: saves the most, but takes much longer and is slower to read. \
             Best for things you rarely open.",
        ),
        Codec::Lzo => ("Light", "LZO: the fastest, saves less."),
        Codec::Zstd => ("Balanced", "ZSTD: saves more and still reads quickly."),
    }
}

fn strengths(
    prefix: &str,
    codecs: &'static [Codec],
    chosen: Option<Codec>,
    pick: fn(&mut State, Codec),
) -> El {
    let mut r = row().gap(4.0).items_center();
    for &codec in codecs {
        let key = format!("{prefix}-{}", codec.id());
        r = r.child(
            seg_button(&key, codec_text(codec).0, chosen == Some(codec))
                .on_press(move |s: &mut State| pick(s, codec)),
        );
    }
    r
}

fn fact(label: &str, value: String) -> El {
    row()
        .w_full()
        .items_start()
        .gap(10.0)
        .child(text(label).font(small_style()).color(DIM).w(112.0))
        .child(
            text(value)
                .font(body_style())
                .color(TEXT)
                .grow(1.0)
                .shrink()
                .wrap(),
        )
}

fn check_line(key: &str, label: &str, on: bool, on_press: fn(&mut State)) -> El {
    row()
        .w_full()
        .gap(10.0)
        .items_center()
        .child(switch(key, label, on, on_press))
        .child(
            text(label)
                .font(body_style())
                .color(TEXT)
                .grow(1.0)
                .shrink(),
        )
}

fn count_of(n: u64, bytes: u64) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} file{s}, {}", fmt_thousands(n), fmt_bytes(bytes))
}

fn compress_dialog(s: &State) -> Option<El> {
    let d = s.compress_dialog.as_ref()?;
    let mut body = col().w_full().padding(16.0).gap(12.0);
    let mut footer = row().child(
        button("compress-settings", "Compression settings", false)
            .on_press(|s: &mut State| s.open_settings()),
    );
    footer = footer.child(el().grow(1.0)).child(
        button("compress-cancel", "Cancel", false).on_press(|s: &mut State| s.close_compress()),
    );

    let backend = match &d.backend {
        Some(Ok(backend)) => Some(*backend),
        Some(Err(reason)) => {
            body = body
                .child(
                    text("This can't be compressed here")
                        .font(title_style())
                        .color(TEXT),
                )
                .child(paragraph(reason.clone()));
            None
        }
        None => None,
    };
    if !matches!(d.backend, Some(Err(_))) {
        body = body
            .child(
                row()
                    .gap(4.0)
                    .child(
                        seg_button("compress-mode-on", "Compress", !d.uncompress)
                            .on_press(|s: &mut State| s.set_dialog_uncompress(false)),
                    )
                    .child(
                        seg_button("compress-mode-off", "Uncompress", d.uncompress)
                            .on_press(|s: &mut State| s.set_dialog_uncompress(true)),
                    ),
            )
            .child(paragraph(if d.uncompress {
                "Store compressed files normally again. This needs free space for their \
                     full size."
            } else if cfg!(windows) {
                "Files keep working as before; Windows unpacks them as they are read. A file \
                     that is changed later goes back to its full size, so this suits files that \
                     rarely change."
            } else {
                "Files keep working as before; the drive unpacks them as they are read. This \
                     suits files that rarely change."
            }));
        if d.uncompress && backend.is_some_and(|b| !b.can_uncompress()) {
            body = body.child(note(
                "Uncompressing on btrfs needs Linux 6.17 or later.",
                DANGER,
            ));
        } else {
            if let (Some(backend), false) = (backend, d.uncompress) {
                let codec = s.dialog_codec();
                body = body.child(
                    col()
                        .w_full()
                        .gap(5.0)
                        .child(
                            row()
                                .w_full()
                                .gap(10.0)
                                .items_center()
                                .child(text("Strength").font(small_style()).color(DIM).w(112.0))
                                .child(strengths(
                                    "compress",
                                    backend.codecs(),
                                    codec,
                                    State::set_dialog_codec,
                                )),
                        )
                        .child(note(codec.map_or("", |c| codec_text(c).1), DIM)),
                );
            }
            body = body.child(compress_facts(s, backend));
        }
    }
    let label = if d.uncompress {
        "Uncompress"
    } else {
        "Compress"
    };
    footer = footer.child(if d.ready() {
        button("compress-start", label, true).on_press(|s: &mut State| s.start_compress())
    } else {
        off_button("compress-start-off", label)
    });
    Some(
        Dialog {
            key: "compress",
            width: 560.0,
            icon: &icons::COMPRESS,
            title: format!("{label} {}", d.name),
            close: State::close_compress,
        }
        .build(body, footer),
    )
}

/// What the run would cover, and the prediction.
fn compress_facts(s: &State, backend: Option<Backend>) -> El {
    let Some(d) = &s.compress_dialog else {
        return el();
    };
    let mut out = col()
        .key("compress-facts")
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .radius(4.0)
        .fill(PANEL2)
        .border(1.0, DIVIDER);
    if d.failed {
        return out.child(note(
            "Something went wrong while looking at the files.",
            DANGER,
        ));
    }
    let Some(plan) = &d.plan else {
        return out.child(
            text("Looking through the files…")
                .font(body_style())
                .color(DIM),
        );
    };
    let (already, already_saved) = plan.already;
    if d.uncompress {
        out = out.child(fact("To check", count_of(plan.file_count(), plan.bytes)));
        if already > 0 {
            out = out.child(fact(
                "Compressed now",
                format!(
                    "{} files, would use {} more",
                    fmt_thousands(already),
                    fmt_bytes(already_saved)
                ),
            ));
        }
    } else {
        out = out.child(fact(
            "To compress",
            match plan.file_count() {
                0 => "Nothing left to compress here".into(),
                n => count_of(n, plan.bytes),
            },
        ));
        if plan.file_count() > 0 {
            let guess = match d.estimate {
                None => "Estimating…".to_string(),
                Some(None) => "Could not be estimated".to_string(),
                Some(Some(e)) if e.saving < e.bytes / 50 => {
                    "Hardly anything; these files don't shrink much".to_string()
                }
                Some(Some(e)) => format!(
                    "About {} ({} → {})",
                    fmt_bytes(e.saving),
                    fmt_bytes(e.bytes),
                    fmt_bytes(e.bytes - e.saving)
                ),
            };
            out = out.child(fact("Likely saving", guess).key("compress-estimate"));
        }
        if already > 0 {
            out = out.child(fact(
                "Already done",
                format!(
                    "{} files, saving {}",
                    fmt_thousands(already),
                    fmt_bytes(already_saved)
                ),
            ));
        }
        let mut skipped = Vec::new();
        if plan.excluded.0 > 0 {
            skipped.push(format!(
                "{} by type or name ({})",
                fmt_thousands(plan.excluded.0),
                fmt_bytes(plan.excluded.1)
            ));
        }
        if plan.small > 0 {
            skipped.push(format!("{} too small to shrink", fmt_thousands(plan.small)));
        }
        if plan.system_folders {
            skipped.push("Windows' own folders".into());
        }
        if !skipped.is_empty() {
            out = out.child(fact("Left alone", skipped.join(", ")));
        }
    }
    let mut all = col().w_full().gap(12.0).child(out);
    if cfg!(windows) && !d.uncompress && !plan.direct_storage.is_empty() {
        let shown: Vec<&str> = plan
            .direct_storage
            .iter()
            .take(3)
            .map(String::as_str)
            .collect();
        let more = plan.direct_storage.len() - shown.len();
        let mut list = shown.join("\n");
        if more > 0 {
            list.push_str(&format!("\n…and {more} more"));
        }
        all = all.child(
            col()
                .key("compress-games")
                .w_full()
                .gap(6.0)
                .child(note(
                    "Games that seem to use DirectStorage. Compressing them can make them load \
                     slower:",
                    rgb(AMBER),
                ))
                .child(note(list, DIM).wrap_anywhere())
                .child(check_line(
                    "compress-games-switch",
                    "Compress these games too",
                    d.include_games,
                    State::toggle_dialog_games,
                )),
        );
    }
    if !d.uncompress && matches!(backend, Some(Backend::Btrfs { .. })) {
        all = all
            .child(check_line(
                "compress-new-switch",
                "Also compress files added to these folders later",
                d.new_files,
                State::toggle_dialog_new_files,
            ))
            .child(note(
                "Files shared with snapshots or copies are left alone, because rewriting them \
                 would use more space.",
                DIM,
            ));
    }
    all
}

// ── settings ────────────────────────────────────────────────────────────────────────────

fn section(title: &str) -> El {
    text(title).font(small_bold()).color(rgb(AMBER)).mt(4.0)
}

fn setting(label: &str, hint: &str, control: El) -> El {
    let mut words = col()
        .grow(1.0)
        .shrink()
        .gap(2.0)
        .child(text(label).font(body_style()).color(TEXT));
    if !hint.is_empty() {
        words = words.child(note(hint, DIM));
    }
    row()
        .w_full()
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
    let v = &s.settings;
    let mut body = col()
        .key("settings-body")
        .w_full()
        .max_h((s.win_h - 170.0).max(200.0))
        .padding(16.0)
        .gap(12.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(section("At startup"))
        .child(setting_switch!(
            s,
            "set-updates",
            "Check for updates",
            "Asks GitHub for the latest version. Nothing about you or your files is sent.",
            check_updates
        ));
    if cfg!(windows) {
        body = body.child(setting_switch!(
            s,
            "set-elevate",
            "Ask for administrator rights",
            "Needed for the fast scan of whole NTFS drives. Without it, scanning takes longer.",
            elevate
        ));
    }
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
    body = body
        .child(divider())
        .child(section("View"))
        .child(note(
            "What Saffron starts with. The buttons in the window change it for the moment.",
            DIM,
        ))
        .child(setting_switch!(
            s,
            "set-map",
            "Show the map",
            "Off leaves the whole window to the list.",
            show_map
        ))
        .child(setting_switch!(
            s,
            "set-types",
            "Show file types",
            "",
            show_types
        ))
        .child(setting(
            "Map sizes",
            "Allocated is the space really used on the drive. Logical is the size of the contents.",
            basis,
        ))
        .child(setting("Map depth", "", depth))
        .child(setting("Sort folders by", "", sort));
    if crate::state::CAN_COMPRESS {
        let codecs: &'static [Codec] = if cfg!(windows) {
            &Codec::WINDOWS
        } else {
            &Codec::BTRFS
        };
        let codec = if cfg!(windows) {
            v.codec_windows
        } else {
            v.codec_btrfs
        };
        body = body
            .child(divider())
            .child(section("Compression"))
            .child(setting(
                "Strength",
                codec_text(codec).1,
                strengths("set", codecs, Some(codec), |s, codec| {
                    s.change_settings(|v| v.set_codec(codec))
                }),
            ));
        if cfg!(windows) {
            body = body.child(setting_switch!(
                s,
                "set-games",
                "Leave DirectStorage games alone",
                "Compressing them can make them load slower.",
                protect_games
            ));
        }
        body = body.child(excludes_field(s));
    }
    let footer = row()
        .pt(12.0)
        .child(
            button("settings-reset", "Reset to defaults", false)
                .on_press(|s: &mut State| s.reset_settings()),
        )
        .child(
            button("settings-about", "About Saffron", false)
                .on_press(|s: &mut State| s.open_about()),
        )
        .child(el().grow(1.0))
        .child(button("settings-done", "Done", true).on_press(|s: &mut State| s.close_settings()));
    Some(
        Dialog {
            key: "settings",
            width: 600.0,
            icon: &icons::SETTINGS,
            title: "Settings".into(),
            close: State::close_settings,
        }
        .build(body, footer),
    )
}

fn excludes_field(s: &State) -> El {
    let error = s.excludes_error();
    let hint = match &error {
        Some(error) => note(format!("Can't be used: {error}"), DANGER),
        None => note(
            "File types or folder names, separated by commas. The usual ones are compressed already or change all the time.",
            DIM,
        ),
    };
    col()
        .w_full()
        .gap(5.0)
        .child(text("Never compress").font(body_style()).color(TEXT))
        .child(hint)
        .child(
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
        )
}

// ── about ───────────────────────────────────────────────────────────────────────────────

const REPO_URL: &str = "https://github.com/Creative-Geek/saffron";

fn about_dialog(s: &State) -> Option<El> {
    if !s.about_open {
        return None;
    }
    let link = |key: &str, label: &str, url: &'static str| {
        button(key, label, false).on_press(move |s: &mut State| {
            if !crate::actions::open_with_default(url) {
                s.toast = Some((format!("Could not open {url}"), s.now + 4.0));
            }
        })
    };
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .items_center()
        .child(icon(&icons::BRAND, 72.0))
        .child(
            text(format!("Saffron {APP_VERSION}"))
                .font(title_style())
                .color(TEXT),
        )
        .child(text(APP_TAGLINE).font(body_style()).color(DIM))
        .child(
            row()
                .gap(8.0)
                .pt(4.0)
                .child(link("about-repo", "Website", REPO_URL))
                .child(link(
                    "about-issues",
                    "Report a problem",
                    "https://github.com/Creative-Geek/saffron/issues",
                ))
                .child(
                    button("about-logs", "Log folder", false).on_press(|s: &mut State| {
                        let dir = crate::logging::resolve_log_dir();
                        let _ = std::fs::create_dir_all(&dir);
                        if !crate::actions::open_folder_in_file_manager(&dir.to_string_lossy()) {
                            s.toast = Some((format!("Logs are in {}", dir.display()), s.now + 8.0));
                        }
                    }),
                ),
        )
        .child(
            paragraph(
                "Free and open source under the MIT License. The interface is made with Rune. \
                 File compression on Windows is adapted from Compactor by Thomas Hurst (MIT).",
            )
            .font(small_style()),
        );
    let footer = row()
        .child(
            button("about-updates", "Check for updates", false)
                .on_press(|s: &mut State| s.open_update_dialog()),
        )
        .child(el().grow(1.0))
        .child(button("about-close", "Close", true).on_press(|s: &mut State| s.about_open = false));
    Some(
        Dialog {
            key: "about",
            width: 440.0,
            icon: &icons::INFO,
            title: "About Saffron".into(),
            close: |s| s.about_open = false,
        }
        .build(body, footer),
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
        .build(body, footer),
    )
}

/// An icon-only button for the window header.
pub fn header_icon(key: &str, ic: &'static Icon, label: &'static str, active: bool) -> El {
    button_style(el().key(key).label(label), active)
        .px(7.0)
        .child(icon(ic, 15.0).color(if active { Color::WHITE } else { DIM }))
}
