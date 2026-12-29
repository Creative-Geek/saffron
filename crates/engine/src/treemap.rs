//! Squarified treemap layout (Bruls, Huizing & van Wijk 2000).
//!
//! Adapted from `treemap-cli` (MIT, see `THIRD_PARTY_NOTICES.md`).

use std::collections::HashMap;

use crate::tree::Tree;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Tile {
    pub node: u32,
    /// Parent node index in the tree (the laid-out root for depth-0 tiles, or the parent folder).
    pub parent: u32,
    /// 0 for the root's children, 1 for their children, and so on.
    pub depth: u32,
    pub rect: Rect,
    /// Height of the folder header band in layout units (0 for non-folders or small tiles).
    pub header: f64,
    /// Whether this folder tile is subdivided into its children.
    pub subdivided: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct LayoutOptions {
    /// Lay out by allocated bytes instead of logical size.
    pub allocated: bool,
    /// Maximum depth below the root to subdivide: `None` = unlimited, `Some(0)` = only the
    /// root's children (the reference's depth 1 view).
    pub max_depth: Option<u32>,
    /// Tiles smaller than this in either dimension (in layout units, usually points or pixels)
    /// are not emitted or subdivided.
    pub min_size: f64,
    /// Inset applied to a directory's rectangle before laying out its children
    /// (in addition to any folder header band).
    pub padding: f64,
    /// Hard cap on emitted tiles (200,000 matches the UI's reference cap).
    pub cap: usize,
}

/// Folder header band height (layout units, usually points) when the tile is big enough.
pub const HEADER_H: f64 = 14.0;

impl Default for LayoutOptions {
    fn default() -> Self {
        LayoutOptions {
            allocated: false,
            max_depth: None,
            min_size: 0.6,
            padding: 0.0,
            cap: 200_000,
        }
    }
}

/// Split `rect` among `values` (positive weights), preserving order.
pub fn squarify(values: &[f64], rect: Rect) -> Vec<Rect> {
    let total: f64 = values.iter().sum();
    let mut out = Vec::with_capacity(values.len());
    if total <= 0.0 || rect.w <= 0.0 || rect.h <= 0.0 {
        return vec![
            Rect {
                w: 0.0,
                h: 0.0,
                ..rect
            };
            values.len()
        ];
    }
    let scale = rect.w * rect.h / total;
    let areas: Vec<f64> = values.iter().map(|v| v * scale).collect();
    let mut rect = rect;
    let mut i = 0;
    while i < areas.len() {
        let short = rect.w.min(rect.h);
        let mut end = i + 1;
        let mut sum = areas[i];
        let mut best = worst(&areas[i..end], sum, short);
        while end < areas.len() {
            let s = sum + areas[end];
            let w = worst(&areas[i..=end], s, short);
            if w > best {
                break;
            }
            best = w;
            sum = s;
            end += 1;
        }
        let last = end == areas.len();
        if rect.w >= rect.h {
            let col = if last { rect.w } else { sum / rect.h };
            let mut y = rect.y;
            for &a in &areas[i..end] {
                let h = if sum > 0.0 { rect.h * a / sum } else { 0.0 };
                out.push(Rect {
                    x: rect.x,
                    y,
                    w: col,
                    h,
                });
                y += h;
            }
            rect.x += col;
            rect.w = (rect.w - col).max(0.0);
        } else {
            let row = if last { rect.h } else { sum / rect.w };
            let mut x = rect.x;
            for &a in &areas[i..end] {
                let w = if sum > 0.0 { rect.w * a / sum } else { 0.0 };
                out.push(Rect {
                    x,
                    y: rect.y,
                    w,
                    h: row,
                });
                x += w;
            }
            rect.y += row;
            rect.h = (rect.h - row).max(0.0);
        }
        i = end;
    }
    out
}

fn worst(row: &[f64], sum: f64, short: f64) -> f64 {
    let (mut lo, mut hi) = (f64::INFINITY, 0.0f64);
    for &a in row {
        lo = lo.min(a);
        hi = hi.max(a);
    }
    let s2 = short * short;
    let sum2 = sum * sum;
    (s2 * hi / sum2).max(sum2 / (s2 * lo))
}

/// Lay out the subtree at `root` into a `width` × `height` canvas.
/// Tiles are returned in paint order (parents before children).
pub fn layout(tree: &Tree, root: u32, width: f64, height: f64, opts: &LayoutOptions) -> Vec<Tile> {
    layout_with(tree, root, width, height, opts, &HashMap::new())
}

/// Like [`layout`], with extra (size, allocated) bytes for some folders. Used to keep the place
/// of entries that no longer count towards the folder totals.
pub fn layout_with(
    tree: &Tree,
    root: u32,
    width: f64,
    height: f64,
    opts: &LayoutOptions,
    extra: &HashMap<u32, (u64, u64)>,
) -> Vec<Tile> {
    let mut tiles = Vec::new();
    if width <= 0.0 || height <= 0.0 {
        return tiles;
    }
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: width,
        h: height,
    };
    let weight = |node: u32| {
        let n = tree.node(node);
        let more = extra.get(&node).copied().unwrap_or_default();
        (if opts.allocated {
            n.allocated + more.1
        } else {
            n.size + more.0
        }) as f64
    };
    subdivide(tree, &weight, root, 0, rect, opts, &mut tiles);
    tiles
}

