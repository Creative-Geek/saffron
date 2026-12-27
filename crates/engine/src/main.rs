//! `saffron-cli` — "what is using my disk?" from a terminal, plus the scan benchmark harness.
//!
//! The engine is consumed in-process by the UI; this CLI is for people, scripts and AI agents.

mod report;

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use saffron_engine::{
    HardLinks, Method, MethodUsed, NONE, Scan, ScanOptions, Tree, WalkOptions, scan,
};

const HELP: &str = "\
saffron-cli: find out what is using disk space

USAGE:
  saffron-cli report <target> [options]    Report what takes up the space (read-only)
  saffron-cli <target> [options]           Same as report
  saffron-cli bench <folder> [--runs N] [--warmup N] [--walk] [--no-one-fs]
  saffron-cli dump-mft <drive> <out>       Copy a live $MFT to a file (Windows, Administrator)
  saffron-cli --help | --version

TARGET:
  A folder or drive (/, /home/me, C:\\), a snapshot written by --save (.csv),
  or a raw $MFT dump or NTFS volume image.

REPORT OPTIONS:
  --path <dir>        Describe only this folder inside the target
  --depth <n>         Levels in the folder breakdown (default 4)
  --min-size <size>   Smallest entry to list, e.g. 500MB or 2GB (default 1% of the total)
  --limit <n>         Most entries listed per folder (default 12)
  --top <n>           Largest files to list (default 15, 0 = none)
  --types <n>         File types to list (default 10, 0 = none)
  --search <text>     Also list the 50 largest entries whose name contains <text>
                      (--min-size applies when given)
  --by <measure>      allocated = space used on disk (default), size = logical size
  --json              Machine-readable output; all sizes are bytes
  --save <file.csv>   Also save the whole scan, to report on again without rescanning
  --method <m>        auto (default), walk, or mft (Windows NTFS, Administrator)
  --no-one-fs         Also descend into other mounted filesystems (Unix)
  --hardlinks <h>     once (default) or each, for MFT scans
  --root-name <name>  Drive name to show for an MFT dump or image (default C:\\)

FOR SCRIPTS AND AI AGENTS:
  1. Run `saffron-cli report <drive or folder>`. Read Notes first: they say what is missing
     from the totals.
  2. Drill into big folders with --path, and lower --min-size or raise --depth for detail.
     If scanning is slow, add --save scan.csv once and report on scan.csv afterwards.
  3. Nothing is ever deleted or changed by report. Confirm with the user before removing files.
  Exit status: 0 success, 1 the scan failed, 2 bad arguments.
";

fn main() -> ExitCode {
    // A closed pipe (`| head`) ends the program quietly instead of panicking.
    #[cfg(unix)]
    // SAFETY: restoring the default disposition before any thread is started.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Usage(msg)) => {
            eprintln!("error: {msg}\nRun `saffron-cli --help` for usage.");
            ExitCode::from(2)
        }
        Err(CliError::Run(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

enum CliError {
    Usage(String),
    Run(String),
}

impl From<std::io::Error> for CliError {
    fn from(e: std::io::Error) -> Self {
        CliError::Run(e.to_string())
    }
}

const REPORT_VALUES: [&str; 11] = [
    "path",
    "depth",
    "min-size",
    "limit",
    "top",
    "types",
    "search",
    "by",
    "save",
    "method",
    "hardlinks",
];
const REPORT_SWITCHES: [&str; 2] = ["json", "no-one-fs"];

fn run(args: &[String]) -> Result<(), CliError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(CliError::Usage("missing command or target".into()));
    };
    let rest = &args[1..];
    if args
        .iter()
        .any(|a| a == "--help" || a == "-h" || a == "help")
    {
        let _ = std::io::stdout().write_all(HELP.as_bytes());
        return Ok(());
    }
    match cmd {
        "-V" | "--version" | "version" => {
            println!(
                "saffron-cli {} (Saffron scan engine)",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        // `scan` and `mft` are the earlier names of `report`.
        "report" | "scan" | "mft" => cmd_report(rest),
        "bench" => cmd_bench(rest),
        "dump-mft" => cmd_dump_mft(rest),
        other if other.starts_with("--") || Path::new(other).exists() => cmd_report(args),
        other => Err(CliError::Usage(format!(
            "{other:?} is not a command or an existing path"
        ))),
    }
}

struct Opts {
    positional: Vec<String>,
    flags: Vec<(String, String)>,
}

fn parse_opts(args: &[String], values: &[&str], switches: &[&str]) -> Result<Opts, CliError> {
    let mut positional = Vec::new();
    let mut flags = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(name) = a.strip_prefix("--") {
            let (name, inline) = match name.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (name, None),
            };
            let value = if switches.contains(&name) && inline.is_none() {
                "true".to_string()
            } else if values.contains(&name) {
                match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        args.get(i)
                            .cloned()
                            .ok_or_else(|| CliError::Usage(format!("--{name} needs a value")))?
                    }
                }
            } else {
                return Err(CliError::Usage(format!("unknown option {a}")));
            };
            flags.push((name.to_string(), value));
        } else {
            positional.push(a.clone());
        }
        i += 1;
    }
    Ok(Opts { positional, flags })
}

