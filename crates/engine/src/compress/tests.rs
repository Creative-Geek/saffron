use std::fs;
use std::path::Path;
use std::time::Duration;

use super::*;
use crate::testutil::TempDir;
use crate::tree::{Node, Tree};
use crate::{CancelToken, Method, ScanOptions, scan};

fn text(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 32);
    let mut i = 0u64;
    while out.len() < len {
        out.extend_from_slice(format!("line {i} of some sample text\n").as_bytes());
        i += 1;
    }
    out.truncate(len);
    out
}

fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8
        })
        .collect()
}

fn scan_dir(dir: &Path) -> Tree {
    let opts = ScanOptions {
        method: Method::Walk,
        ..Default::default()
    };
    scan(dir, &opts).unwrap().tree
}

fn plan_all(tree: &Tree, opts: &PlanOptions) -> Plan {
    plan(tree, &[tree.root], opts, &CancelToken::new()).unwrap()
}

fn names(plan: &Plan) -> Vec<String> {
    let mut names: Vec<String> = plan
        .paths()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A tree from `path = size` pairs below `root`, without touching the disk.
fn tree(root: &str, files: &[(&str, u64)]) -> Tree {
    let mut t = Tree::with_root(root);
    for (path, size) in files {
        let mut cur = t.root;
        let parts: Vec<&str> = path.split('/').collect();
        for (i, part) in parts.iter().enumerate() {
            let found = t.children(cur).find(|&c| &*t.node(c).name == *part);
            cur = found.unwrap_or_else(|| {
                let mut node = Node::new(*part, i + 1 < parts.len());
                if !node.is_dir {
                    node.size = *size;
                    node.allocated = *size;
                }
                t.push(cur, node)
            });
        }
    }
    t.compute_totals();
    t
}

#[test]
fn plans_skip_small_and_excluded_files() {
    let t = tree(
        "/data",
        &[
            ("a/big.txt", 100_000),
            ("a/tiny.txt", 4096),
            ("a/movie.MKV", 9_000_000),
            ("node_modules/lib.js", 50_000),
            ("b/deep/x.dll", 20_000),
        ],
    );
    let opts = PlanOptions {
        excludes: Excludes::parse("*.mkv, Node_Modules").unwrap(),
        ..Default::default()
    };
    let p = plan_all(&t, &opts);
    assert_eq!(names(&p), ["big.txt", "x.dll"]);
    assert_eq!(p.small, 1);
    assert_eq!(p.excluded, (2, 9_050_000));
    assert_eq!(p.bytes, 120_000);
    // Uncompressing ignores the exclusions, so nothing gets stuck compressed.
    let everything = PlanOptions {
        everything: true,
        ..opts
    };
    assert_eq!(plan_all(&t, &everything).file_count(), 4);
    let x = t.find("/data/b/deep/x.dll").unwrap();
    let one = plan(&t, &[x], &PlanOptions::default(), &CancelToken::new()).unwrap();
    assert_eq!(one.paths(), [Path::new("/data/b/deep/x.dll")]);
}

#[test]
fn exclusions_parse_defaults_and_report_bad_patterns() {
    Excludes::parse(DEFAULT_EXCLUDES).unwrap();
    Excludes::parse("").unwrap();
    let error = Excludes::parse("*.zip, [oops").unwrap_err();
    assert!(error.contains("[oops"), "{error}");
}

#[test]
fn direct_storage_games_are_left_alone_without_their_neighbours() {
    let t = tree(
        "D:\\",
        &[
            (
                "SteamLibrary/steamapps/common/First/bin/DStorageCore.DLL",
                9000,
            ),
            ("SteamLibrary/steamapps/common/First/data.pak", 90_000),
            ("SteamLibrary/steamapps/common/Second/data.pak", 80_000),
            (
                "Mine/Third/Engine/Binaries/ThirdParty/Windows/DirectStorage/dstorage.dll",
                9000,
            ),
            ("Mine/Third/content.pak", 70_000),
            ("Mine/Fourth/bin/x64/dstorage.dll", 9000),
            ("Mine/Fourth/game.exe", 9000),
            ("Mine/Fourth/assets.pak", 60_000),
            ("Mine/notes.txt", 50_000),
        ],
    );
    let p = plan_all(&t, &PlanOptions::default());
    assert_eq!(names(&p), ["data.pak", "notes.txt"]);
    assert_eq!(p.direct_storage.len(), 3, "{:?}", p.direct_storage);
    // Selecting only the data of a protected game does not get around it.
    let sep = std::path::MAIN_SEPARATOR;
    let data = t
        .find(&format!(
            "D:\\SteamLibrary{sep}steamapps{sep}common{sep}First{sep}data.pak"
        ))
        .unwrap();
    let one = plan(&t, &[data], &PlanOptions::default(), &CancelToken::new()).unwrap();
    assert_eq!(one.file_count(), 0);
    let all = PlanOptions {
        include_direct_storage: true,
        ..Default::default()
    };
    let p = plan_all(&t, &all);
    assert_eq!(p.file_count(), 9);
    assert_eq!(p.direct_storage.len(), 3);
}

#[test]
fn windows_folders_are_recognised() {
    for path in [
        r"C:\Windows",
        r"c:\windows\System32\x.dll",
        r"\\?\C:\Windows\x",
        r"D:\$Recycle.Bin\x",
        r"C:\System Volume Information",
    ] {
        assert!(plan::in_system_folder(path), "{path}");
    }
    for path in [
        r"C:\",
        r"C:\WindowsApps",
        r"D:\Games\Windows",
        "/Windows",
        r"C:\Users",
    ] {
        assert!(!plan::in_system_folder(path), "{path}");
    }
}

#[test]
fn samples_tell_text_from_noise() {
    let temp = TempDir::new("estimate");
    let share = |name: &str, data: Vec<u8>| {
        let path = temp.path().join(name);
        fs::write(&path, &data).unwrap();
        estimate::sample_file(&fs::File::open(path).unwrap(), data.len() as u64).unwrap()
    };
    assert!(share("text.txt", text(3_000_000)) < 0.6);
    assert!(share("noise.bin", noise(1_000_000)) > 0.95);
}

/// Compress and uncompress real files. Needs NTFS on Windows; on Linux it runs when
/// `SAFFRON_BTRFS` names a writable folder on btrfs.
#[test]
fn compresses_and_restores_real_files() {
    #[cfg(windows)]
    let temp = TempDir::new("compress");
    #[cfg(not(windows))]
    let temp = {
        let Some(base) = std::env::var_os("SAFFRON_BTRFS") else {
            return;
        };
        TempDir::new_in(Path::new(&base), "compress")
    };
    let dir = temp.path();
    fs::create_dir_all(dir.join("sub")).unwrap();
    for i in 0..12 {
        fs::write(dir.join(format!("sub/{i}.txt")), text(600_000 + i)).unwrap();
    }
    fs::write(dir.join("noise.bin"), noise(600_000)).unwrap();
    fs::hard_link(dir.join("sub/0.txt"), dir.join("linked.txt")).unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    fs::File::options()
        .write(true)
        .open(dir.join("sub/1.txt"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    // Held open for writing, as a running program would.
    #[cfg(windows)]
    let held = fs::File::options()
        .append(true)
        .open(dir.join("sub/2.txt"))
        .unwrap();
    #[cfg(unix)]
    fs::write(dir.join("shared.txt"), text(700_000)).unwrap();
    #[cfg(unix)]
    assert!(
        std::process::Command::new("cp")
            .arg("--reflink=always")
            .args([dir.join("shared.txt"), dir.join("shared-copy.txt")])
            .status()
            .unwrap()
            .success()
    );

    let backend = support(dir).unwrap();
    let store = dir.join("known.dat");
    for &codec in backend.codecs() {
        let t = scan_dir(dir);
        let p = plan_all(&t, &PlanOptions::default());
        let known = Known::load(&store);
        let (control, progress) = (Control::new(), JobProgress::new());
        let op = Operation::Compress {
            codec,
            new_files: false,
        };
        let r = run(&p, op, &known, &control, &progress);
        println!("{codec:?}: {r:?}");
        assert_eq!((r.failed, r.denied), (0, 0), "{r:?}");
        assert_eq!(r.reached(), p.file_count());
        assert_eq!(progress.snapshot().files, p.file_count());
        assert_eq!(r.incompressible, 1, "{r:?}");
        if cfg!(windows) {
            assert_eq!((r.changed, r.in_use), (11, 1), "{r:?}");
            assert!(r.saved > 3_000_000, "{r:?}");
        } else {
            assert_eq!((r.changed, r.shared), (12, 2), "{r:?}");
            assert!(r.measured_from_free_space);
        }
        for i in 0..12 {
            assert_eq!(
                fs::read(dir.join(format!("sub/{i}.txt"))).unwrap(),
                text(600_000 + i)
            );
        }
        let modified = fs::metadata(dir.join("sub/1.txt")).unwrap().modified();
        assert_eq!(modified.unwrap(), old);

        // A folder scan must see the smaller sizes, and a second run finds nothing to do.
        let mut patched = t.clone();
        patched.set_allocated(&r.updates);
        let t = scan_dir(dir);
        if cfg!(windows) {
            let id = t.find("sub/3.txt").unwrap();
            println!("scan sees {:?}", t.node(id));
            assert!(t.node(id).allocated < t.node(id).size / 2);
            let sub = t.find("sub").unwrap();
            let seen = t.node(sub).allocated as i64;
            let after = patched.node(patched.find("sub").unwrap()).allocated as i64;
            assert!((seen - after).abs() < 12 * 4096, "{seen} {after}");
        }
        #[cfg(windows)]
        if codec == backend.codecs()[0] {
            whole_drive_scan_sees(&dir.join("sub"));
        }
        let p = plan_all(&t, &PlanOptions::default());
        let r = run(&p, op, &Known::load(&store), &control, &JobProgress::new());
        assert_eq!(r.changed, 0, "{r:?}");

        if backend.can_uncompress() {
            let everything = PlanOptions {
                everything: true,
                ..Default::default()
            };
            let p = plan_all(&t, &everything);
            let r = run(
                &p,
                Operation::Uncompress,
                &known,
                &control,
                &JobProgress::new(),
            );
            println!("uncompress: {r:?}");
            assert_eq!(r.changed, if cfg!(windows) { 11 } else { 12 }, "{r:?}");
            assert_eq!(r.failed, 0, "{r:?}");
            assert_eq!(fs::read(dir.join("sub/3.txt")).unwrap(), text(600_003));
        }
    }
    #[cfg(windows)]
    drop(held);
}

#[test]
fn a_stopped_run_reports_only_what_it_reached() {
    let temp = TempDir::new("compress-stop");
    fs::write(temp.path().join("a.txt"), text(100_000)).unwrap();
    let t = scan_dir(temp.path());
    let p = plan_all(&t, &PlanOptions::default());
    let control = Control::new();
    control.pause();
    let (c, progress) = (control.clone(), JobProgress::new());
    let run = std::thread::spawn(move || {
        run(&p, Operation::Uncompress, &Known::default(), &c, &progress)
    });
    std::thread::sleep(Duration::from_millis(50));
    assert!(!run.is_finished(), "a paused run must wait");
    control.stop();
    let report = run.join().unwrap();
    assert!(report.stopped);
    assert_eq!(report.reached(), 0);
}

/// Reading the MFT shows how NTFS stores compressed files, which Windows itself hides.
#[cfg(windows)]
fn whole_drive_scan_sees(sub: &Path) {
    let sub = fs::canonicalize(sub).unwrap();
    let sub = sub.to_string_lossy().replace(r"\\?\", "");
    let drive = &sub[..3];
    let flushed = std::process::Command::new("fsutil")
        .args(["volume", "flush", &drive[..2]])
        .status();
    let opts = crate::ScanOptions {
        method: crate::Method::Mft,
        ..Default::default()
    };
    let scan = match crate::scan(drive, &opts) {
        Ok(scan) => scan,
        // Needs administrator rights.
        Err(e) => return println!("no whole-drive scan ({flushed:?}): {e}"),
    };
    let t = scan.tree;
    let id = t.find(&format!(r"{sub}\3.txt")).unwrap();
    let n = t.node(id);
    println!("whole-drive scan sees {n:?}");
    assert!(n.allocated < n.size / 2);
    assert_eq!(n.attributes & 0x600, 0);
    let folder = t.find(&sub).unwrap();
    let plan = |everything| {
        let opts = PlanOptions {
            everything,
            ..Default::default()
        };
        super::plan(&t, &[folder], &opts, &CancelToken::new()).unwrap()
    };
    // File 2 was in use and 0 has a second name, which may be the one that carries its size.
    assert!(plan(false).already.0 >= 10);
    assert!(plan(false).file_count() <= 2);
    assert!(plan(true).file_count() >= 11);
}

static FORCED_WORKERS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn forced_workers() -> Option<usize> {
    Some(FORCED_WORKERS.load(Ordering::Relaxed)).filter(|&n| n > 0)
}

/// How long real folders take with different numbers of files at once:
/// `SAFFRON_BENCH=<dir>;<dir> cargo test --release -p saffron-engine worker_bench -- --ignored --nocapture`
#[test]
#[ignore]
fn worker_bench() {
    let dirs = std::env::var("SAFFRON_BENCH").unwrap();
    for dir in dirs.split(';') {
        println!("{dir}: default {}", {
            let op = Operation::Compress {
                codec: Codec::Lzx,
                new_files: false,
            };
            platform::worker_count(&[dir.into()], op)
        });
        for codec in [Codec::Lzx, Codec::Xpress8k] {
            for workers in [1, 2, 4, 8, 1] {
                let opts = PlanOptions {
                    include_direct_storage: true,
                    ..Default::default()
                };
                let p = plan_all(&scan_dir(Path::new(dir)), &opts);
                FORCED_WORKERS.store(workers, Ordering::Relaxed);
                let op = Operation::Compress {
                    codec,
                    new_files: false,
                };
                let go = |op| {
                    let start = std::time::Instant::now();
                    let (c, jp) = (Control::new(), JobProgress::new());
                    let r = run(&p, op, &Known::default(), &c, &jp);
                    (r, start.elapsed().as_secs_f64())
                };
                let (r, secs) = go(op);
                println!(
                    "{codec:?} x{workers}: {secs:.1} s, {} of {} files, {} MB, saved {} MB",
                    r.changed,
                    p.files.len(),
                    p.bytes >> 20,
                    r.saved >> 20
                );
                go(Operation::Uncompress);
            }
        }
    }
    FORCED_WORKERS.store(0, Ordering::Relaxed);
}
