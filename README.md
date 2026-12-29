# Saffron

**See what's eating your disk.**

Saffron is a fast disk-usage explorer for Windows, Linux, and (later) macOS, written in Rust with a native [Rune](https://github.com/anomalyco/rune) GUI. It scans a drive or folder, shows where space actually went in a dense virtualized tree, and paints a cached treemap of the whole scan.

[![CI](https://github.com/Creative-Geek/saffron/actions/workflows/ci.yml/badge.svg)](https://github.com/Creative-Geek/saffron/actions/workflows/ci.yml)

## Screenshots

![Saffron Ready-to-Scan start screen: persistent Select/Scan bar, capacity panel and scan-source options (no Path box)](screenshots/start.png)

![Tree View with files groups sorted among folders, View tabs, extensions panel and full-width treemap](screenshots/folder.png)

![Flat File View listing every file across the scan, sortable by name, size, allocated or modified](screenshots/file-view.png)

![Loose files grouped under a folder, with direct-only totals, shown inline with file-type icons](screenshots/files.png)

![Deleted folder crossed out in the tree and painted red on the treemap until Scan refreshes](screenshots/deleted.png)

![Scan progress dialog with a determinate MFT progress bar, live counters and a smooth timer](screenshots/scanning.png)

![Check for Updates dialog showing Saffron v1.3.0 is up to date with the latest GitHub release](screenshots/updates.png)

![Explorer-style context menu over the treemap](screenshots/context.png)

![Confirmation dialog citing the full path before moving a file to the Trash/Recycle Bin](screenshots/delete.png)

![Compress dialog with strength, the number of files and the likely saving](screenshots/compress.png)

![Task list in the lower right corner with progress, pause and stop](screenshots/tasks.png)

![Settings window](screenshots/settings.png)

## Features

- **Ready-to-Scan start screen, no Path box** — Saffron never scans automatically on launch. The persistent top scan bar has a **Select:** dropdown, **Scan** button, and capacity panel (`Selection`, `Total Space`, `Space Used`, `Space Free`). The same scan bar stays in place after scanning: pick another drive/source and click **Scan** to replace the scan (there is no separate "New Scan" screen or button).
  - **Select Folder...** — native folder picker; choosing a folder starts the scan immediately.
  - **Select Multiple...** — pick several folders at once; they scan immediately and combine under a synthetic root.
  - **MFT file...** — open a raw `$MFT` dump or an NTFS volume image offline.
  - **CSV file...** — load a previous Saffron CSV export and browse it like a live scan.
- **Fast scanning engine** — Windows raw NTFS MFT scanning for whole drive roots with automatic fallback to a Win32 directory walk; Linux parallel `getdents64` + `statx` walker; portable fallback walker for other platforms. All scanned in-process with progress and cancellation. Also available as a standalone console tool, **Saffron CLI** (`saffron-cli`): `report` (see below), `bench` and `dump-mft` (Windows Administrator).
- **Smooth live scan progress** — the scanning overlay keeps its timer moving at ~20 Hz (50 ms UI wake while a scan runs), shows a determinate progress bar with read bytes/percentage for MFT scans, updates file/folder/byte counters while records are parsed, switches to "Finalizing scan" during tree build, and shows an animated indeterminate bar with "Scanning folders…" for directory walks. No more frozen timers or zero counters during admin MFT reads.
- **Windows: automatic elevation** — Saffron tries to elevate via the UAC prompt on launch (`ShellExecuteW("runas")`, preserving arguments), unless turned off in Settings. If UAC is granted the elevated instance takes over; if declined or unavailable, Saffron keeps running unelevated and falls back to directory walking. Headless/tooling runs never prompt.
- **No console window on Windows** — the Windows app is built as a GUI-subsystem executable (the optional `saffron-cli` console tool remains console-based).
- **Dense virtualized tree** — sortable columns (`Name`, `% of Parent`, `Size`, `Allocated`, `Items`, `Files`, `Folders`, `Modified`, `Attr`), folder/file/drive icons, tree guide lines, expander boxes and `% of Parent` meter bars. Every child row is available (no 5000-row cap); only the visible rows are mounted.
- **Flat File View** — switch between **Tree View** and **File View** above the table. File View lists every file in the scan (collected, filtered and sorted on worker threads), sortable by `Name`, `Size`, `Allocated` or `Modified`, with columns for name, folder path, extension, size, allocated, `% of Scan`, modified time and attributes. Type in the search box to filter files by name or folder path; click a row to highlight it, double-click or press Enter to open it, or right-click/Delete to act on it. Arrow keys move through the filtered list; Left/Backspace returns to the Tree View.
- **Loose-files groups, sorted with folders** — each expanded folder with direct files shows an expandable `[N Files in <path>]` group that sorts normally among the sibling folders by the active column (`Size`, `Allocated`, `Items`, `Files`, `Folders`, `Modified`, `Name`) using its direct-only totals (never subfolders). The group row's Size, Allocated, Items, Files and Folders columns total only the direct loose files; expand it to see each file with its icon, sizes, `% of Parent`, and modified time.
- **Explorer-like interaction with expand/collapse animation** — single click highlights only; double-click or Enter opens a folder in the file manager or a file with its default app; the expander box or **Right arrow** expands rows: entries unfold downwards from their folder and fold back into it. **Left arrow** treats a loose-files group like a folder: on a file inside a group it highlights the group row first, then collapses that group, then highlights the parent folder, then collapses that, and so on; **Backspace** jumps up to the parent folder.
- **Multi-selection** — **Ctrl+click** adds or removes a file or folder, **Shift+click** selects a range, **Ctrl+Shift+click** adds a range to the selection, and **Shift+Up/Down** stretches it from the keyboard (Tree View and File View). The footer shows the count and combined size, the treemap outlines every selected entry, and Delete / Shift+Delete / context-menu Delete act on the whole selection after one confirmation listing the paths.
- **Hidden files and folders** — Unix dot-files/dot-folders are included in scans and Windows uses the real Hidden attribute; hidden rows stay visible with dimmed icon/name and `H` in `Attr`.
- **Full-width cached treemap** — squarified layout for the whole scan with hover/selection overlays over a cached base, labels, icons in the tooltip, a **Map** button to hide it, depth controls (`1 2 3 4 all`) and Logical/Allocated basis (Allocated by default). Spans the full window width below both the tree and the extensions panel. Deleted entries have their map tiles repainted red in the cached raster (no rescan/layout needed) until Scan refreshes.
- **Resizable panels** — drag the vertical splitter to resize the extensions panel and the horizontal splitter to resize tree vs. map height.
- **Extensions panel** — per-folder breakdown by extension with file-type icons, percentage, logical/allocated size and file counts, cached per folder and computed on a worker thread.
- **Search** — debounced full-scan case-insensitive search (press `/`) with results list showing name, path and size; click to reveal in the tree.
- **Properties** — in-app properties dialog with name, full path, type, logical/allocated size, contents counts, modified time and attributes.
- **Delete with confirmation (Delete / Shift+Delete)** — **Delete** asks to move the highlighted file/folder to the Recycle Bin (Windows) or Trash (Linux/BSD freedesktop trash, macOS), citing the full path; **Shift+Delete** asks to delete permanently with a "cannot be undone" warning. Cancel/Escape does nothing. Symlinks are moved/deleted as links; the scan root cannot be deleted.
- **Delete without rescanning** — after a confirmed delete, Saffron does not rescan the disk: the entry stays in the tree with a strikethrough name and dimmed icon (descendants too for a folder), and its treemap tile(s) turn red. Pressing Delete again on an already-deleted entry is refused. Click **Scan** (refresh) when you want the deleted entries removed from view and totals rebuilt. External background filesystem watching is not implemented; Saffron's own Delete/Shift+Delete and context-menu Delete are marked in place.
- **Compress in place** — right-click a file, folder or selection and choose **Compress…** to make it take less space while every program keeps reading it as before. Best for things that rarely change: package caches, toolchains, games. The dialog lists what it covers and predicts the saving from samples before anything is changed, and it can uncompress again.
  - **Windows (NTFS):** per-file compression as in `compact /exe` (XPRESS4K/8K/16K or LZX). A file that is changed later goes back to its full size. Windows' own folders and games using DirectStorage are left alone.
  - **Linux (btrfs):** LZO or ZSTD, optionally also for files added to those folders later. Files shared with snapshots or copies are skipped, because rewriting them would use more space. Uncompressing needs Linux 6.17+. ext4 and XFS can't compress single files.
- **Background tasks** — deleting and compressing run in the background. The button in the lower right opens the list with progress, time left, **Pause** and **Stop**. Closing the window while something runs asks first.
- **Settings and About** — sliders button in the header: startup update check (off by default), administrator prompt, map and file types on or off, map sizes and depth, sort order, compression strength, and names never to compress. Stored in `%APPDATA%\Saffron\settings.json` or `~/.config/saffron/settings.json`.
- **Context menu** — right-click a tree row or treemap tile for Open / Open in File Explorer, Open file location, Cut, Copy, Copy path, Copy name, Compress, Properties, and Delete.
- **CSV export** — export the current scan tree to a CSV file (RFC 4180, full paths and sizes) from the header toolbar.
- **In-app updates** — the **Updates** button checks the public GitHub Releases API. When a newer version exists, **Update Now** downloads it, verifies it, replaces the program and restarts. Usually only a patch of a few megabytes is downloaded; otherwise the compressed program (about 16 MB on Windows). Every update must be signed with the release key and match its checksum, or it is refused. `saffron --update` does the same without opening the window, and `saffron --check-updates` / `--version` only report. In-app updates are available on x86_64 Windows and Linux, from v1.3.0 on.
- **Crash handler, logs and diagnostics** — a startup panic hook writes a detailed crash report (`Version`, OS/arch, UTC time, pid, thread, source location, panic message and captured backtrace) to `logs/crash-<time>-<pid>.log`, appends an `ERROR ... PANIC` line to `saffron.log`, prints it to stderr, and on interactive Windows builds shows a native error dialog with the message and the crash report path. `saffron.log` also records startup, scan start/finish/failure, deletes and update-check results, and rotates at 2 MiB. Log directory (override with `SAFFRON_LOG_DIR`):
  - Windows: `%LOCALAPPDATA%\Saffron\logs`
  - Linux/BSD: `$XDG_STATE_HOME/saffron/logs` or `~/.local/state/saffron/logs`
  - macOS: `~/Library/Logs/Saffron`
- **Search, copy and navigation** — clipboard copy for paths/names with a footer notice; breadcrumb navigation; keyboard navigation.
- **Brand** — warm ivory folder + amber treemap mark on a charcoal tile; the brand kit (SVG, PNG sizes, Windows ICO, logo/wordmark, palette) lives in [`branding/`](branding/).

## Download

**Saffron v1.4.0** is the current release. Prebuilt x86-64 binaries are published on the [Releases page](https://github.com/Creative-Geek/saffron/releases/latest):

- Windows: `saffron-windows-x86_64.exe` (app), `saffron-cli-windows-x86_64.exe` (Saffron CLI)
- Linux: `saffron-linux-x86_64` (app), `saffron-cli-linux-x86_64` (Saffron CLI)

**Saffron CLI** answers "what is using my disk?" from a terminal, for people, scripts and AI agents. It only reads.

```sh
saffron-cli report C:\                               # disk totals, folder breakdown, largest files
saffron-cli report / --save scan.csv                 # keep the scan...
saffron-cli report scan.csv --path /home/me/project  # ...and drill in without rescanning
saffron-cli report ~/ --min-size 1GB --depth 6       # more or less detail
saffron-cli report ~/ --json                         # machine-readable, sizes in bytes
```

The report lists disk capacity, what the scan could not include, a folder-by-folder breakdown ranked by space used on disk, the largest files with dates, common cache/build/download folders summed by name, and file types. Targets can be folders, drives, saved `.csv` snapshots, raw `$MFT` dumps or NTFS images. Run `saffron-cli --help` for all options.

The builds are unsigned; Windows SmartScreen may warn on first run. On Linux, `chmod +x saffron-linux-x86_64`.

## Build from source

Requires Rust 1.99.1 (see `Cargo.toml` for the pinned Rune revision).

```sh
# Windowed app (opens the Ready-to-Scan start screen)
cargo run --release -p saffron

# Scan a folder/drive directly from the command line
cargo run --release -p saffron -- /path/to/scan
cargo run --release -p saffron -- --method walk /path/to/scan

# Version / update helpers
cargo run --release -p saffron -- --version
cargo run --release -p saffron -- --check-updates

# Saffron CLI (console scanner and benchmark harness)
cargo run --release -p saffron-engine --bin saffron-cli -- report /path/to/scan
cargo run --release -p saffron-engine --bin saffron-cli -- report /path/to/MFT-or-NTFS-image.img
cargo run --release -p saffron-engine --bin saffron-cli -- bench /path/to/folder --runs 3

# Tests
cargo test --locked -p saffron-engine
cargo test --locked -p saffron
```

### Headless UI tooling

Debug builds expose Rune's headless snapshot/tree tools:

```sh
target/debug/saffron --snap out.png --scale 2 --settle
target/debug/saffron /usr --snap folder.png --scale 2 --scene folder --settle
target/debug/saffron /usr --tree out.json --scene folder
target/debug/saffron --list-scenes
```

Scenes include `start`, `start-picker`, `folder`, `file`, `file-view`, `files`, `hover`, `search`, `scanning`, `types-hidden`, `context`, `properties`, `delete`, `deleted`, `updates`, `update-available`, `root`, `tasks`, `compress`, `settings`, `about`, `close`, `map-hidden`.

## How it works

- `app/` — Saffron's Rune desktop UI (start screen, virtualized tree, Flat File View, cached treemap, extensions, search, properties, dialogs, Check for Updates, Windows elevation).
- `crates/engine/` — `saffron-engine` library plus the `saffron-cli` console binary: UI-agnostic Rust scan engine (arena tree, Linux/portable walkers, raw NTFS MFT + image reader, hardlink/sparse/compressed accounting, queries, search, extensions, treemap layout/rasterizer, CSV import/export, file compression, deletion).

Scanning and analysis are fully local/in-process. Saffron does not phone home or upload file data. The only network requests are for updates: the public GitHub Releases API when you click **Updates**, turn on the startup check in Settings, or run `saffron --check-updates` / `--update`, and the release download when you ask to install.

## Platform notes

- **Windows x86-64:** supports raw NTFS MFT scanning for drive roots, UAC auto-elevation with walker fallback, Recycle Bin moves, native crash-report dialog. Uses Rune's CPU painter by default to avoid a direct-DX12 rendering issue in the pinned Rune revision; set `RUNE_CPU_FIRST=auto` to test GPU rendering.
- **Linux x86-64:** fast low-level parallel walker, freedesktop Trash, XDG portal native dialogs. Linux "Open file location" opens the containing folder.
- **macOS:** not yet built/packaged; the engine and UI have portable paths, and a native `.icns` and signing/notarization are still to do.

## License

MIT — see [LICENSE](LICENSE). Third-party notices for adapted engine code are in [`crates/engine/THIRD_PARTY_NOTICES.md`](crates/engine/THIRD_PARTY_NOTICES.md).
