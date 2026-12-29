//! Choosing the files of a run from a finished scan.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::CancelToken;
use crate::tree::{NONE, Tree};

/// Smaller files cannot shrink: they already fit in one cluster.
const MIN_SIZE: u64 = 4096;

/// File types that are compressed already. From Compactor's defaults plus a few common ones.
pub const DEFAULT_EXCLUDES: &str = "*.7z, *.aac, *.avi, *.avif, *.ba, *.bik, *.bk2, *.bnk, \
*.br, *.bz2, *.cab, *.dl_, *.docx, *.flac, *.flv, *.gif, *.gz, *.heic, *.jpeg, *.jpg, *.jxl, \
*.log, *.lz4, *.lzma, *.lzx, *.m2v, *.m4v, *.m4a, *.mkv, *.mov, *.mp2, *.mp3, *.mp4, *.mpeg, \
*.mpg, *.ogg, *.onepkg, *.opus, *.pc_binkvid, *.png, *.pptx, *.rar, *.upk, *.vob, *.vssx, \
*.vstx, *.wem, *.webm, *.webp, *.wma, *.wmf, *.wmv, *.xap, *.xnb, *.xlsx, *.xz, *.zip, *.zst, \
*.zstd";

/// Name patterns to leave alone, matched without regard to case. `*.ext` covers a file type;
/// anything else is matched against the full path and can also name whole folders.
#[derive(Debug, Clone, Default)]
pub struct Excludes {
    extensions: HashSet<String>,
    paths: GlobSet,
}

impl Excludes {
    /// Parse patterns separated by commas or new lines.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut extensions = HashSet::new();
        let mut paths = GlobSetBuilder::new();
        for pattern in text.split([',', '\n']).map(str::trim) {
            if pattern.is_empty() {
                continue;
            }
            if let Some(ext) = pattern.strip_prefix("*.")
                && !ext.contains(['*', '?', '[', ']', '{', '}', '/', '\\'])
            {
                extensions.insert(ext.to_lowercase());
                continue;
            }
            let mut add = |pattern: &str| -> Result<(), String> {
                paths.add(
                    GlobBuilder::new(pattern)
                        .case_insensitive(true)
                        .backslash_escape(false)
                        .build()
                        .map_err(|e| format!("\"{pattern}\": {}", e.kind()))?,
                );
                Ok(())
            };
            add(pattern)?;
            // A plain name such as `node_modules` means any file or folder called that.
            if !pattern.contains(['/', '\\']) {
                add(&format!("*{}{pattern}", std::path::MAIN_SEPARATOR))?;
            }
        }
        Ok(Excludes {
            extensions,
            paths: paths.build().map_err(|e| e.to_string())?,
        })
    }

    fn file_type(&self, name: &str) -> bool {
        // Compare every suffix so a pattern like `*.tar.gz` works too.
        !self.extensions.is_empty()
            && name
                .char_indices()
                .filter(|(_, c)| *c == '.')
                .any(|(i, _)| self.extensions.contains(&*name[i + 1..].to_lowercase()))
    }

    fn path(&self, path: &Path) -> bool {
        !self.paths.is_empty() && self.paths.is_match(path)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PlanOptions {
    pub excludes: Excludes,
    /// Also touch games that appear to use DirectStorage.
    pub include_direct_storage: bool,
    /// Uncompressing: take every file, whatever its type or folder.
    pub everything: bool,
}

#[derive(Debug)]
struct Dir {
    parent: u32,
    /// The full path for a root, otherwise the folder's name.
    name: Box<str>,
    /// The folder itself was selected, not just a file in it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    whole: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PlanFile {
    pub node: u32,
    dir: u32,
    name: u64,
    name_len: u32,
    pub size: u64,
    /// Looked compressed already in the scan.
    pub done: bool,
}

/// The files of one run. Holds its own compact copy of the names, so a scan can be replaced or
/// updated while a long run is still going.
#[derive(Debug, Default)]
pub struct Plan {
    pub(super) roots: Vec<PathBuf>,
    dirs: Vec<Dir>,
    names: String,
    pub(super) files: Vec<PlanFile>,
    /// Logical size of all planned files.
    pub bytes: u64,
    /// Files left out because of the exclusions, and their logical size.
    pub excluded: (u64, u64),
    /// Files too small to shrink.
    pub small: u64,
    /// Files that already looked compressed in the scan, and what they save. Compressing leaves
    /// them out.
    pub already: (u64, u64),
    /// Folders of games that appear to use DirectStorage.
    pub direct_storage: Vec<String>,
    /// Windows' own folders were left out.
    pub system_folders: bool,
}

impl Plan {
    pub fn file_count(&self) -> u64 {
        self.files.len() as u64
    }

    fn dir_path(&self, dir: u32) -> PathBuf {
        let mut chain = Vec::new();
        let mut cur = dir;
        while cur != NONE {
            let d = &self.dirs[cur as usize];
            chain.push(&*d.name);
            cur = d.parent;
        }
        chain.iter().rev().collect()
    }

    /// The selected folders and everything below them, parents first.
    #[cfg(target_os = "linux")]
    pub(super) fn folders(&self) -> impl Iterator<Item = PathBuf> + '_ {
        (0..self.dirs.len() as u32)
            .filter(|&d| self.dirs[d as usize].whole)
            .map(|d| self.dir_path(d))
    }

    pub(super) fn path(&self, file: &PlanFile, cache: &mut DirPath) -> PathBuf {
        if cache.0.as_ref().is_none_or(|(dir, _)| *dir != file.dir) {
            cache.0 = Some((file.dir, self.dir_path(file.dir)));
        }
        let name = &self.names[file.name as usize..][..file.name_len as usize];
        match &cache.0 {
            Some((_, dir)) => dir.join(name),
            None => PathBuf::from(name),
        }
    }

    #[cfg(test)]
    pub(super) fn paths(&self) -> Vec<PathBuf> {
        let mut dir = DirPath::default();
        self.files.iter().map(|f| self.path(f, &mut dir)).collect()
    }
}

