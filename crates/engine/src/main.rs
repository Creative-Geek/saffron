//! `saffron-cli` — Saffron's fast scan engine CLI and benchmark harness.
//!
//! Commands:
//!   scan <path> [--method auto|mft|walk] [--no-one-fs] [--hardlinks once|each]
//!               [--top N] [--ext N] [--search QUERY]
//!   mft <dump-file> [--root-name NAME] [--hardlinks once|each] [--top N] [--ext N]
//!   bench <path> [--runs N] [--warmup N] [--walk] [--no-one-fs]
//!   dump-mft <drive> <out>          (Windows Administrator only)
//!
//! The engine is consumed in-process by the UI; this CLI exists for scanning, fixtures and
//! repeatable benchmarks.

use std::process::ExitCode;
use std::time::Duration;

use saffron_engine::{
    HardLinks, Method, MethodUsed, NodeFilter, Progress, Scan, ScanOptions, SortKey, Tree,
    WalkOptions, scan,
};

const HELP: &str = "\
saffron-cli — Saffron's fast disk-usage scan CLI and benchmark harness

USAGE:
  saffron-cli scan <path> [--method auto|mft|walk] [--no-one-fs]
                          [--hardlinks once|each] [--top N] [--ext N] [--search QUERY]
  saffron-cli mft <dump-or-image> [--root-name NAME] [--hardlinks once|each] [--top N] [--ext N]
  saffron-cli bench <path> [--runs N] [--warmup N] [--walk] [--no-one-fs]
  saffron-cli dump-mft <drive> <out>
  saffron-cli --help | --version

NOTES:
  scan   MFT is used only on Windows NTFS with Administrator rights; otherwise a directory
         walk (Linux getdents64+statx fast path, portable fallback) is used.
  mft    Reads a raw $MFT dump file or an NTFS volume image (e.g. mkntfs .img); portable,
         so it works on Linux for fixtures/images without Windows.
  bench  Runs repeated directory walks and reports wall time and files/sec.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Usage(msg)) => {
            eprintln!("error: {msg}\n\n{HELP}");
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

fn run(args: &[String]) -> Result<(), CliError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(CliError::Usage("missing command".into()));
    };
    let rest = &args[1..];
    match cmd {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            Ok(())
        }
        "-V" | "--version" | "version" => {
            println!(
                "saffron-cli {} (Saffron scan engine)",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        "scan" => cmd_scan(rest),
        "mft" => cmd_mft(rest),
        "bench" => cmd_bench(rest),
        "dump-mft" => cmd_dump_mft(rest),
        other => Err(CliError::Usage(format!("unknown command {other:?}"))),
    }
}

struct Opts {
    positional: Vec<String>,
    flags: Vec<(String, String)>,
}

fn parse_opts(args: &[String], value_flags: &[&str]) -> Result<Opts, CliError> {
    let mut positional = Vec::new();
    let mut flags = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if let Some(name) = a.strip_prefix("--") {
            if let Some((k, v)) = name.split_once('=') {
                flags.push((k.to_string(), v.to_string()));
            } else if value_flags.contains(&name) {
                let Some(v) = args.get(i + 1) else {
                    return Err(CliError::Usage(format!("--{name} needs a value")));
                };
                flags.push((name.to_string(), v.clone()));
                i += 1;
            } else {
                flags.push((name.to_string(), "true".into()));
            }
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

fn cmd_scan(args: &[String]) -> Result<(), CliError> {
    let opts = parse_opts(args, &["method", "hardlinks", "top", "ext", "search"])?;
    let path = opts
        .positional
        .first()
        .ok_or_else(|| CliError::Usage("scan needs a path".into()))?;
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
    let top = opts.number("top", 10)?;
    let ext_n = opts.number("ext", 15)?;
    let progress = Progress::new();
    let scan_opts = ScanOptions {
        method,
        hard_links: opts.hard_links()?,
        walk: WalkOptions {
            one_file_system: opts.get("no-one-fs").is_none(),
            ..Default::default()
        },
        cancel: Default::default(),
        progress: Some(progress),
    };
    let scan = scan(path, &scan_opts).map_err(|e| CliError::Run(e.to_string()))?;
    print_scan(&scan, &scan_opts, top, ext_n, opts.get("search"));
    Ok(())
}

fn cmd_mft(args: &[String]) -> Result<(), CliError> {
    let opts = parse_opts(args, &["root-name", "hardlinks", "top", "ext"])?;
    let path = opts
        .positional
        .first()
        .ok_or_else(|| CliError::Usage("mft needs a dump or image file path".into()))?;
    let root_name = opts.get("root-name").unwrap_or("C:\\");
    let top = opts.number("top", 10)?;
    let ext_n = opts.number("ext", 15)?;
    let scan_opts = ScanOptions {
        hard_links: opts.hard_links()?,
        ..Default::default()
    };
    let scan = if is_ntfs_image(path) {
        saffron_engine::load_mft_image(path, root_name, &scan_opts)
    } else {
        saffron_engine::load_mft(path, root_name, &scan_opts)
    }
    .map_err(|e| CliError::Run(e.to_string()))?;
    print_scan(&scan, &scan_opts, top, ext_n, None);
    Ok(())
}

fn is_ntfs_image(path: &str) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 11];
    f.read_exact(&mut head).is_ok() && &head[3..11] == b"NTFS    "
}

