//! Small SVG icon set for the UI: colored folder/drive/file-type icons for the tree and
//! extension panel, and monochrome `currentColor` icons for buttons and context-menu actions.

use rune::Icon;

// ── colored icons (own palette) ────────────────────────────────────────────────────────────

// ── Saffron brand mark (full-color SVG from branding/icon.svg) ────────────────────────────

pub static BRAND: Icon = Icon::svg(
    "saffron",
    r##"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512">
  <defs>
    <linearGradient id="sf-tileBg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="#2b2927"/>
      <stop offset="0.55" stop-color="#1e1d1d"/>
      <stop offset="1" stop-color="#151516"/>
    </linearGradient>
    <radialGradient id="sf-glow" cx="0.28" cy="0.2" r="0.82">
      <stop offset="0" stop-color="#f0c04a" stop-opacity="0.17"/>
      <stop offset="0.55" stop-color="#f0c04a" stop-opacity="0.03"/>
      <stop offset="1" stop-color="#f0c04a" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="sf-folder" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#fbf4e4"/>
      <stop offset="1" stop-color="#eadfc6"/>
    </linearGradient>
    <linearGradient id="sf-amber" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#f7cb5a"/>
      <stop offset="1" stop-color="#edb93e"/>
    </linearGradient>
    <clipPath id="sf-tileClip">
      <rect width="512" height="512" rx="112"/>
    </clipPath>
  </defs>

  <!-- charcoal tile -->
  <g clip-path="url(#sf-tileClip)">
    <rect width="512" height="512" fill="url(#sf-tileBg)"/>
    <rect width="512" height="512" fill="url(#sf-glow)"/>
  </g>

  <!-- folder drop shadow -->
  <path d="M84 112 H218 C230 112 240 117 247 126 L268 155 C275 164 285 168 297 168 H428 C442 168 454 180 454 194 V376 C454 393 441 406 424 406 H88 C71 406 58 393 58 376 V138 C58 124 69 112 84 112 Z" fill="#0b0a09" opacity="0.45"/>

  <!-- folder silhouette -->
  <path d="M84 102 H218 C230 102 240 107 247 116 L268 145 C275 154 285 158 297 158 H428 C442 158 454 170 454 184 V368 C454 384.5 440.5 398 424 398 H88 C71.5 398 58 384.5 58 368 V128 C58 113.6 69.6 102 84 102 Z" fill="url(#sf-folder)"/>
  <path d="M84 105 H218 C229 105 238 109.5 244.5 117.5 L265.5 146.5 C273 156 283.5 161 297 161 H428 C440.5 161 451 170.5 453 182" fill="none" stroke="#ffffff" stroke-opacity="0.5" stroke-width="4" stroke-linecap="round"/>

  <!-- treemap window -->
  <rect x="84" y="188" width="344" height="184" rx="26" fill="#211e1a"/>
  <rect x="84" y="188" width="344" height="184" rx="26" fill="none" stroke="#000000" stroke-opacity="0.35" stroke-width="3"/>

  <!-- top-level treemap blocks -->
  <rect x="98" y="202" width="152" height="156" rx="14" fill="url(#sf-amber)"/>
  <rect x="262" y="202" width="152" height="88" rx="14" fill="#ffe19a"/>
  <rect x="262" y="302" width="64" height="56" rx="13" fill="#d9932b"/>
  <rect x="338" y="302" width="76" height="56" rx="13" fill="#a8651f"/>
  <!-- nested sub-blocks inside the largest block -->
  <rect x="112" y="300" width="58" height="44" rx="10" fill="#b57222"/>
  <rect x="182" y="300" width="54" height="44" rx="10" fill="#ffe19a"/>

  <!-- tile rim -->
  <rect x="2" y="2" width="508" height="508" rx="110" fill="none" stroke="#ffffff" stroke-opacity="0.09" stroke-width="4"/>
</svg>
"##,
);

pub static FOLDER: Icon = Icon {
    name: "folder",
    view: 16.0,
    body: r##"<path d="M1.25 3.5c0-.55.45-1 1-1h3.4c.27 0 .53.11.72.3l1.2 1.2h5.98c.55 0 1 .45 1 1V5H1.25z" fill="#c8962d"/><path d="M1.25 5h13.5v7.5c0 .55-.45 1-1 1H2.25c-.55 0-1-.45-1-1z" fill="#f0c04a"/><path d="M1.25 5h13.5v1.2H1.25z" fill="#f7d06a" fill-opacity="0.55"/>"##,
};

