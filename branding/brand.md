# Saffron — brand kit

## Name

**Recommended name:** **Saffron**

**Tagline:** **See what's eating your disk.**

**Descriptor (store listings, README, releases):** Fast disk usage explorer for Windows, Linux, and macOS.

Saffron is seven letters, two syllables, and spelled the way it sounds. The spice's golden threads tie directly to the amber accent, giving the product a warm, human name that does not sound like a system utility. An informal web check (2026-12-16) found no disk-usage analyzer or cleaner using the name.

### Candidates considered

| Candidate | Verdict | Rationale |
| --- | --- | --- |
| **Saffron** | **Recommended** | Short, warm, easy to say and type; golden spice connects to the amber palette; no disk-utility product found under the name. |
| **Cubby** | Runner-up | Friendly five-letter storage-compartment metaphor that maps neatly to folders and treemap tiles, but existing self-storage software and a discontinued cloud-storage product make it less ownable. |
| **Larder** | Runner-up | Distinctive pantry-storage metaphor and easy to spell, but several small pantry/meal-planning apps and a local-first developer tool already use it, so it needs a modifier or clearance. |

**Naming caveat:** web checks were informal, not legal clearance. Unrelated businesses (design/data studios, an enterprise systems firm, and a small app suite) also use "Saffron" in other fields. Run a formal trademark search in classes 9 and 42 before a public launch.

## Palette

| Token | Hex | Use |
| --- | --- | --- |
| Charcoal tile | `#1C1C1E` | Icon tile base and primary dark neutral (tile gradient `#2B2927` → `#1E1D1D` → `#151516`) |
| App chrome | `#262628` | App window surface and brand-card background |
| Treemap well | `#211E1A` | Dark window inside the folder |
| Folder ivory | `#FBF4E4` → `#EADFC6` | Folder silhouette gradient |
| Saffron amber | `#F0C04A` | Primary accent, warm tile glow, wordmark period |
| Amber tile | `#F7CB5A` → `#EDB93E` | Dominant treemap block |
| Honey | `#FFE19A` | Large light treemap block and nested sub-block |
| Deep amber | `#D9932B` | Smaller mid-tone treemap block |
| Caramel | `#A8651F` | Deepest treemap block |
| Burnt caramel | `#B57222` | Nested sub-block inside the amber tile |
| Type ivory | `#F4F1E8` | Wordmark on dark surfaces |
| Card border | `#3B3B3F` | 2 px outline on the logo card |

Charcoal and ivory carry the silhouette; ambers carry the focal point. Blue/cyan gradients are deliberately absent. The wordmark's amber rounded-square period echoes the largest treemap block.

## Icon concept

A rounded-square charcoal tile (112/512 ≈ 22% corner radius) holds a warm ivory folder. The folder's front is a dark treemap well containing a nested squarified map: one dominant amber block with two smaller nested blocks, one broad honey block, and two deeper caramel blocks. The folder tab and cream frame give the icon its silhouette; the treemap gives it the product story.

- At **32 px** the folder tab plus four main blocks remain distinct; at **16 px** the ivory folder with its bright amber map still reads as a folder.
- Rounded corners are transparent outside the tile radius, so the icon sits cleanly on light, dark, or taskbar backgrounds.
- The art uses only vector paths, rects, linear/radial gradients, and clip paths; no filters, bitmaps, or external assets.
- The `#262628` card in the SVG lockups matches the app's dark chrome, so they read on white pages and blend into the app's own background.

## File manifest

| File | Format / dimensions | Size | Notes |
| --- | --- | --- | --- |
| `icon.svg` | SVG, `viewBox="0 0 512 512"`, 512 × 512 | 3,194 B | Master vector app icon |
| `png/icon-16.png` | 16 × 16 RGBA PNG | 832 B | Taskbar / small list icon |
| `png/icon-24.png` | 24 × 24 RGBA PNG | 1,447 B | Small icon |
| `png/icon-32.png` | 32 × 32 RGBA PNG | 2,047 B | Title bar / header icon |
| `png/icon-48.png` | 48 × 48 RGBA PNG | 3,222 B | Desktop / medium icon |
| `png/icon-64.png` | 64 × 64 RGBA PNG | 4,462 B | Medium icon |
| `png/icon-128.png` | 128 × 128 RGBA PNG | 9,560 B | Large icon |
| `png/icon-256.png` | 256 × 256 RGBA PNG | 20,186 B | **Window icon**; ICO / hicolor source |
| `png/icon-512.png` | 512 × 512 RGBA PNG | 44,738 B | High-resolution icon |
| `png/icon-1024.png` | 1024 × 1024 RGBA PNG | 130,316 B | Store / press / master raster |
| `app.ico` | Windows ICO, 7 entries: 16, 24, 32, 48, 64, 128, 256 px, 32-bit RGBA (PNG-compressed) | 41,874 B | Windows `.exe` / Explorer icon |
| `logo.svg` | SVG, `viewBox="0 0 1200 320"`, 1200 × 320 | 4,254 B | Horizontal lockup: icon + live-text wordmark + amber period |
| `logo.png` | 1200 × 320 RGBA PNG | 45,815 B | Raster render of `logo.svg` |
| `wordmark.svg` | SVG, `viewBox="0 0 760 240"`, 760 × 240 | 1,269 B | Wordmark only (live text + amber period) |
| `brand.md` | Markdown | this file | Brand guide and manifest |

All PNGs use 8-bit RGBA with transparent corners. The SVGs have no external font, image, or stylesheet dependencies; `logo.svg` and `wordmark.svg` use `font-family="system-ui, Segoe UI, Roboto, sans-serif"` with live `<text>`.

## Using the assets in the app

- **Window icon:** load `branding/png/icon-256.png` for the window icon (with `icon-64.png` / `icon-32.png` for smaller title bars where the toolkit supports size variants). For Linux desktop entry files, either point `Icon=` at an installed `icon-256.png` or install `png/icon-{16,24,32,48,64,128,256}.png` into the hicolor theme and use `Icon=saffron`.
- **Windows `.exe` icon:** reference `branding/app.ico` from the Windows resource script / build script (for example `IDI_ICON1 ICON "branding/app.ico"`). The file already contains 16, 24, 32, 48, 64, 128, and 256 px layers at 32-bit RGBA, so Explorer, the taskbar, and Alt+Tab pick the right resolution.
- **Header / start screen:** the app draws the Saffron mark plus the name and tagline. For web/social lockups use `branding/logo.svg` or `branding/wordmark.svg`; both carry a `#262628` card around the light wordmark so they stay readable on light pages and blend into dark chrome.
- **README, release notes, social previews:** `branding/logo.png` is ready to drop onto any background (transparent outside its rounded card). Use `png/icon-512.png` or `png/icon-1024.png` when a standalone mark is needed.
- **Presentation:** keep clear space of at least 25% of the icon width around the mark. The icon should not be smaller than 16 px for the full detail version; the PNG set already handles the small-size falloff. Do not recolor or add blue/cyan gradients. On light surfaces use the card lockups or the transparent icon PNGs — the SVG wordmarks are light-on-dark by design.