fn cmd_dump_mft(args: &[String]) -> Result<(), CliError> {
    let opts = parse_opts(args, &[])?;
    if opts.positional.len() != 2 {
        return Err(CliError::Usage("dump-mft needs <drive> <out-file>".into()));
    }
    let written = saffron_engine::dump_mft(&opts.positional[0], &opts.positional[1])?;
    println!("wrote {written} bytes to {}", opts.positional[1]);
    Ok(())
}

fn cmd_bench(args: &[String]) -> Result<(), CliError> {
    let opts = parse_opts(args, &["runs", "warmup"])?;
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

fn print_scan(scan: &Scan, opts: &ScanOptions, top: usize, ext_n: usize, search: Option<&str>) {
    let t = &scan.tree;
    let root = t.node(t.root);
    let entries = root.files + root.dirs + 1;
    println!("path: {}", t.path(t.root));
    println!(
        "method: {} (requested {:?}){}{}",
        scan.method.as_str(),
        opts.method,
        scan.fallback_reason
            .as_deref()
            .map(|r| format!(" — fallback: {r}"))
            .unwrap_or_default(),
        if scan.cancelled { " — CANCELLED" } else { "" }
    );
    println!(
        "elapsed: {:.2} ms ({:.0} files/s, {:.0} entries/s)",
        ms(scan.elapsed),
        per_sec(root.files, scan.elapsed),
        per_sec(entries, scan.elapsed)
    );
    println!(
        "entries: {} ({} files, {} folders)",
        fmt_count(entries),
        fmt_count(root.files),
        fmt_count(root.dirs)
    );
    println!(
        "size: {} logical / {} allocated",
        fmt_bytes(root.size),
        fmt_bytes(root.allocated)
    );
    println!("errors: {}", fmt_count(scan.errors));
    if let Some(m) = &scan.mft {
        println!(
            "mft: record_size={} records_total={} in_use={} corrupt={} orphans={} bytes_read={} read_parse={:.1}ms build={:.1}ms",
            m.record_size,
            m.records_total,
            m.records_in_use,
            m.records_corrupt,
            m.orphans,
            m.bytes_read,
            m.read_parse_time.as_secs_f64() * 1000.0,
            m.build_time.as_secs_f64() * 1000.0
        );
    }

    if top > 0 {
        println!("\nTop {top} files:");
        for (rank, &id) in t.top_files(t.root, top).iter().enumerate() {
            let n = t.node(id);
            println!(
                "  {:>3}. {:>10}  {:>10}  {}",
                rank + 1,
                fmt_bytes(n.size),
                fmt_bytes(n.allocated),
                t.path(id)
            );
        }
        println!("\nTop {top} folders:");
        for (rank, &id) in t.top_dirs(t.root, top).iter().enumerate() {
            let n = t.node(id);
            println!(
                "  {:>3}. {:>10}  {:>10}  {}",
                rank + 1,
                fmt_bytes(n.size),
                fmt_bytes(n.allocated),
                t.path(id)
            );
        }
    }

    if ext_n > 0 {
        let exts = t.extensions(t.root);
        println!(
            "\nExtensions ({} total, top {}):",
            exts.len(),
            ext_n.min(exts.len())
        );
        for e in exts.iter().take(ext_n) {
            println!(
                "  {:>10}  {:>10}  {:>7} files  .{}",
                fmt_bytes(e.size),
                fmt_bytes(e.allocated),
                fmt_count(e.files),
                if e.extension.is_empty() {
                    "(none)"
                } else {
                    &e.extension
                }
            );
        }
    }

    if let Some(q) = search {
        let res = t.search(t.root, q, &Default::default());
        println!(
            "\nSearch {:?}: {} matches ({} examined), showing {}",
            q,
            fmt_count(res.matches),
            fmt_count(res.examined),
            res.hits.len()
        );
        for &id in &res.hits {
            let n = t.node(id);
            println!(
                "  {:>10}  {:>10}  {}",
                fmt_bytes(n.size),
                fmt_bytes(n.allocated),
                t.path(id)
            );
        }
    }

    // Show a paged children query through the public query API (first folder with children).
    if let Some(dir) = first_dir_with_children(t) {
        let page = t.children_page(&saffron_engine::ChildrenQuery {
            parent: dir,
            sort: SortKey::Size,
            descending: true,
            filter: NodeFilter::All,
            offset: 0,
            limit: 3,
        });
        if page.total > 0 {
            let names: Vec<String> = page
                .nodes
                .iter()
                .map(|&i| format!("{} ({})", t.node(i).name, fmt_bytes(t.node(i).size)))
                .collect();
            println!(
                "\nLargest children of {} ({} total): {}",
                t.path(dir),
                page.total,
                names.join(", ")
            );
        }
    }
}

fn first_dir_with_children(t: &Tree) -> Option<u32> {
    t.preorder(t.root)
        .into_iter()
        .find(|&i| t.node(i).is_dir && t.node(i).first_child != saffron_engine::NONE)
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