impl Opts {
    fn get(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn number(&self, name: &str, default: usize) -> Result<usize, CliError> {
        match self.get(name) {
            None => Ok(default),
            Some(v) => v
                .parse()
                .map_err(|_| CliError::Usage(format!("--{name} expects a number, got {v:?}"))),
        }
    }
    fn target(&self) -> Result<&str, CliError> {
        match self.positional.as_slice() {
            [one] => Ok(one),
            [] => Err(CliError::Usage("missing target folder or file".into())),
            _ => Err(CliError::Usage(format!(
                "expected one target, got {:?}",
                self.positional
            ))),
        }
    }
    fn hard_links(&self) -> Result<HardLinks, CliError> {
        match self.get("hardlinks").unwrap_or("once") {
            "once" => Ok(HardLinks::CountOnce),
            "each" => Ok(HardLinks::CountEach),
            v => Err(CliError::Usage(format!(
                "--hardlinks expects once|each, got {v:?}"
            ))),
        }
    }
}

/// `500MB`, `2g`, `1.5 GiB` or a plain number of bytes (1 KB = 1024).
fn parse_size(text: &str) -> Option<u64> {
    let t = text.trim().to_ascii_lowercase();
    let split = t
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(t.len());
    let number: f64 = t[..split].parse().ok()?;
    let shift = match t[split..].trim() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 10,
        "m" | "mb" | "mib" => 20,
        "g" | "gb" | "gib" => 30,
        "t" | "tb" | "tib" => 40,
        _ => return None,
    };
    Some((number * (1u64 << shift) as f64) as u64)
}

