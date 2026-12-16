# Saffron

**See what's eating your disk.**

Saffron is a fast disk-usage explorer for Windows, Linux, and (later) macOS, written in Rust with a native [Rune](https://github.com/anomalyco/rune) GUI. It scans a drive or folder, shows where space actually went in a dense virtualized tree, and paints a cached treemap of the whole scan.

[![CI](https://github.com/Creative-Geek/saffron/actions/workflows/ci.yml/badge.svg)](https://github.com/Creative-Geek/saffron/actions/workflows/ci.yml)

## Screenshots

![Saffron Ready-to-Scan start screen: persistent Select/Scan bar, capacity panel and scan-source options (no Path box)](screenshots/start.png)

![Tree View with loose-files group, View tabs, extensions panel and full-width treemap](screenshots/folder.png)

![Flat File View listing every file across the scan, sortable by name, size, allocated or modified](screenshots/file-view.png)

![Loose files grouped under a folder, with direct-only totals, shown inline with file-type icons](screenshots/files.png)

![Check for Updates dialog showing Saffron v1.0.0 is up to date with the latest GitHub release](screenshots/updates.png)

![Explorer-style context menu over the treemap](screenshots/context.png)

![Confirmation dialog citing the full path before moving a file to the Trash/Recycle Bin](screenshots/delete.png)

## Features

- **Ready-to-Scan start screen, no Path box** — Saffron never scans automatically on launch. The persistent top scan bar has a **Select:** dropdown, **Scan** button, and capacity panel (`Selection`, `Total Space`, `Space Used`, `Space Free`). The same scan bar stays in place after scanning: pick another drive/source and click **Scan** to replace the scan (there is no separate "New Scan" screen or button).
  - **Select Folder...** — native folder picker; choosing a folder starts the scan immediately.
  - **Select Multiple...** — pick several folders at once; they scan immediately and combine under a synthetic root.
  - **MFT file...** — open a raw `$MFT` dump or an NTFS volume image offline.
  - **CSV file...** — load a previous Saffron CSV export and browse it like a live scan.
- **Fast scanning engine** — Windows raw NTFS MFT scanning for whole drive roots with automatic fallback to a Win32 directory walk; Linux parallel `getdents64` + `statx` walker; portable fallback walker for other platforms. All scanned in-process with progress and cancellation.
- **Windows: automatic elevation** — Saffron always tries to elevate via the UAC prompt on launch (`ShellExecuteW("runas")`, preserving arguments). If UAC is granted the elevated instance takes over; if declined or unavailable, Saffron keeps running unelevated and falls back to directory walking. Headless/tooling runs never prompt.
- **No console window on Windows** — the Windows app is built as a GUI-subsystem executable (the optional `saffron-engine` CLI remains console-based).
- **Dense virtualized tree** — sortable columns (`Name`, `% of Parent`, `Size`, `Allocated`, `Items`, `Files`, `Folders`, `Modified`, `Attr`), folder/file/drive icons, tree guide lines, expander boxes and `% of Parent` meter bars. Every child row is available (no 5000-row cap); only the visible rows are mounted.
- **Flat File View** — switch between **Tree View** and **File View** above the table. File View lists every file in the scan (collected on a worker thread), sortable by `Name`, `Size`, `Allocated` or `Modified`, with columns for name, folder path, extension, size, allocated, `% of Scan`, modified time and attributes. Type in the search box to filter files by name or folder path; click a row to highlight it, double-click or press Enter to reveal it in the Tree View, or right-click/Delete to act on it. Arrow keys move through the filtered list; Left/Backspace returns to the Tree View.
- **Loose-files groups** — each expanded folder with direct files shows an expandable `[N Files in <path>]` group first, before subfolders. The group row's Size, Allocated, Items, Files and Folders columns total only the direct loose files (never subfolders); expand it to see each file with its icon, sizes, `% of Parent`, and modified time.
- **Explorer-like interaction with expand/collapse animation** — single click highlights only; double-click, the expander box, Enter, or **Right arrow** expands/enters rows with a fade/slide transition; collapsing fades rows out while following rows glide into place. **Left arrow** collapses the highlighted expanded folder or files group first, then highlights the parent, then collapses that, and so on; **Backspace** jumps up to the parent folder.
- **Hidden files and folders** — Unix dot-files/dot-folders are included in scans and Windows uses the real Hidden attribute; hidden rows stay visible with dimmed icon/name and `H` in `Attr`.
- **Full-width cached treemap** — squarified layout for the whole scan with hover/selection overlays over a cached base, labels, icons in the tooltip, depth controls (`1 2 3 4 all`) and Logical/Allocated basis. Spans the full window width below both the tree and the extensions panel.
- **Resizable panels** — drag the vertical splitter to resize the extensions panel and the horizontal splitter to resize tree vs. map height.
- **Extensions panel** — per-folder breakdown by extension with file-type icons, percentage, logical/allocated size and file counts, cached per folder and computed on a worker thread.
- **Search** — debounced full-scan case-insensitive search (press `/`) with results list showing name, path and size; click to reveal in the tree.
- **Properties** — in-app properties dialog with name, full path, type, logical/allocated size, contents counts, modified time and attributes.
- **Delete with confirmation (Delete / Shift+Delete)** — **Delete** asks to move the highlighted file/folder to the Recycle Bin (Windows) or Trash (Linux/BSD freedesktop trash, macOS), citing the full path; **Shift+Delete** asks to delete permanently with a "cannot be undone" warning. Cancel/Escape does nothing. Symlinks are moved/deleted as links; the scan root cannot be deleted.
- **Context menu** — right-click a tree row or treemap tile for Open / Open in File Explorer, Open file location, Copy path, Copy name, Properties, and Delete.
- **CSV export** — export the current scan tree to a CSV file (RFC 4180, full paths and sizes) from the header toolbar.
- **Check for Updates** — the **Updates** button in the header (available on the start screen and results) opens a dialog that asks the public GitHub Releases API for the latest stable release, reports whether **Saffron v1.0.0** is up to date, and gives a one-click **Open Release Page** button when a newer version exists. Version-check failures and rate limits are shown with Retry and Releases Page actions. The check runs on a worker thread and never blocks scanning. You can also run `saffron --check-updates` (prints the result) or `saffron --version`.
- **Search, copy and navigation** — clipboard copy for paths/names with a footer notice; breadcrumb navigation; keyboard navigation.
- **Brand** — warm ivory folder + amber treemap mark on a charcoal tile; the brand kit (SVG, PNG sizes, Windows ICO, logo/wordmark, palette) lives in [`branding/`](branding/).

## Download

**Saffron v1.0.0** is the current release. Prebuilt x86-64 binaries are published on the [Releases page](https://github.com/Creative-Geek/saffron/releases/latest):

- Windows: `saffron-windows-x86_64.exe` (app), `saffron-engine-windows-x86_64.exe` (optional CLI)
- Linux: `saffron-linux-x86_64` (app), `saffron-engine-linux-x86_64` (optional CLI)

Saffron also has a built-in **Updates** button (header) and `--check-updates` / `--version` command-line helpers.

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

# Optional UI scan-engine CLI
cargo run --release -p saffron-engine -- scan /path/to/scan
cargo run --release -p saffron-engine -- mft /path/to/MFT-or-NTFS-image.img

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

Scenes include `start`, `start-picker`, `folder`, `file`, `file-view`, `files`, `hover`, `search`, `scanning`, `types-hidden`, `context`, `properties`, `delete`, `updates`, `update-available`, `root`.

## How it works

- `app/` — Saffron's Rune desktop UI (start screen, virtualized tree, Flat File View, cached treemap, extensions, search, properties, dialogs, Check for Updates, Windows elevation).
- `crates/engine/` — `saffron-engine`: UI-agnostic Rust scan engine (arena tree, Linux/portable walkers, raw NTFS MFT + image reader, hardlink/sparse/compressed accounting, queries, search, extensions, treemap layout/rasterizer, CSV import/export) and CLI.

Scanning and analysis are fully local/in-process. Saffron does not phone home or upload file data. The only network request is **Check for Updates**, which contacts the public GitHub Releases API only when you click **Updates** or run `saffron --check-updates`.

## Platform notes

- **Windows x86-64:** supports raw NTFS MFT scanning for drive roots, UAC auto-elevation with walker fallback, Recycle Bin moves. Uses Rune's CPU painter by default to avoid a direct-DX12 rendering issue in the pinned Rune revision; set `RUNE_CPU_FIRST=auto` to test GPU rendering.
- **Linux x86-64:** fast low-level parallel walker, freedesktop Trash, XDG portal native dialogs. Linux "Open file location" opens the containing folder.
- **macOS:** not yet built/packaged; the engine and UI have portable paths, and a native `.icns` and signing/notarization are still to do.

## License

MIT — see [LICENSE](LICENSE). Third-party notices for adapted engine code are in [`crates/engine/THIRD_PARTY_NOTICES.md`](crates/engine/THIRD_PARTY_NOTICES.md).
