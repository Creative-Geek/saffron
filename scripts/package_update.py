#!/usr/bin/env python3
"""Build the in-app update files for a release: compressed programs, patches from the
previous release, and the signed manifest. Needs `zstd` and `openssl`."""

import argparse
import hashlib
import json
import pathlib
import subprocess

APPS = {
    "windows-x86_64": "saffron-windows-x86_64.exe",
    "linux-x86_64": "saffron-linux-x86_64",
}
ROOT = pathlib.Path(__file__).resolve().parent.parent


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(*args):
    subprocess.run([str(a) for a in args], check=True)


def entry(path):
    return {"name": path.name, "size": path.stat().st_size}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--version", required=True)
    p.add_argument("--new", required=True, type=pathlib.Path, help="directory with the new programs")
    p.add_argument("--old", type=pathlib.Path, help="directory with the previous release")
    p.add_argument("--old-version")
    p.add_argument("--key", required=True, type=pathlib.Path, help="Ed25519 private key (PEM)")
    p.add_argument("--out", required=True, type=pathlib.Path)
    p.add_argument("--public-key", type=pathlib.Path, default=ROOT / "app/assets/update-key.pub")
    args = p.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    assets = {}
    for platform, name in APPS.items():
        new = args.new / name
        full = args.out / f"{name}.zst"
        run("zstd", "-19", "--long=27", "-q", "-f", new, "-o", full)
        asset = {"size": new.stat().st_size, "sha256": sha256(new), "full": entry(full), "patches": []}
        old = args.old / name if args.old else None
        if old and old.exists():
            patch = args.out / f"{name}.from-{args.old_version}.patch.zst"
            run("zstd", "-19", "--long=27", "-q", "-f", f"--patch-from={old}", new, "-o", patch)
            asset["patches"].append({"from_sha256": sha256(old), **entry(patch)})
        assets[platform] = asset

    manifest = args.out / "update.json"
    manifest.write_text(json.dumps({"version": args.version, "assets": assets}, indent=2))
    signature = args.out / "update.json.sig"
    run("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", args.key, "-in", manifest, "-out", signature)

    # A key that does not match the one built into the app would strand every user.
    der = subprocess.run(
        ["openssl", "pkey", "-in", str(args.key), "-pubout", "-outform", "DER"],
        check=True,
        capture_output=True,
    ).stdout
    if der[-32:] != args.public_key.read_bytes():
        raise SystemExit("signing key does not match app/assets/update-key.pub")


if __name__ == "__main__":
    main()