fn subdivide(
    tree: &Tree,
    weight: &impl Fn(u32) -> f64,
    node: u32,
    depth: u32,
    rect: Rect,
    opts: &LayoutOptions,
    out: &mut Vec<Tile>,
) {
    if out.len() >= opts.cap || rect.w < 2.0 || rect.h < 2.0 {
        return;
    }
    let mut kids: Vec<u32> = tree.children(node).filter(|&c| weight(c) > 0.0).collect();
    if kids.is_empty() {
        return;
    }
    kids.sort_unstable_by(|&a, &b| {
        weight(b)
            .total_cmp(&weight(a))
            .then_with(|| tree.node(a).name.cmp(&tree.node(b).name))
            .then_with(|| a.cmp(&b))
    });
    let weights: Vec<f64> = kids.iter().map(|&c| weight(c)).collect();
    let rects = squarify(&weights, rect);
    for (kid, r) in kids.into_iter().zip(rects) {
        if out.len() >= opts.cap {
            return;
        }
        if r.w < opts.min_size || r.h < opts.min_size {
            continue;
        }
        let n = tree.node(kid);
        let header = if n.is_dir && r.h > 24.0 && r.w > 76.0 {
            HEADER_H
        } else {
            0.0
        };
        let can_sub =
            n.is_dir && opts.max_depth.is_none_or(|m| depth < m) && r.w > 5.0 && r.h > 5.0;
        out.push(Tile {
            node: kid,
            parent: node,
            depth,
            rect: r,
            header,
            subdivided: can_sub,
        });
        if can_sub {
            let p = opts.padding;
            let inner = Rect {
                x: r.x + p,
                y: r.y + header + p,
                w: (r.w - 2.0 * p).max(1.0),
                h: (r.h - header - 2.0 * p).max(1.0),
            };
            if inner.w >= opts.min_size && inner.h >= opts.min_size {
                subdivide(tree, weight, kid, depth + 1, inner, opts, out);
            }
        }
    }
}

/// Topmost (deepest, last-painted) tile containing the point, if any.
pub fn hit_test(tiles: &[Tile], x: f32, y: f32) -> Option<usize> {
    let (x, y) = (x as f64, y as f64);
    tiles.iter().enumerate().rev().find_map(|(i, t)| {
        let r = t.rect;
        (x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h).then_some(i)
    })
}

/// Deterministic hue (0..360) for an extension or folder name, shared by the rasterizer and
/// the UI (extension swatches, treemap labels).
pub fn hue_for(s: &str) -> f32 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    (h % 360) as f32
}

fn extension_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => &name[dot + 1..],
        _ => "",
    }
}

/// Curated folder hues: warm earth/forest/plum tones instead of full-circle random hues, so the
/// map doesn't drown in random cyan/blue folder blocks.
const FOLDER_HUES: [f32; 8] = [46.0, 78.0, 98.0, 26.0, 338.0, 8.0, 142.0, 268.0];
/// Outline of deleted entries. No file colour comes near it.
const DELETED_RGB: [u8; 4] = [255, 52, 44, 255];
const DELETED_LINE: f64 = 3.0;

/// Curated file-type hues: distinct, saturated everyday colors cycling by extension.
const FILE_HUES: [f32; 12] = [
    306.0, 26.0, 44.0, 72.0, 104.0, 142.0, 168.0, 196.0, 222.0, 250.0, 286.0, 326.0,
];