/// The last folder path built, since files come grouped by folder.
#[derive(Default)]
pub(super) struct DirPath(Option<(u32, PathBuf)>);

/// Collect the files below `nodes`, which must not contain each other. `None` when cancelled.
pub fn plan(tree: &Tree, nodes: &[u32], opts: &PlanOptions, cancel: &CancelToken) -> Option<Plan> {
    let mut out = Plan::default();
    let mut protected = HashSet::new();
    if !opts.everything {
        // Many selected files of one game need only one look at it.
        let starts: HashSet<u32> = nodes.iter().map(|&n| search_start(tree, n)).collect();
        for start in starts {
            if cancel.is_cancelled() {
                return None;
            }
            for game in direct_storage_games(tree, start) {
                if protected.insert(game) {
                    out.direct_storage.push(tree.path(game));
                }
            }
        }
        out.direct_storage.sort();
        if opts.include_direct_storage {
            protected.clear();
        }
    }
    for &node in nodes {
        let path = PathBuf::from(tree.path(node));
        out.roots.push(path.clone());
        let inside_game = |mut n: u32| {
            while n != NONE {
                if protected.contains(&n) {
                    return true;
                }
                n = tree.node(n).parent;
            }
            false
        };
        if inside_game(node) {
            continue;
        }
        if cfg!(windows) && in_system_folder(&path.to_string_lossy()) {
            out.system_folders = true;
            continue;
        }
        if !tree.node(node).is_dir {
            let Some(parent) = path.parent() else {
                continue;
            };
            let dir = out.dirs.len() as u32;
            out.dirs.push(Dir {
                parent: NONE,
                name: parent.to_string_lossy().into(),
                whole: false,
            });
            add_file(&mut out, tree, node, dir, &path, opts);
            continue;
        }
        let mut stack = vec![(node, NONE, path)];
        while let Some((id, parent, path)) = stack.pop() {
            if cancel.is_cancelled() {
                return None;
            }
            if !opts.everything && opts.excludes.path(&path) {
                let n = tree.node(id);
                out.excluded.0 += n.files;
                out.excluded.1 += n.size;
                continue;
            }
            let dir = out.dirs.len() as u32;
            out.dirs.push(Dir {
                parent,
                name: if parent == NONE {
                    path.to_string_lossy().into()
                } else {
                    tree.node(id).name.clone()
                },
                whole: true,
            });
            for child in tree.children(id) {
                let n = tree.node(child);
                if n.is_removed() {
                    continue;
                }
                if !n.is_dir {
                    let path = if opts.excludes.paths.is_empty() {
                        PathBuf::new()
                    } else {
                        path.join(&*n.name)
                    };
                    add_file(&mut out, tree, child, dir, &path, opts);
                } else if !protected.contains(&child) {
                    let path = path.join(&*n.name);
                    if cfg!(windows) && in_system_folder(&path.to_string_lossy()) {
                        out.system_folders = true;
                    } else {
                        stack.push((child, dir, path));
                    }
                }
            }
        }
    }
    Some(out)
}