pub static FOLDER_OPEN: Icon = Icon {
    name: "folder-open",
    view: 16.0,
    body: r##"<path d="M1.25 3.5c0-.55.45-1 1-1h3.4c.27 0 .53.11.72.3l1.2 1.2h5.98c.55 0 1 .45 1 1V6.5H1.25z" fill="#c8962d"/><path d="M2.5 6.25h12.1c.52 0 .9.5.77 1l-1.15 5.05c-.1.42-.47.7-.9.7H2.25c-.64 0-1.1-.61-.93-1.23l1-4.85c.1-.4.45-.67.88-.67z" fill="#f0c04a"/>"##,
};

pub static DRIVE: Icon = Icon {
    name: "drive",
    view: 16.0,
    body: r##"<rect x="1" y="4" width="14" height="8" rx="1.6" fill="#8e8e97"/><rect x="1.3" y="4.3" width="13.4" height="3.9" rx="1.3" fill="#d2d2d8"/><rect x="3" y="9.5" width="5.5" height="1.1" rx="0.55" fill="#5c5c66"/><circle cx="12.2" cy="10.05" r="0.85" fill="#6fd36f"/>"##,
};

pub static FILE: Icon = Icon {
    name: "file",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/>"##,
};

pub static FILE_DOC: Icon = Icon {
    name: "file-doc",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/><rect x="4.5" y="8.6" width="7" height="4.2" rx="1" fill="#5f9e6a"/><path d="M5.8 10.1h4.4M5.8 11.4h2.8" stroke="#ffffff" stroke-width="0.7" stroke-linecap="round" stroke-opacity="0.85"/>"##,
};

pub static FILE_CODE: Icon = Icon {
    name: "file-code",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/><rect x="4.5" y="8.6" width="7" height="4.2" rx="1" fill="#5b8fc9"/><path d="M5.9 10.1h4.2M5.9 11.4h2.8" stroke="#ffffff" stroke-width="0.7" stroke-linecap="round" stroke-opacity="0.85"/>"##,
};

pub static FILE_IMAGE: Icon = Icon {
    name: "file-image",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/><rect x="4.5" y="8.6" width="7" height="4.2" rx="1" fill="#a66fc0"/><path d="M5.9 10.1h4.2M5.9 11.4h2.8" stroke="#ffffff" stroke-width="0.7" stroke-linecap="round" stroke-opacity="0.85"/>"##,
};

pub static FILE_VIDEO: Icon = Icon {
    name: "file-video",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/><rect x="4.5" y="8.6" width="7" height="4.2" rx="1" fill="#c96a62"/><path d="M5.9 10.1h4.2M5.9 11.4h2.8" stroke="#ffffff" stroke-width="0.7" stroke-linecap="round" stroke-opacity="0.85"/>"##,
};

pub static FILE_AUDIO: Icon = Icon {
    name: "file-audio",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/><rect x="4.5" y="8.6" width="7" height="4.2" rx="1" fill="#c9a44b"/><path d="M5.9 10.1h4.2M5.9 11.4h2.8" stroke="#ffffff" stroke-width="0.7" stroke-linecap="round" stroke-opacity="0.85"/>"##,
};

pub static FILE_ARCHIVE: Icon = Icon {
    name: "file-archive",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/><rect x="4.5" y="8.6" width="7" height="4.2" rx="1" fill="#c58a4a"/><path d="M5.9 10.1h4.2M5.9 11.4h2.8" stroke="#ffffff" stroke-width="0.7" stroke-linecap="round" stroke-opacity="0.85"/>"##,
};

pub static FILE_BIN: Icon = Icon {
    name: "file-bin",
    view: 16.0,
    body: r##"<path d="M4 1.5h5.2L13 5.3V14c0 .4-.35.75-.75.75h-8.5C3.35 14.75 3 14.4 3 14V2.25c0-.41.34-.75.75-.75z" fill="#e2e2e6" stroke="#6e6e78" stroke-width="0.45"/><path d="M9.2 1.5L13 5.5H9.8c-.33 0-.6-.27-.6-.6z" fill="#a9a9b2"/><rect x="4.5" y="8.6" width="7" height="4.2" rx="1" fill="#8590a2"/><path d="M5.9 10.1h4.2M5.9 11.4h2.8" stroke="#ffffff" stroke-width="0.7" stroke-linecap="round" stroke-opacity="0.85"/>"##,
};

// ── monochrome icons (tinted by `.color()`) ────────────────────────────────────────────────

pub static SEARCH: Icon = Icon {
    name: "search",
    view: 16.0,
    body: r##"<circle cx="6.75" cy="6.75" r="4.25" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M10.1 10.1l3.6 3.6" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/>"##,
};

pub static TYPE_LIST: Icon = Icon {
    name: "type-list",
    view: 16.0,
    body: r##"<path d="M5.6 4.4h8M5.6 8h8M5.6 11.6h8" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/><circle cx="2.7" cy="4.4" r="1" fill="currentColor"/><circle cx="2.7" cy="8" r="1" fill="currentColor"/><circle cx="2.7" cy="11.6" r="1" fill="currentColor"/>"##,
};

