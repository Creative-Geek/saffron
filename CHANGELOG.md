# Changelog

## v2.2.0

**Saffron v2.2.0** scans network drives and adds an optional right-click entry to Explorer.

- **Network drives (Windows)** are in the drive list, also with administrator rights, where Windows hides them. If the server needs a password that Windows doesn't have, it asks when you press Scan. A server that is switched off doesn't hold up the window.
- **Deleting on a network drive** says up front that there is no Recycle Bin, and tells you before you confirm if you only have read access.
- **Scan with Saffron (Windows):** a right-click entry for folders and drives in Explorer. Turn it on in **Settings → General**. On Windows 11 it is under **Show more options**.
- **Greyed-out Compress** no longer closes the menu when clicked. Rest the pointer on it to see why it isn't available.
- **Fixed:** **Open file location** on something already deleted opened the Documents folder. It now opens the closest folder that still exists.
- **Fixed:** progress bars without a percentage jumped back to the start instead of moving through.

From v1.3.0 on, use **Updates → Update Now**. The Windows program is not Authenticode-signed, so SmartScreen may warn on first download. macOS is not packaged yet.

**Full changelog:** https://github.com/Creative-Geek/saffron/compare/v2.1.0...v2.2.0

## v2.1.0

**Saffron v2.1.0** runs several compress tasks at once and keeps sizes and free space up to date.

- **Free space stays current:** the drive bar now updates after scans and tasks, while a task runs, and when other programs change the drive. It used to keep the number from when you picked the drive.
- **Deleting updates the folders above:** sizes, file counts and the order of the list change right away.
- **Files deleted in other programs** are crossed out within a few seconds if they are in the list.
- **Deleted items on the map** are darkened with a red outline, and no file type is red any more.
- **Several compress tasks at once (Windows):** up to 5 on an SSD and 2 on a hard disk, both adjustable in **Settings → Compression**. Tasks share the processor, and small files compress faster.
- **Clearer results:** a compress task always says what it saved, or that nothing was, also when files were skipped. Read-only files are now counted.
- **Fixed:** **Cancel** did nothing visible while a whole drive was being scanned, because the rest of the drive's file table was still read first. It now works at once.

From v1.3.0 on, use **Updates → Update Now**. The Windows program is not Authenticode-signed, so SmartScreen may warn on first download. macOS is not packaged yet.

**Full changelog:** https://github.com/Creative-Geek/saffron/compare/v2.0.0...v2.1.0

## v2.0.0

**Saffron v2.0.0** compresses folders in place, runs long work in the background and has a much cleaner window.

- **Compress folders in place:** right-click a file, folder or selection and choose **Compress**. It starts at once, with no dialog. Files keep working as before and take less space, and **Uncompress** undoes it. It suits things that rarely change, such as package caches, tools and games.
  - **Windows (NTFS):** the same compression as `compact /exe`. LZX, which saves the most, is the default.
  - **Linux (btrfs):** ZSTD or LZO. Uncompressing needs Linux 6.17 or later. Other Linux file systems can't compress single files, so the entry is greyed out there.
  - Files that are in use, read-only, already compressed or that wouldn't shrink are left alone, as are Windows' own folders and games that use DirectStorage.
- **Tasks:** deleting and compressing now run in the background. The button in the lower right shows progress, with pause and stop. The result says what that run saved. Closing the window while a task runs asks first.
- **Cleaner window:** one toolbar replaces four rows of controls. The path is at the bottom, the file types panel shows the map's colours, and the **Items** column is gone because it only added up **Files** and **Folders**.
- **Settings:** startup update check (off by default), administrator rights, map and file types, map sizes and depth, sorting, compression method and what never to compress. The map's **Logical/Allocated** and depth buttons are now here too.
- **Moved:** CSV export is in the drive menu, and the update check is in **Settings → About**.
- **Right-click selects** the item under the pointer, as in Explorer.
- **Better permanent delete:** it carries on past files that can't be deleted and tells you which one failed, instead of stopping at the first.
- **Recycle Bin:** Windows now asks before permanently deleting something too big for the Recycle Bin. It used to happen silently.
- **Large scans stay responsive:** filtering and sorting the file list and drawing the map no longer freeze the window.
- **Fixed:** folder scans on Windows ignored the space saved by files compressed with `compact /exe`. Scans of whole drives were already right.

In v1.3.0 or v1.4.0, use **Updates → Update Now**. The Windows program is not Authenticode-signed, so SmartScreen may warn on first download. macOS is not packaged yet.

**Full changelog:** https://github.com/Creative-Geek/saffron/compare/v1.4.0...v2.0.0

## v1.4.0

**Saffron v1.4.0**

- **Treemap shows allocated size by default:** the map and its folder labels now start on the space files take on disk. The **Logical** button switches back.
- **Open with double-click or Enter:** a folder opens in your file manager and a file opens with its default app. To expand a folder, use the box beside it or the Right arrow. Scans imported from CSV or MFT files only show the location and never launch anything.
- **Cut and Copy:** right-click a file or folder, or a multi-selection, then paste it in your file manager.
- **Delete confirmation:** Enter confirms it, and long paths now wrap inside the dialog. A held or modified Enter does nothing.
- **Safer `[N Files]` rows:** their right-click menu no longer offers Delete, which acted on the whole containing folder.

