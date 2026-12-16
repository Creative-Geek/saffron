//! Theme tokens, layout metrics and formatting helpers.

use rune::Color;

/// sRGB hex to Rune's linear-light [`Color`].
pub fn rgb(hex: u32) -> Color {
    Color::srgb(hex)
}

// Neutral high-contrast charcoal theme: darker panels/canvas, near-white primary text, clear
// hover fill. Color comes from icons and the treemap, not blue/cyan chrome. Hex values decoded
// from sRGB to Rune's linear color space (the renderer encodes to sRGB).
pub const BG: Color = Color {
    r: 0.00699541,
    g: 0.00699541,
    b: 0.00802319,
    a: 1.0,
}; // #141416
pub const PANEL: Color = Color {
    r: 0.01298303,
    g: 0.01298303,
    b: 0.01520851,
    a: 1.0,
}; // #1e1e21
pub const PANEL2: Color = Color {
    r: 0.02315337,
    g: 0.02315337,
    b: 0.02732089,
    a: 1.0,
}; // #2a2a2e
pub const PANEL3: Color = Color {
    r: 0.03688945,
    g: 0.03688945,
    b: 0.04518620,
    a: 1.0,
}; // #36363c
pub const BORDER: Color = Color {
    r: 0.04817182,
    g: 0.04817182,
    b: 0.05951124,
    a: 1.0,
}; // #3e3e45
pub const DIVIDER: Color = Color {
    r: 0.02415763,
    g: 0.02415763,
    b: 0.02842604,
    a: 1.0,
}; // #2b2b2f
pub const MENU: Color = Color {
    r: 0.01850022,
    g: 0.01850022,
    b: 0.02217388,
    a: 1.0,
}; // #252529
pub const HOVER: Color = Color {
    r: 0.03310477,
    g: 0.03310477,
    b: 0.04231141,
    a: 1.0,
}; // #33333a
pub const MAP_BG: Color = Color {
    r: 0.00518152,
    g: 0.00518152,
    b: 0.00604883,
    a: 1.0,
}; // #101012
pub const TEXT: Color = Color {
    r: 0.90466117,
    g: 0.90466117,
    b: 0.92158186,
    a: 1.0,
}; // #f4f4f6
pub const DIM: Color = Color {
    r: 0.47932018,
    g: 0.47932018,
    b: 0.53947949,
    a: 1.0,
}; // #b8b8c2
pub const DIM2: Color = Color {
    r: 0.26225066,
    g: 0.26225066,
    b: 0.30946892,
    a: 1.0,
}; // #8c8c97
pub const ACCENT: Color = Color {
    r: 0.21223076,
    g: 0.43415364,
    b: 0.74540421,
    a: 1.0,
}; // #7fb0e0 (focus rings only)
pub const SEL: Color = Color {
    r: 0.02028856,
    g: 0.10224173,
    b: 0.26225066,
    a: 1.0,
}; // #275a8c (Windows-style selection highlight)
pub const GUIDE: Color = Color {
    r: 0.06847817,
    g: 0.06847817,
    b: 0.08865559,
    a: 1.0,
}; // #4a4a54 (tree guide lines)
pub const BAR: Color = Color {
    r: 0.03688945,
    g: 0.03688945,
    b: 0.04817182,
    a: 1.0,
}; // #36363e (% of parent meter)
pub const DANGER: Color = Color {
    r: 1.0,
    g: 0.19461783,
    b: 0.16826940,
    a: 1.0,
}; // #ff7a72

/// Product name and tagline from the brand kit (`branding/brand.md`).
pub const APP_NAME: &str = "Saffron";
pub const APP_TAGLINE: &str = "See what's eating your disk.";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// User-facing name for the OS trash/recycle bin.
pub fn trash_label() -> &'static str {
    if cfg!(windows) {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

pub const WIN_W: f32 = 1440.0;
pub const WIN_H: f32 = 900.0;
pub const HEADER_H: f32 = 42.0;
pub const SCAN_BAR_H: f32 = 86.0;
pub const CRUMBS_H: f32 = 28.0;
pub const FOOTER_H: f32 = 28.0;
pub const TYPES_W: f32 = 340.0;
pub const TYPES_MIN_W: f32 = 250.0;
pub const TYPES_MAX_FRAC: f32 = 0.6;
pub const ROW_H: f32 = 24.0;
pub const SPLITTER_H: f32 = 5.0;
pub const RASTER_SCALE: f32 = 2.0;

pub const EXT_ROWS_CAP: usize = 300;
pub const SEARCH_LIMIT: usize = 200;
pub const SEARCH_MIN_LEN: usize = 2;
pub const SEARCH_DEBOUNCE: f64 = 0.22;

pub const COL_PCT: f32 = 98.0;
pub const COL_SIZE: f32 = 82.0;
pub const COL_ALLOC: f32 = 88.0;
pub const COL_ITEMS: f32 = 66.0;
pub const COL_FILES: f32 = 66.0;
pub const COL_FOLDERS: f32 = 68.0;
pub const COL_MODIFIED: f32 = 134.0;
pub const COL_ATTR: f32 = 34.0;

pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else if v >= 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.2} {}", UNITS[u])
    }
}

/// Thousands-separated count for the loose-files group label.
pub fn fmt_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Compact count for dense columns (1234 -> "1.2k", 1_200_000 -> "1.20M").
pub fn fmt_compact(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1e9)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// Unix seconds as `YYYY-MM-DD HH:MM` (UTC), deterministic across machines.
pub fn fmt_time(unix_secs: Option<f64>) -> String {
    let Some(secs) = unix_secs.filter(|s| *s > 0.0) else {
        return String::new();
    };
    let total = secs as i64;
    let days = total.div_euclid(86_400);
    let rem = total.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        (rem % 3600) / 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