/// Fill colour for a tile: folders are dark desaturated tiles tinted from a curated warm/earth
/// palette by name, files are colored from a curated palette by extension.
pub fn tile_rgb(tree: &Tree, tile: &Tile) -> [u8; 3] {
    let n = tree.node(tile.node);
    if n.is_dir {
        let idx = (hue_for(&n.name) as usize) % FOLDER_HUES.len();
        let h = FOLDER_HUES[idx];
        let (s, l) = if tile.subdivided {
            (22.0, 27.0)
        } else {
            (36.0, 37.0)
        };
        hsl_to_rgb(h, s, l)
    } else {
        file_rgb(extension_of(&n.name))
    }
}

/// Fill colour for files with this extension (empty for none).
pub fn file_rgb(ext: &str) -> [u8; 3] {
    let idx = if ext.is_empty() {
        10usize
    } else {
        (hue_for(ext) as usize) % FILE_HUES.len()
    };
    hsl_to_rgb(FILE_HUES[idx], 60.0, 47.0)
}

/// HSL (hue degrees, saturation/lightness percent) to sRGB bytes.
pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let h = h.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 100.0) / 100.0;
    let l = l.clamp(0.0, 100.0) / 100.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h * 6.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h * 6.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// A painted base image of the tile layout (straight-alpha sRGB RGBA, rows top first).
pub struct Raster {
    pub width_px: u32,
    pub height_px: u32,
    pub rgba: Vec<u8>,
}

/// Paint the tile layout once into an RGBA buffer at `scale` device pixels per layout unit.
/// Folders get a darker header band; tiles get the reference's small inter-tile gap.
pub fn rasterize(tree: &Tree, tiles: &[Tile], w_pt: f64, h_pt: f64, scale: f32) -> Raster {
    rasterize_marked(tree, tiles, w_pt, h_pt, scale, &|_| false)
}

/// Like [`rasterize`], but tiles whose node index satisfies `marked` are darkened and
/// outlined in red (used to mark deleted entries on the map without rescanning). Descendant tiles are expected to be
/// marked by the caller as well when a deleted folder is involved.
pub fn rasterize_marked(
    tree: &Tree,
    tiles: &[Tile],
    w_pt: f64,
    h_pt: f64,
    scale: f32,
    marked: &dyn Fn(u32) -> bool,
) -> Raster {
    let pw = ((w_pt * scale as f64).round() as u32).max(1);
    let ph = ((h_pt * scale as f64).round() as u32).max(1);
    let mut rgba = vec![0u8; pw as usize * ph as usize * 4];
    for px in rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[16, 16, 18, 255]); // neutral canvas background #101012
    }
    for tile in tiles {
        let r = tile.rect;
        let ew = (r.w - 0.8).max(0.7);
        let eh = (r.h - 0.8).max(0.7);
        let x0 = (r.x * scale as f64).floor() as i64;
        let y0 = (r.y * scale as f64).floor() as i64;
        let x1 = ((r.x + ew) * scale as f64).ceil() as i64;
        let y1 = ((r.y + eh) * scale as f64).ceil() as i64;
        let x0 = x0.clamp(0, pw as i64) as u32;
        let y0 = y0.clamp(0, ph as i64) as u32;
        let x1 = x1.clamp(0, pw as i64) as u32;
        let y1 = y1.clamp(0, ph as i64) as u32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let mut color = tile_rgb(tree, tile);
        if marked(tile.node) {
            color = color.map(|c| (f32::from(c) * 0.4) as u8);
        }
        let [r8, g8, b8] = color;
        fill_rect(&mut rgba, pw, x0, y0, x1, y1, [r8, g8, b8, 255]);
    }
    // Folder header bands: blend rgba(8,10,14,0.34) over the painted tiles.
    for tile in tiles {
        if tile.header <= 0.0 {
            continue;
        }
        let r = tile.rect;
        let ew = (r.w - 0.7).max(1.0);
        let x0 = (r.x * scale as f64).floor() as i64;
        let y0 = (r.y * scale as f64).floor() as i64;
        let x1 = ((r.x + ew) * scale as f64).ceil() as i64;
        let y1 = ((r.y + tile.header) * scale as f64).ceil() as i64;
        let x0 = x0.clamp(0, pw as i64) as u32;
        let y0 = y0.clamp(0, ph as i64) as u32;
        let x1 = x1.clamp(0, pw as i64) as u32;
        let y1 = y1.clamp(0, ph as i64) as u32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        blend_rect(&mut rgba, pw, x0, y0, x1, y1, [8, 10, 14], 0.34);
    }
    // One line around each deleted entry, not around everything that was in it.
    for tile in tiles {
        if !marked(tile.node) || marked(tile.parent) {
            continue;
        }
        let r = tile.rect;
        let px = |v: f64, max: u32| (v * scale as f64).round().clamp(0.0, f64::from(max)) as u32;
        let (x0, x1) = (px(r.x, pw), px(r.x + r.w - 0.8, pw));
        let (y0, y1) = (px(r.y, ph), px(r.y + r.h - 0.8, ph));
        let line = (DELETED_LINE.min(r.w / 3.0).min(r.h / 3.0) * scale as f64).ceil() as u32;
        let (x1, y1) = (x1.max((x0 + 1).min(pw)), y1.max((y0 + 1).min(ph)));
        let (left, right) = ((x0 + line).min(x1), x1.saturating_sub(line).max(x0));
        let (top, bottom) = ((y0 + line).min(y1), y1.saturating_sub(line).max(y0));
        for (x0, y0, x1, y1) in [
            (x0, y0, x1, top),
            (x0, bottom, x1, y1),
            (x0, y0, left, y1),
            (right, y0, x1, y1),
        ] {
            fill_rect(&mut rgba, pw, x0, y0, x1, y1, DELETED_RGB);
        }
    }
    Raster {
        width_px: pw,
        height_px: ph,
        rgba,
    }
}