fn add_file(out: &mut Plan, tree: &Tree, node: u32, dir: u32, path: &Path, opts: &PlanOptions) {
    let n = tree.node(node);
    if n.size <= MIN_SIZE {
        out.small += 1;
        return;
    }
    if !opts.everything && (opts.excludes.file_type(&n.name) || opts.excludes.path(path)) {
        out.excluded.0 += 1;
        out.excluded.1 += n.size;
        return;
    }
    // Sparse, NTFS-compressed, encrypted and cloud-only files also take less space than their
    // size, but that has nothing to do with this kind of compression.
    const OTHER_KINDS: u32 = 0x200 | 0x800 | 0x1000 | 0x4000 | 0x4_0000 | 0x40_0000;
    if cfg!(windows) && n.attributes & OTHER_KINDS != 0 {
        if !opts.everything {
            out.excluded.0 += 1;
            out.excluded.1 += n.size;
        }
        return;
    }
    // Only Windows scans tell: btrfs reports the uncompressed size everywhere.
    let done = cfg!(windows) && n.allocated < n.size;
    if done {
        out.already.0 += 1;
        out.already.1 += n.size - n.allocated;
        if !opts.everything {
            return;
        }
    }
    out.files.push(PlanFile {
        node,
        dir,
        name: out.names.len() as u64,
        name_len: n.name.len() as u32,
        size: n.size,
        done,
    });
    out.names.push_str(&n.name);
    out.bytes += n.size;
}

/// `C:\Windows`, `C:\$Recycle.Bin` and similar folders in the root of a drive.
pub(super) fn in_system_folder(path: &str) -> bool {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut parts = path.split(['\\', '/']);
    if !parts.next().is_some_and(|drive| drive.ends_with(':')) {
        return false;
    }
    let Some(top) = parts.next() else {
        return false;
    };
    top.starts_with('$')
        || [
            "Windows",
            "Recovery",
            "System Volume Information",
            "Config.Msi",
        ]
        .iter()
        .any(|name| top.eq_ignore_ascii_case(name))
}

/// Where to look for the DirectStorage runtime: a selection inside a Steam game belongs to that
/// game even if the runtime is elsewhere in it.
fn search_start(tree: &Tree, node: u32) -> u32 {
    tree.ancestors(node)
        .into_iter()
        .find(|&a| is_library_game(tree, a))
        .unwrap_or(node)
}

/// Folders of games at or below `start` that ship the DirectStorage runtime. Compressing game
/// data may cost such games their fast loading path.
fn direct_storage_games(tree: &Tree, start: u32) -> Vec<u32> {
    let mut games = Vec::new();
    let mut stack = vec![start];
    while let Some(id) = stack.pop() {
        for child in tree.children(id) {
            let n = tree.node(child);
            if n.is_dir {
                stack.push(child);
            } else if n.name.eq_ignore_ascii_case("dstorage.dll")
                || n.name.eq_ignore_ascii_case("dstoragecore.dll")
            {
                let game = game_folder(tree, start, id);
                if !games.contains(&game) {
                    games.push(game);
                }
            }
        }
    }
    games
}

/// Whether this folder is a direct child of a store's library folder.
fn is_library_game(tree: &Tree, id: u32) -> bool {
    let parent = tree.node(id).parent;
    if parent == NONE {
        return false;
    }
    // The scan root's name is its full path.
    let is = |id: u32, name: &str| {
        id != NONE
            && tree
                .node(id)
                .name
                .rsplit(['\\', '/'])
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
    };
    let grandparent = tree.node(parent).parent;
    (is(parent, "common")
        && (is(grandparent, "steamapps")
            || tree
                .node(parent)
                .name
                .to_lowercase()
                .replace('\\', "/")
                .ends_with("steamapps/common")))
        || is(parent, "Epic Games")
        || is(parent, "XboxGames")
}

/// The game folder, at or below `top`, for a runtime found in `dir`.
fn game_folder(tree: &Tree, top: u32, dir: u32) -> u32 {
    let mut chain = vec![dir];
    let mut cur = dir;
    while cur != top {
        cur = tree.node(cur).parent;
        chain.push(cur);
    }
    if let Some(&game) = chain.iter().find(|&&id| is_library_game(tree, id)) {
        return game;
    }
    let unreal = [
        "DirectStorage",
        "Windows",
        "ThirdParty",
        "Binaries",
        "Engine",
    ];
    if chain.len() > unreal.len()
        && unreal
            .iter()
            .zip(&chain)
            .all(|(name, &id)| tree.node(id).name.eq_ignore_ascii_case(name))
    {
        return chain[unreal.len()];
    }
    // Otherwise the outermost folder with a program in it, but not a whole scanned drive.
    chain
        .iter()
        .rev()
        .copied()
        .filter(|&id| id != tree.root || chain.len() == 1)
        .find(|&id| {
            tree.children(id).any(|c| {
                let n = tree.node(c);
                !n.is_dir && n.name.to_ascii_lowercase().ends_with(".exe")
            })
        })
        .unwrap_or(dir)
}