pub static COPY: Icon = Icon {
    name: "copy",
    view: 16.0,
    body: r##"<rect x="5.2" y="5.2" width="8.3" height="8.3" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.15"/><path d="M10.6 5.2V3.7c0-.83-.67-1.5-1.5-1.5H3.7c-.83 0-1.5.67-1.5 1.5v5.4c0 .83.67 1.5 1.5 1.5h1.5" fill="none" stroke="currentColor" stroke-width="1.15"/>"##,
};

pub static CUT: Icon = Icon {
    name: "cut",
    view: 16.0,
    body: r##"<circle cx="4.2" cy="11.8" r="2" fill="none" stroke="currentColor" stroke-width="1.15"/><circle cx="11.8" cy="11.8" r="2" fill="none" stroke="currentColor" stroke-width="1.15"/><path d="M5.5 10.3L11.6 2.2M10.5 10.3L4.4 2.2" fill="none" stroke="currentColor" stroke-width="1.15" stroke-linecap="round"/>"##,
};

pub static OPEN_EXTERNAL: Icon = Icon {
    name: "open-external",
    view: 16.0,
    body: r##"<path d="M6.2 3.6H3.7c-.9 0-1.6.72-1.6 1.6v7.1c0 .9.72 1.6 1.6 1.6h7.1c.9 0 1.6-.72 1.6-1.6V9.8M9.4 2.3h4.3v4.3M13.7 2.3L7.4 8.6" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static FOLDER_LOCATE: Icon = Icon {
    name: "folder-locate",
    view: 16.0,
    body: r##"<path d="M1.8 5.4V12c0 .7.57 1.25 1.25 1.25h10c.7 0 1.25-.56 1.25-1.25V6.1c0-.7-.56-1.25-1.25-1.25H8L6.5 3.2H3.05C2.35 3.2 1.8 3.75 1.8 4.45z" fill="none" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round"/><path d="M9.4 8.3h2.5v2.5M11.8 8.4L8.8 11.4" fill="none" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static INFO: Icon = Icon {
    name: "info",
    view: 16.0,
    body: r##"<circle cx="8" cy="8" r="5.75" fill="none" stroke="currentColor" stroke-width="1.15"/><circle cx="8" cy="5.05" r="0.78" fill="currentColor"/><path d="M8 7.35v3.75" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"##,
};

pub static CLOSE: Icon = Icon {
    name: "close",
    view: 16.0,
    body: r##"<path d="M4 4l8 8M12 4l-8 8" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"##,
};

pub static TRASH: Icon = Icon {
    name: "trash",
    view: 16.0,
    body: r##"<path d="M2.8 4.5h10.4M6 4.5V3.2c0-.4.32-.7.72-.7h2.56c.4 0 .72.3.72.7v1.3M4 4.5l.65 8.2c.05.52.48.92 1 .92h4.7c.52 0 .95-.4 1-.92L12 4.5M6.7 7v4M9.3 7v4" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static SAVE: Icon = Icon {
    name: "save",
    view: 16.0,
    body: r##"<path d="M8 2.8v7.4M5 7.4l3 3 3-3M2.8 11.8v1.2c0 .5.4.9.9.9h8.6c.5 0 .9-.4.9-.9v-1.2" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static UPDATE: Icon = Icon {
    name: "update",
    view: 16.0,
    body: r##"<path d="M13.2 8.2a5.2 5.2 0 1 1-1.6-4.1" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><path d="M12.1 1.8v3.2H8.9" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/><path d="M8 5.7v4.9M6 8.8l2 1.9 2-1.9" fill="none" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static TASKS: Icon = Icon {
    name: "tasks",
    view: 16.0,
    body: r##"<rect x="2" y="2.6" width="12" height="4.6" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.2"/><rect x="2" y="8.8" width="12" height="4.6" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M4.6 4.9h.01M4.6 11.1h.01" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M7.6 4.9h3.8M7.6 11.1h3.8" stroke="currentColor" stroke-width="1.1" stroke-linecap="round"/>"##,
};

pub static MAP: Icon = Icon {
    name: "map",
    view: 16.0,
    body: r##"<rect x="2" y="2.5" width="12" height="11" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M8.6 2.5v11M8.6 7.6H14M2 9.6h6.6" fill="none" stroke="currentColor" stroke-width="1.1"/>"##,
};

pub static SETTINGS: Icon = Icon {
    name: "settings",
    view: 16.0,
    body: r##"<path d="M2.2 4.4h5.6M11.6 4.4h2.2M2.2 11.6h2.2M8.2 11.6h5.6" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><circle cx="9.7" cy="4.4" r="1.8" fill="none" stroke="currentColor" stroke-width="1.2"/><circle cx="6.3" cy="11.6" r="1.8" fill="none" stroke="currentColor" stroke-width="1.2"/>"##,
};