In v1.3.0, use **Updates → Update Now**. The Windows program is not Authenticode-signed, so SmartScreen may warn on first download. macOS is not packaged yet.

**Full changelog:** https://github.com/Creative-Geek/saffron/compare/v1.3.0...v1.4.0

## v1.3.0

**Saffron v1.3.0**

- **In-app updates:** **Updates → Update Now** downloads the new version, checks its signature and SHA-256, replaces the program and restarts. If a patch fails or doesn't match, it falls back to the compressed full program.
- **Small downloads:** a patch from the version you have is used when available, otherwise the compressed full program is downloaded. Patches are typically only a few megabytes: the patch for this release was 3.7 MB on Windows and 5.1 MB on Linux, against 15.9 MB and 20.1 MB for the full compressed program. The dialog shows the download progress.
- **Signed updates only:** every update must be signed with Saffron's release key and match its checksum. Unsigned updates, tampered files, downgrades and unsupported systems are refused.
- **Headless update:** `saffron --update` checks, downloads and installs without opening the window. `saffron --check-updates` and `saffron --version` report without installing.
- **Collapse selection fix:** folding a folder while a single file inside it was highlighted now moves the highlight to that folder, so Delete no longer acts on a hidden file. Multi-selection still drops entries that go out of sight.

**Updating from v1.2.0 or older:** those versions don't have the updater yet. Download Saffron v1.3.0 below once by hand; future updates can then be installed from inside the app. In-app updates are available on x86_64 Windows and Linux. The Windows program is not Authenticode-signed, so SmartScreen may warn on first download. macOS is not packaged yet.

**Full changelog:** https://github.com/Creative-Geek/saffron/compare/v1.2.0...v1.3.0

## v1.2.0

**Saffron v1.2.0**

- **Multi-selection:** Ctrl+click adds or removes, Shift+click selects a range, Ctrl+Shift+click adds a range, Shift+Up/Down extends from the keyboard. Delete works on the whole selection after one confirmation.
- **Folder animation:** entries unfold downwards from their folder and fold back into it.
- **Finalizing scan:** a highlight now sweeps across the progress bar while the results are built.
- **Saffron CLI:** new `report` command showing what uses the space (folder breakdown, largest files, common cache/build folders, file types), with `--json`, `--save` snapshots and `--path` drill-down. `scan` and `mft` still work as names for it, with the new output. Unknown options are now rejected, and piping into `head` no longer crashes.

Unsigned binaries; Windows SmartScreen may warn. macOS is not packaged yet.

**Full changelog:** https://github.com/Creative-Geek/saffron/compare/v1.1.0...v1.2.0

## v1.1.0

**Saffron v1.1.0** — *See what's eating your disk.*

- **Delete without rescanning:** confirmed Delete / Shift+Delete / context-menu Delete marks the entry deleted in place. The row gets a strikethrough name and dimmed icon, and its treemap tiles turn red. A second Delete on an already-deleted entry is refused. Click **Scan** to refresh and rebuild totals.
- **Crash reports and logs:** crashes write a report with version, OS, time, thread, source location, message and backtrace, and show a Windows error dialog. `saffron.log` records startup, scans, deletes and update checks, and rotates at 2 MiB.
- **Smooth scan progress:** the scan overlay shows a live progress bar with bytes and percentage, updates file and folder counters while scanning, and switches to "Finalizing scan" while results are built.
- **File groups sort normally:** loose-files groups sort among sibling folders by the active column using direct-only totals instead of always staying on top.
- **Left arrow on files in groups:** Left highlights the group, then collapses it, then highlights the parent folder, then collapses that.
- **CLI naming:** the release console tools are `saffron-cli-linux-x86_64` and `saffron-cli-windows-x86_64.exe`.

**Full changelog:** https://github.com/Creative-Geek/saffron/compare/v1.0.0...v1.1.0

## v1.0.0

**Saffron v1.0.0** — *See what's eating your disk.*

- **Flat File View:** switch between **Tree View** and **File View** above the table. File View lists every file in the scan, sortable by Name, Size, Allocated or Modified, with Folder path, Extension, Size, Allocated, % of Scan, Modified and Attributes columns. Search filters by file name or folder path; double-click or Enter reveals the file in Tree View.
- **Check for Updates:** the **Updates** button checks GitHub Releases and reports when Saffron is up to date or offers the release page when a newer version exists. CLI helpers: `saffron --check-updates` and `saffron --version`.
- **Context-menu Delete targets the clicked entry:** right-clicking an entry and choosing Delete confirms deletion of that entry even when a different row is highlighted.
- **Version 1.0.0:** app and engine versions, Windows VERSIONINFO resource, header version label and refreshed README screenshots.

Unsigned binaries; Windows SmartScreen may warn. macOS is not packaged yet.
