//! CLI integration tests for `saffron-cli`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_saffron-cli")
}

fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "saffron-cli-test-{tag}-{}-{}",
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

    let run = |args: &[&str]| {
        let out = Command::new(bin()).args(args).output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let target = root.to_str().unwrap();
    let saved = root.with_extension("csv");
    let saved = saved.to_str().unwrap();

    let (code, text, err) = run(&[
        "report", target, "--method", "walk", "--search", "deep", "--save", saved,
    ]);
    assert_eq!(code, Some(0), "{err}");
    assert!(text.contains("3 files, 2 folders"), "{text}");
    assert!(text.contains("Where the space is"), "{text}");
    assert!(text.contains("Alpha/"), "{text}");
    assert!(text.contains("Largest files"), "{text}");
    assert!(text.contains("Search \"deep\": 1 matches"), "{text}");

    // A bare target is a report too, and a snapshot can be drilled into without rescanning.
    let (code, text, err) = run(&[saved, "--path", "Alpha/sub"]);
    assert_eq!(code, Some(0), "{err}");
    assert!(text.contains("saved snapshot"), "{text}");
    assert!(
        text.contains("deep.bin") && !text.contains("top.log"),
        "{text}"
    );

    let (code, text, err) = run(&["report", target, "--json", "--min-size", "1KB"]);
    assert_eq!(code, Some(0), "{err}");
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["totals"]["files"], 3);
    assert_eq!(json["totals"]["size"], 4201);
    assert_eq!(json["tree"]["children"][0]["type"], "folder");

    for bad in [
        &["report", target, "--bogus"][..],
        &["report", target, "--min-size", "lots"],
        &["report"],
    ] {
        assert_eq!(run(bad).0, Some(2), "{bad:?}");
    }
    let (code, _, err) = run(&["report", target, "--path", "nope"]);
    assert_eq!(code, Some(1), "{err}");
    let (code, text, _) = run(&["report", "--help"]);
    assert_eq!(code, Some(0));
    assert!(text.contains("FOR SCRIPTS AND AI AGENTS"), "{text}");
    fs::remove_file(saved).unwrap();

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