fn fill_rect(buf: &mut [u8], stride_w: u32, x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 4]) {
    let row_bytes = stride_w as usize * 4;
    for y in y0..y1 {
        let start = y as usize * row_bytes + x0 as usize * 4;
        let end = y as usize * row_bytes + x1 as usize * 4;
        for px in buf[start..end].chunks_exact_mut(4) {
            px.copy_from_slice(&c);
        }
    }
}

fn blend_rect(
    buf: &mut [u8],
    stride_w: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    c: [u8; 3],
    alpha: f32,
) {
    let row_bytes = stride_w as usize * 4;
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    for y in y0..y1 {
        let start = y as usize * row_bytes + x0 as usize * 4;
        let end = y as usize * row_bytes + x1 as usize * 4;
        for px in buf[start..end].chunks_exact_mut(4) {
            for k in 0..3 {
                px[k] = (c[k] as f32 * a + px[k] as f32 * inv).round() as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Node;

    fn tiny_tree() -> Tree {
        let mut t = Tree::with_root("/");
        let d = t.push(0, Node::new("d", true));
        for (i, s) in [50u64, 30, 20].iter().enumerate() {
            let mut f = Node::new(format!("f{i}"), false);
            f.size = *s;
            f.allocated = *s * 2;
            t.push(d, f);
        }
        let mut g = Node::new("g", false);
        g.size = 100;
        g.allocated = 10;
        t.push(0, g);
        t.compute_totals();
        t
    }

    #[test]
    fn squarify_conserves_area_and_stays_inside() {
        let vals = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0];
        let r = Rect {
            x: 0.0,
            y: 0.0,
            w: 6.0,
            h: 4.0,
        };
        let tiles = squarify(&vals, r);
        let total: f64 = tiles.iter().map(|t| t.w * t.h).sum();
        assert!((total - 24.0).abs() < 1e-9);
        for (t, v) in tiles.iter().zip(vals) {
            assert!((t.w * t.h - v).abs() < 1e-9);
            assert!(
                t.x >= -1e-9 && t.y >= 0.0 && t.x + t.w <= 6.0 + 1e-9 && t.y + t.h <= 4.0 + 1e-9
            );
        }
    }

    #[test]
    fn layout_nests_children_and_respects_depth_and_allocated() {
        let t = tiny_tree();
        let tiles = layout(&t, 0, 200.0, 100.0, &LayoutOptions::default());
        assert_eq!(tiles.len(), 5);
        let d = tiles
            .iter()
            .find(|x| t.node(x.node).name.as_ref() == "d")
            .unwrap();
        assert_eq!(d.depth, 0);
        assert_eq!(d.parent, 0);
        assert!((d.rect.w * d.rect.h - 10_000.0).abs() < 1e-6);
        for tile in tiles.iter().filter(|x| x.depth == 1) {
            let (r, p) = (tile.rect, d.rect);
            assert!(r.x >= p.x - 1e-9 && r.y >= p.y - 1e-9);
            assert!(r.x + r.w <= p.x + p.w + 1e-9 && r.y + r.h <= p.y + p.h + 1e-9);
        }
        // Only root children.
        let shallow = layout(
            &t,
            0,
            200.0,
            100.0,
            &LayoutOptions {
                max_depth: Some(0),
                ..Default::default()
            },
        );
        assert_eq!(shallow.len(), 2);
        assert!(shallow.iter().all(|x| x.depth == 0));
        // Allocated basis makes g (10 allocated) much smaller than d (200 allocated).
        let alloc = layout(
            &t,
            0,
            200.0,
            100.0,
            &LayoutOptions {
                allocated: true,
                ..Default::default()
            },
        );
        let g = alloc
            .iter()
            .find(|x| t.node(x.node).name.as_ref() == "g")
            .unwrap();
        let expected = 200.0 * 100.0 * 10.0 / 210.0;
        assert!((g.rect.w * g.rect.h - expected).abs() < 1e-6);
        // Cap.
        let capped = layout(
            &t,
            0,
            200.0,
            100.0,
            &LayoutOptions {
                cap: 2,
                ..Default::default()
            },
        );
        assert_eq!(capped.len(), 2);
        // Folder header: d (100x100) gets a 14 pt band; children sit below it.
        assert!(d.header > 0.0 && d.subdivided);
        for tile in tiles.iter().filter(|x| x.depth == 1) {
            assert!(tile.rect.y >= d.rect.y + d.header - 1e-9);
        }
    }

    #[test]
    fn rasterize_paints_tiles_and_bands() {
        let t = tiny_tree();
        let tiles = layout(
            &t,
            0,
            200.0,
            100.0,
            &LayoutOptions {
                padding: 1.5,
                ..Default::default()
            },
        );
        let r = rasterize(&t, &tiles, 200.0, 100.0, 2.0);
        assert_eq!((r.width_px, r.height_px), (400, 200));
        assert_eq!(r.rgba.len(), 400 * 200 * 4);
        let bg = &r.rgba[0..4];
        assert!(r.rgba.chunks_exact(4).any(|px| px != bg));
        // The d header band darkens pixels near the tile's top-left inside the header.
        let d = tiles
            .iter()
            .find(|x| t.node(x.node).name.as_ref() == "d")
            .unwrap();
        let px = ((d.rect.y + 3.0) * 2.0) as usize * 400 + ((d.rect.x + 3.0) * 2.0) as usize;
        let banded = &r.rgba[px * 4..px * 4 + 3];
        let plain = tile_rgb(&t, &Tile { header: 0.0, ..*d });
        assert!(banded[0] < plain[0] || banded[1] < plain[1]);
    }

    #[test]
    fn rasterize_marked_outlines_marked_tile() {
        let t = tiny_tree();
        let tiles = layout(&t, 0, 120.0, 80.0, &LayoutOptions::default());
        let leaf = tiles
            .iter()
            .find(|tile| !tile.subdivided && tile.rect.w > 8.0 && tile.rect.h > 8.0)
            .expect("a leaf tile");
        let node = leaf.node;
        let normal = rasterize(&t, &tiles, 120.0, 80.0, 1.0);
        let marked = rasterize_marked(&t, &tiles, 120.0, 80.0, 1.0, &|n| n == node);
        let x = (leaf.rect.x + leaf.rect.w * 0.5) as usize;
        let y = (leaf.rect.y + leaf.rect.h * 0.5) as usize;
        let at = (y * normal.width_px as usize + x) * 4;
        let normal_px = &normal.rgba[at..at + 4];
        let marked_px = &marked.rgba[at..at + 4];
        assert!(marked_px[0] <= normal_px[0] / 2, "darkened: {marked_px:?}");
        let edge = (y * normal.width_px as usize + leaf.rect.x.round() as usize + 1) * 4;
        assert_eq!(marked.rgba[edge..edge + 4], DELETED_RGB);
        for ext in [
            "", "txt", "exe", "dll", "zip", "rs", "py", "mp4", "json", "log",
        ] {
            let [r, g, b] = file_rgb(ext);
            assert!(r < 150 || g > 70 || b > 70, "{ext} looks deleted");
        }
        assert_eq!(normal.rgba.len(), marked.rgba.len());
    }
    #[test]
    fn hit_test_picks_deepest_tile() {
        let t = tiny_tree();
        let tiles = layout(&t, 0, 200.0, 100.0, &LayoutOptions::default());
        let f = tiles
            .iter()
            .enumerate()
            .find(|(_, x)| matches!(t.node(x.node).name.as_ref(), "f0" | "f1" | "f2"))
            .unwrap();
        let r = f.1.rect;
        let hit = hit_test(&tiles, (r.x + r.w / 2.0) as f32, (r.y + r.h / 2.0) as f32).unwrap();
        assert_eq!(hit, f.0);
    }
}