pub static COMPRESS: Icon = Icon {
    name: "compress",
    view: 16.0,
    body: r##"<path d="M8 1.8v4M6 4l2 2 2-2M8 14.2v-4M6 12l2-2 2 2M2.6 8h10.8" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static EXPAND: Icon = Icon {
    name: "expand",
    view: 16.0,
    body: r##"<path d="M8 6V1.8M6 3.8l2-2 2 2M8 10v4.2M6 12.2l2 2 2-2M2.6 8h10.8" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static PIE: Icon = Icon {
    name: "pie",
    view: 16.0,
    body: r##"<path d="M7 3.2A5.3 5.3 0 1 0 12.8 9H7z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/><path d="M9.4 1.9a4.7 4.7 0 0 1 4.7 4.7H9.4z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round"/>"##,
};

pub static VIEW_TREE: Icon = Icon {
    name: "view-tree",
    view: 16.0,
    body: r##"<path d="M2.2 3.4h6M5.6 8h8.2M5.6 12.6h8.2M3 5.6v7h1" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static VIEW_FILES: Icon = Icon {
    name: "view-files",
    view: 16.0,
    body: r##"<path d="M2.2 3.4h11.6M2.2 6.5h11.6M2.2 9.6h11.6M2.2 12.7h11.6" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"##,
};

pub static PAUSE: Icon = Icon {
    name: "pause",
    view: 16.0,
    body: r##"<path d="M5.6 3.6v8.8M10.4 3.6v8.8" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"##,
};

pub static PLAY: Icon = Icon {
    name: "play",
    view: 16.0,
    body: r##"<path d="M5 3.4l7.2 4.6L5 12.6z" fill="currentColor" stroke="currentColor" stroke-width="1" stroke-linejoin="round"/>"##,
};

pub static STOP: Icon = Icon {
    name: "stop",
    view: 16.0,
    body: r##"<rect x="4" y="4" width="8" height="8" rx="1.2" fill="currentColor"/>"##,
};

pub static CHECK: Icon = Icon {
    name: "check",
    view: 16.0,
    body: r##"<path d="M3.2 8.4l3 3 6.6-6.8" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static CHEVRON_RIGHT: Icon = Icon {
    name: "chevron-right",
    view: 16.0,
    body: r##"<path d="M5.8 3.8L10.2 8l-4.4 4.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static CHEVRON_DOWN: Icon = Icon {
    name: "chevron-down",
    view: 16.0,
    body: r##"<path d="M3.8 5.8L8 10.2l4.2-4.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

pub static CHEVRON_UP: Icon = Icon {
    name: "chevron-up",
    view: 16.0,
    body: r##"<path d="M3.8 10.2L8 5.8l4.2 4.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"##,
};

// ── selection helpers ──────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Generic,
    Doc,
    Code,
    Image,
    Video,
    Audio,
    Archive,
    Bin,
}

pub fn file_kind_for_ext(ext: &str) -> FileKind {
    match ext.to_ascii_lowercase().as_str() {
        "txt" | "md" | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "csv" | "log"
        | "rtf" | "odt" => FileKind::Doc,
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "cc" | "h" | "hpp" | "cs"
        | "java" | "go" | "rb" | "php" | "json" | "xml" | "yaml" | "yml" | "toml" | "html"
        | "css" | "sh" | "bat" | "ps1" | "lua" | "zig" | "swift" | "kt" | "sql" => FileKind::Code,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tif" | "tiff"
        | "psd" | "raw" | "heic" => FileKind::Image,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg" => {
            FileKind::Video
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" => FileKind::Audio,
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "iso" | "cab" | "lz4" | "zst" => {
            FileKind::Archive
        }
        "exe" | "dll" | "sys" | "msi" | "bin" | "dat" | "o" | "obj" | "lib" | "so" | "dylib"
        | "db" | "sqlite" | "nvph" | "lock" | "pdb" | "pak" => FileKind::Bin,
        _ => FileKind::Generic,
    }
}

pub fn file_kind_for_name(name: &str) -> FileKind {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => file_kind_for_ext(&name[dot + 1..]),
        _ => FileKind::Generic,
    }
}

pub fn file_icon_for_kind(kind: FileKind) -> &'static Icon {
    match kind {
        FileKind::Generic => &FILE,
        FileKind::Doc => &FILE_DOC,
        FileKind::Code => &FILE_CODE,
        FileKind::Image => &FILE_IMAGE,
        FileKind::Video => &FILE_VIDEO,
        FileKind::Audio => &FILE_AUDIO,
        FileKind::Archive => &FILE_ARCHIVE,
        FileKind::Bin => &FILE_BIN,
    }
}

pub fn file_icon(name: &str) -> &'static Icon {
    file_icon_for_kind(file_kind_for_name(name))
}
