//! CLI integration tests for `saffron-engine`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_saffron-engine")
}

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "saffron-engine-cli-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn scan_and_bench_commands_work_on_a_temp_tree() {
    let root = temp_dir("scan");
    fs::create_dir_all(root.join("Alpha/sub")).unwrap();
    fs::write(root.join("Alpha/a.txt"), b"hello").unwrap();
    fs::write(root.join("Alpha/sub/deep.bin"), vec![0u8; 4096]).unwrap();
    fs::write(root.join("top.log"), vec![0u8; 100]).unwrap();

    let out = Command::new(bin())
        .args([
            "scan",
            root.to_str().unwrap(),
            "--method",
            "walk",
            "--top",
            "2",
            "--ext",
            "3",
            "--search",
            "deep",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("method: walk"), "{stdout}");
    assert!(
        stdout.contains("entries: 6 (3 files, 2 folders)"),
        "{stdout}"
    );
    assert!(stdout.contains("errors: 0"), "{stdout}");
    assert!(stdout.contains("Search \"deep\": 1 matches"), "{stdout}");
    assert!(stdout.contains("deep.bin"), "{stdout}");
    assert!(stdout.contains("Top 2 files"), "{stdout}");

    let out = Command::new(bin())
        .args([
            "bench",
            root.to_str().unwrap(),
            "--walk",
            "--runs",
            "2",
            "--warmup",
            "0",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("run 1:"), "{stdout}");
    assert!(stdout.contains("summary: runs=2"), "{stdout}");
    assert!(stdout.contains("nodes=6"), "{stdout}");

    let out = Command::new(bin())
        .args(["scan", root.to_str().unwrap(), "--method", "mft"])
        .output()
        .unwrap();
    #[cfg(not(windows))]
    {
        assert!(!out.status.success(), "MFT scan must fail on non-Windows");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("only available on Windows"), "{stderr}");
    }
    #[cfg(windows)]
    {
        let _ = out;
    }

    let out = Command::new(bin()).arg("no-such-command").output().unwrap();
    assert_eq!(out.status.code(), Some(2));

    fs::remove_dir_all(&root).unwrap();
}