/// Load the target: scan a folder, or read a snapshot, `$MFT` dump or NTFS image.
fn load(target: &str, root_name: &str, opts: &ScanOptions) -> Result<Scan, CliError> {
    let fail = |e: std::io::Error| CliError::Run(format!("{target}: {e}"));
    let path = Path::new(target);
    if !path.is_file() {
        return scan(path, opts).map_err(fail);
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
    {
        let start = std::time::Instant::now();
        let tree = saffron_engine::csv::load_csv(path).map_err(fail)?;
        return Ok(Scan {
            tree,
            method: MethodUsed::Csv,
            elapsed: start.elapsed(),
            errors: 0,
            unreadable: Vec::new(),
            skipped_mounts: Vec::new(),
            cancelled: false,
            fallback_reason: None,
            mft: None,
        });
    }
    let mut head = [0u8; 4];
    let is_record = std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
        .is_ok()
        && &head == b"FILE";
    if is_record || saffron_engine::is_ntfs_image(path) {
        return saffron_engine::load_mft_auto(path, root_name, opts).map_err(fail);
    }
    Err(CliError::Run(format!(
        "{target} is a file, not a folder, saved .csv snapshot, $MFT dump or NTFS image"
    )))
}

/// True when `path` is the top of a disk: a drive root, `/`, or a mount point.
fn is_disk_root(path: &str) -> bool {
    let path = Path::new(path);
    let Some(parent) = path.parent() else {
        return true;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!(
            (std::fs::metadata(path), std::fs::metadata(parent)),
            (Ok(a), Ok(b)) if a.dev() != b.dev()
        )
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        false
    }
}

fn find_folder(tree: &Tree, path: &str) -> Result<u32, CliError> {
    let missing = || CliError::Run(format!("no folder {path:?} in this scan"));
    let normal = |s: &str| {
        s.replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    let root = normal(&tree.path(tree.root));
    let wanted = normal(path);
    let absolute = path.starts_with(['/', '\\']) || path.get(1..2) == Some(":");
    // Multi-folder snapshots have a label for a root, so any of their paths may be absolute.
    let labelled = tree
        .children(tree.root)
        .any(|c| normal(&tree.path(c)).starts_with('/') && !root.starts_with('/'));
    let inside = wanted == root || wanted.starts_with(&format!("{root}/"));
    if absolute && !inside && !labelled {
        return Err(missing());
    }
    let id = tree.find(path).filter(|&i| i != NONE).ok_or_else(missing)?;
    if !tree.node(id).is_dir {
        return Err(CliError::Run(format!("{path:?} is a file, not a folder")));
    }
    Ok(id)
}

fn cmd_report(args: &[String]) -> Result<(), CliError> {
    let mut values = REPORT_VALUES.to_vec();
    values.push("root-name");
    // `--ext` is the earlier name of `--types`.
    values.push("ext");
    let opts = parse_opts(args, &values, &REPORT_SWITCHES)?;
    let target = opts.target()?;
    // `C:` alone means the current folder on that drive; people mean the drive.
    let target = if target.len() == 2 && target.ends_with(':') {
        format!("{target}\\")
    } else {
        target.to_string()
    };
    let method = match opts.get("method").unwrap_or("auto") {
        "auto" => Method::Auto,
        "mft" => Method::Mft,
        "walk" => Method::Walk,
        v => {
            return Err(CliError::Usage(format!(
                "--method expects auto|mft|walk, got {v:?}"
            )));
        }
    };
    let by = match opts.get("by").unwrap_or("allocated") {
        "allocated" => report::By::Allocated,
        "size" => report::By::Size,
        v => {
            return Err(CliError::Usage(format!(
                "--by expects allocated|size, got {v:?}"
            )));
        }
    };
    let min_size = opts
        .get("min-size")
        .map(|v| {
            parse_size(v).ok_or_else(|| {
                CliError::Usage(format!("--min-size expects a size like 500MB, got {v:?}"))
            })
        })
        .transpose()?;
    let types = opts.number("ext", 10)?;
    let report_opts = report::Options {
        by,
        depth: opts.number("depth", 4)?,
        per_folder: opts.number("limit", 12)?,
        min_size,
        top_files: opts.number("top", 15)?,
        types: opts.number("types", types)?,
        search: opts.get("search").map(str::to_string),
    };
    let scan_opts = ScanOptions {
        method,
        hard_links: opts.hard_links()?,
        walk: WalkOptions {
            one_file_system: opts.get("no-one-fs").is_none(),
            ..Default::default()
        },
        ..Default::default()
    };
    let scan = load(&target, opts.get("root-name").unwrap_or("C:\\"), &scan_opts)?;
    if let Some(out) = opts.get("save") {
        saffron_engine::csv::export_csv(&scan.tree, out)
            .map_err(|e| CliError::Run(format!("could not save {out}: {e}")))?;
        eprintln!("saved snapshot to {out}");
    }
    let tree = &scan.tree;
    let focus = match opts.get("path") {
        Some(path) => find_folder(tree, path)?,
        None => tree.root,
    };
    let live = matches!(scan.method, MethodUsed::Walk | MethodUsed::Mft);
    let scanned = tree.path(tree.root);
    let report = report::Report {
        scan: &scan,
        focus,
        opts: report_opts,
        disk: live
            .then(|| saffron_engine::disk::disk_info(&scanned))
            .flatten(),
        whole_disk: live && is_disk_root(&scanned),
        target: target.clone(),
        newest: Default::default(),
    };
    let text = if opts.get("json").is_some() {
        report.json()
    } else {
        report.text()
    };
    let _ = std::io::stdout().write_all(text.as_bytes());
    Ok(())
}

fn cmd_dump_mft(args: &[String]) -> Result<(), CliError> {
    let opts = parse_opts(args, &[], &[])?;
    if opts.positional.len() != 2 {
        return Err(CliError::Usage("dump-mft needs <drive> <out-file>".into()));
    }
    let written = saffron_engine::dump_mft(&opts.positional[0], &opts.positional[1])?;
    println!("wrote {written} bytes to {}", opts.positional[1]);
    Ok(())
}

fn cmd_bench(args: &[String]) -> Result<(), CliError> {
    let opts = parse_opts(args, &["runs", "warmup"], &["walk", "no-one-fs"])?;
    let path = opts
        .positional
        .first()
        .ok_or_else(|| CliError::Usage("bench needs a path".into()))?;
    let runs = opts.number("runs", 3)?.max(1);
    let warmup = opts.number("warmup", 1)?;
    let method = if opts.get("walk").is_some() {
        Method::Walk
    } else {
        Method::Auto
    };
    let scan_opts = ScanOptions {
        method,
        hard_links: HardLinks::CountOnce,
        walk: WalkOptions {
            one_file_system: opts.get("no-one-fs").is_none(),
            ..Default::default()
        },
        cancel: Default::default(),
        progress: None,
    };
    for i in 0..warmup {
        let s = scan(path, &scan_opts)?;
        let root = s.tree.node(s.tree.root);
        println!(
            "warmup {}: {} entries in {:.2} ms ({})",
            i + 1,
            fmt_count(root.files + root.dirs + 1),
            ms(s.elapsed),
            s.method.as_str()
        );
    }
    let mut results = Vec::new();
    for i in 0..runs {
        let s = scan(path, &scan_opts)?;
        let root = s.tree.node(s.tree.root);
        let entries = root.files + root.dirs + 1;
        results.push(RunResult {
            elapsed: s.elapsed,
            entries,
            files: root.files,
            dirs: root.dirs,
            bytes: root.size,
            allocated: root.allocated,
            errors: s.errors,
            nodes: s.tree.len() as u64,
            method: s.method,
        });
        let r = results.last().unwrap();
        println!(
            "run {}: {:.2} ms | {} entries | {:.0} files/s | {} logical | {} allocated | errors {} | {}",
            i + 1,
            ms(r.elapsed),
            fmt_count(r.entries),
            per_sec(r.files, r.elapsed),
            fmt_bytes(r.bytes),
            fmt_bytes(r.allocated),
            r.errors,
            r.method.as_str()
        );
    }
    let mut sorted = results.clone();
    sorted.sort_by(|a, b| a.elapsed.cmp(&b.elapsed));
    let median = sorted[sorted.len() / 2];
    let best = sorted[0];
    println!(
        "summary: runs={} median={:.2} ms ({:.0} files/s, {:.0} entries/s) best={:.2} ms errors={} nodes={}",
        runs,
        ms(median.elapsed),
        per_sec(median.files, median.elapsed),
        per_sec(median.entries, median.elapsed),
        ms(best.elapsed),
        median.errors,
        fmt_count(median.nodes)
    );
    Ok(())
}

#[derive(Clone, Copy)]
struct RunResult {
    elapsed: Duration,
    entries: u64,
    files: u64,
    #[allow(dead_code)]
    dirs: u64,
    bytes: u64,
    allocated: u64,
    errors: u64,
    nodes: u64,
    #[allow(dead_code)]
    method: MethodUsed,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn per_sec(count: u64, d: Duration) -> f64 {
    if d.as_secs_f64() <= 0.0 {
        0.0
    } else {
        count as f64 / d.as_secs_f64()
    }
}

fn fmt_bytes(n: u64) -> String {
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

fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (k, ch) in s.chars().enumerate() {
        if k > 0 && (s.len() - k) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
