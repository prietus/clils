//! Application state and keyboard/mouse handling.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::Protocol;

use crate::archive;
use crate::entry::{self, Entry, Kind, Sort};
use crate::fsops;
use crate::icons::Icon;
use crate::remote;
use crate::thumbs::{Done, Job, Key, Source, Thumbs, THUMB_PX};

/// Program that opens a file with its default application.
const OPENER: &str = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };

pub enum AppMsg {
    Thumb(Done),
    /// Something changed inside the watched folder.
    FsChanged,
    OpDone(OpResult),
}

pub struct OpResult {
    pub title: &'static str,
    pub ok_msg: String,
    pub errors: Vec<String>,
    pub clear_clipboard: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Copy,
    Cut,
    Paste,
    Trash,
    Delete,
    Rename,
    NewDir,
    ToggleHidden,
    Sort,
    Help,
    Filter,
    Bookmarks,
    Goto,
    Preview,
    View,
    Compress,
    Extract,
    Disconnect,
    DragOut,
    Quit,
}

#[derive(Clone)]
pub enum DialogAction {
    Close,
    Trash(Vec<PathBuf>),
    Delete(Vec<PathBuf>),
    Rename(PathBuf),
    NewDir,
    /// Jump to a known folder.
    Goto(PathBuf),
    /// Jump to the path typed in the input.
    GotoInput,
    /// Stop the operation in progress.
    CancelOp,
    /// Copy or move these items into the current folder (files dropped on
    /// the terminal).
    Transfer { paths: Vec<PathBuf>, cut: bool },
    /// Pack these items into the archive named in the input.
    Compress(Vec<PathBuf>),
}

pub struct Dialog {
    pub title: String,
    pub lines: Vec<String>,
    pub input: Option<String>,
    pub buttons: Vec<(String, DialogAction)>,
    pub focus: usize,
    pub danger: bool,
    /// Clickable entries (bookmarks), also reachable with keys 1-9.
    pub items: Vec<(String, DialogAction)>,
    /// The input holds a path: Tab completes it.
    pub path_input: bool,
}

/// A long operation running in the background.
pub struct Busy {
    pub label: String,
    pub progress: Arc<fsops::Progress>,
}

pub enum PreviewContent {
    Loading,
    Image(Protocol),
    Text(Vec<String>),
    /// Short centered message (no preview available, details…).
    Info(Vec<String>),
}

/// The large preview of the entry under the cursor.
pub struct Preview {
    pub path: PathBuf,
    pub key: Key,
    pub cols: u16,
    pub rows: u16,
    pub content: PreviewContent,
    pub scroll: usize,
    tag: u64,
}

/// A mouse drag of items towards a folder.
pub struct Drag {
    pub sources: Vec<PathBuf>,
    /// The item the drag started on; the drag becomes real once the pointer leaves it.
    origin: usize,
    pub active: bool,
    /// Folder under the pointer that would receive the items.
    pub target: Option<PathBuf>,
    /// Ctrl held: copy instead of move.
    pub copy: bool,
}

pub struct Clipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

pub enum Thumb {
    Pending,
    Ready(Key, Protocol),
    Failed(Key),
}

/// Clickable regions computed during the last draw.
#[derive(Default)]
pub struct Hits {
    pub cells: Vec<(Rect, usize)>,
    pub crumbs: Vec<(Rect, PathBuf)>,
    pub buttons: Vec<(Rect, Action)>,
    pub dialog_buttons: Vec<(Rect, usize)>,
    pub dialog_items: Vec<(Rect, usize)>,
    pub preview: Option<Rect>,
    /// Column titles of the list view; clicking one sorts by it.
    pub headers: Vec<(Rect, Sort)>,
    pub grid_cols: usize,
    pub visible_rows: usize,
}

/// (columns, rows) of the image box for each zoom level.
pub const ZOOMS: [(u16, u16); 7] =
    [(4, 2), (6, 3), (10, 4), (14, 6), (20, 8), (26, 11), (34, 15)];
/// Minimum text width of a cell, so names stay readable even when the
/// thumbnail is tiny.
pub const MIN_TEXT_W: u16 = 14;
/// (columns, rows) of the icon in the list view; the row is as tall as the icon.
pub const LIST_ZOOMS: [(u16, u16); 3] = [(2, 1), (4, 2), (6, 3)];

pub struct App {
    pub cwd: PathBuf,
    pub entries: Vec<Entry>,
    pub cursor: usize,
    pub scroll_row: usize,
    pub marked: HashSet<PathBuf>,
    pub clipboard: Option<Clipboard>,
    pub show_hidden: bool,
    pub sort: Sort,
    pub zoom: usize,
    pub dir_writable: bool,
    pub status: Option<(String, bool)>,
    pub busy: Option<Busy>,
    /// The preview pane replaces the grid while this is on.
    pub preview_on: bool,
    /// Compact one-line-per-item view instead of the thumbnail grid.
    pub list_view: bool,
    /// A network address waiting to be mounted by the main loop, which owns
    /// the terminal and can hand it over for password prompts.
    pub pending_mount: Option<String>,
    list_zoom: usize,
    pub preview: Option<Preview>,
    preview_tag: u64,
    last_progress: Instant,
    pub dialog: Option<Dialog>,
    pub thumbs: HashMap<PathBuf, Thumb>,
    pub hits: Hits,
    pub picker: Picker,
    pub needs_clear: bool,
    pub quit: bool,
    /// Every entry of the folder; `entries` is this list after filtering.
    all: Vec<Entry>,
    /// Case-insensitive substring filter on names (empty = off).
    pub filter: String,
    /// The filter is being typed.
    pub filter_input: bool,
    pub bookmarks: Vec<PathBuf>,
    watcher: Option<RecommendedWatcher>,
    fs_changed: bool,
    last_reload: Instant,
    thumb_srv: Thumbs,
    generation: u64,
    tx: Sender<AppMsg>,
    last_click: Option<(Instant, usize)>,
    pub drag: Option<Drag>,
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

/// "1 item copied" / "3 items copied".
fn count_adj(n: usize, what: &str) -> String {
    format!("{} {what}", count(n))
}

fn count(n: usize) -> String {
    if n == 1 {
        "1 item".into()
    } else {
        format!("{n} items")
    }
}

impl App {
    pub fn new(start: PathBuf, picker: Picker, bg: Option<[u8; 3]>, tx: Sender<AppMsg>) -> Self {
        let thumb_srv = Thumbs::new(picker.clone(), bg, tx.clone());
        // Reload automatically when the current folder changes on disk.
        let wtx = tx.clone();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if !ev.kind.is_access() {
                    let _ = wtx.send(AppMsg::FsChanged);
                }
            }
        })
        .ok();
        let mut app = App {
            cwd: PathBuf::from("/"),
            entries: Vec::new(),
            cursor: 0,
            scroll_row: 0,
            marked: HashSet::new(),
            clipboard: None,
            show_hidden: false,
            sort: Sort::Name,
            zoom: 1,
            dir_writable: false,
            status: None,
            busy: None,
            preview_on: false,
            list_view: false,
            pending_mount: None,
            list_zoom: 0,
            preview: None,
            preview_tag: 0,
            last_progress: Instant::now(),
            dialog: None,
            thumbs: HashMap::new(),
            hits: Hits::default(),
            picker,
            needs_clear: true,
            quit: false,
            all: Vec::new(),
            filter: String::new(),
            filter_input: false,
            bookmarks: load_bookmarks(),
            watcher,
            fs_changed: false,
            last_reload: Instant::now(),
            generation: thumb_srv.generation(),
            thumb_srv,
            tx,
            last_click: None,
            drag: None,
        };
        if !app.enter_dir(&start) {
            // The start folder is not accessible: walk up to one that is.
            let mut p = start.as_path();
            while let Some(parent) = p.parent() {
                if app.load(parent, None) {
                    break;
                }
                p = parent;
            }
        }
        app
    }

    pub fn image_box(&self) -> (u16, u16) {
        if self.list_view {
            LIST_ZOOMS[self.list_zoom]
        } else {
            ZOOMS[self.zoom]
        }
    }

    /// Size of one grid cell: border + image + 2 name lines + type.
    pub fn cell_size(&self) -> (u16, u16) {
        let (c, r) = self.image_box();
        (c.max(MIN_TEXT_W) + 2, r + 5)
    }

    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.cursor)
    }

    // ───────────────────────── navigation ─────────────────────────

    fn load(&mut self, dir: &Path, select: Option<&str>) -> bool {
        let Ok(all) = entry::list_dir(dir, self.show_hidden, self.sort) else {
            return false;
        };
        let same = dir == self.cwd;
        let signature = |v: &[Entry]| -> Vec<(PathBuf, i128, u64, u32)> {
            v.iter().map(|e| (e.path.clone(), e.mtime, e.size, e.mode)).collect()
        };
        let changed = !same || signature(&all) != signature(&self.all);
        let keep = select
            .map(str::to_owned)
            .or_else(|| if same { self.current().map(|e| e.name.clone()) } else { None });
        if same {
            let live: HashMap<&Path, Key> = all
                .iter()
                .map(|e| (e.path.as_path(), (e.mtime, e.size)))
                .collect();
            self.thumbs.retain(|p, t| match t {
                Thumb::Pending => live.contains_key(p.as_path()),
                Thumb::Ready(k, _) | Thumb::Failed(k) => live.get(p.as_path()) == Some(k),
            });
            self.marked.retain(|p| live.contains_key(p.as_path()));
        } else {
            self.thumbs.clear();
            self.marked.clear();
            self.generation = self.thumb_srv.bump();
            self.scroll_row = 0;
            self.cursor = 0;
            self.filter.clear();
            self.filter_input = false;
            self.preview_on = false;
            self.preview = None;
            if let Some(w) = self.watcher.as_mut() {
                let _ = w.unwatch(&self.cwd);
                let _ = w.watch(dir, RecursiveMode::NonRecursive);
            }
            self.cwd = dir.to_path_buf();
        }
        self.all = all;
        self.apply_filter(keep.as_deref());
        self.dir_writable = fsops::check_dir_writable(&self.cwd).is_ok();
        // Repainting everything is only needed when the listing really changed.
        if changed {
            self.needs_clear = true;
        }
        self.fs_changed = false;
        self.last_reload = Instant::now();
        true
    }

    /// Rebuilds `entries` from `all` using the current filter.
    fn apply_filter(&mut self, select: Option<&str>) {
        let q = self.filter.to_lowercase();
        self.entries = self
            .all
            .iter()
            .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
            .cloned()
            .collect();
        self.cursor = select
            .and_then(|n| self.entries.iter().position(|e| e.name == n))
            .unwrap_or(self.cursor)
            .min(self.entries.len().saturating_sub(1));
        self.ensure_visible();
    }

    fn set_filter(&mut self, filter: String) {
        let keep = self.current().map(|e| e.name.clone());
        self.filter = filter;
        self.scroll_row = 0;
        self.apply_filter(keep.as_deref());
        self.needs_clear = true;
    }

    pub fn total_entries(&self) -> usize {
        self.all.len()
    }

    /// Periodic work; returns true if the screen needs redrawing.
    pub fn tick(&mut self) -> bool {
        if self.fs_changed
            && self.busy.is_none()
            && self.last_reload.elapsed() > Duration::from_millis(250)
        {
            self.reload(None);
            return true;
        }
        // Keep the progress display moving.
        if self.busy.is_some() && self.last_progress.elapsed() > Duration::from_millis(120) {
            self.last_progress = Instant::now();
            return true;
        }
        false
    }

    /// Enters `dir`, warning if permissions don't allow it.
    pub fn enter_dir(&mut self, dir: &Path) -> bool {
        if !dir.is_dir() {
            self.alert("Cannot open", vec![format!("{} is not a folder or no longer exists", dir.display())]);
            return false;
        }
        if let Err(e) = fsops::check_readable(dir) {
            self.alert("Permission denied", vec!["You can't open this folder:".into(), e]);
            return false;
        }
        // When going up, keep the folder we came from selected.
        let select = self
            .cwd
            .strip_prefix(dir)
            .ok()
            .and_then(|rest| rest.components().next())
            .map(|c| c.as_os_str().to_string_lossy().into_owned());
        if !self.load(dir, select.as_deref()) {
            self.alert("Cannot open", vec![format!("Could not read {}", dir.display())]);
            return false;
        }
        self.status = None;
        true
    }

    pub fn reload(&mut self, select: Option<&str>) {
        let keep = select
            .map(str::to_owned)
            .or_else(|| self.current().map(|e| e.name.clone()));
        let cwd = self.cwd.clone();
        if !self.load(&cwd, keep.as_deref()) {
            // The folder vanished or lost its permissions: walk up.
            let mut p = cwd.as_path();
            while let Some(parent) = p.parent() {
                if self.load(parent, None) {
                    break;
                }
                p = parent;
            }
        }
    }

    fn open_current(&mut self) {
        let Some(e) = self.current().cloned() else { return };
        if e.is_dir {
            self.enter_dir(&e.path);
            return;
        }
        if let Err(msg) = fsops::check_readable(&e.path) {
            self.alert("Permission denied", vec!["You can't open this file:".into(), msg]);
            return;
        }
        let spawned = Command::new(OPENER)
            .arg(&e.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(_) => self.status = Some((format!("Opening “{}”…", e.name), false)),
            Err(err) => self.alert("Cannot open", vec![format!("{OPENER}: {err}")]),
        }
    }

    fn go_parent(&mut self) {
        if let Some(p) = self.cwd.parent().map(Path::to_path_buf) {
            self.enter_dir(&p);
        }
    }

    fn cols(&self) -> usize {
        self.hits.grid_cols.max(1)
    }

    pub fn ensure_visible(&mut self) {
        let row = self.cursor / self.cols();
        let vis = self.hits.visible_rows.max(1);
        let old = self.scroll_row;
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + vis {
            self.scroll_row = row + 1 - vis;
        }
        if old != self.scroll_row {
            self.needs_clear = true;
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let max = self.entries.len() as isize - 1;
        let old = self.cursor;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
        if self.preview_on && old != self.cursor {
            self.needs_clear = true;
        }
        self.ensure_visible();
    }

    fn scroll(&mut self, delta: isize) {
        let rows = self.entries.len().div_ceil(self.cols());
        let max = rows.saturating_sub(self.hits.visible_rows.max(1)) as isize;
        let new = (self.scroll_row as isize + delta).clamp(0, max.max(0)) as usize;
        if new != self.scroll_row {
            self.scroll_row = new;
            self.needs_clear = true;
        }
    }

    // ───────────────────────── thumbnails ─────────────────────────

    /// Requests the thumbnails still missing for the visible entries.
    pub fn request_thumbs(&mut self, visible: std::ops::Range<usize>) {
        let (cols, rows) = self.image_box();
        let mut jobs = Vec::new();
        for e in &self.entries[visible] {
            if self.thumbs.contains_key(&e.path) {
                continue;
            }
            let kind = e.kind();
            let source = if !e.readable {
                Source::Icon
            } else {
                match kind {
                    Kind::Image => Source::Image,
                    Kind::Video => Source::Video,
                    Kind::Pdf => Source::Magick,
                    _ => Source::Icon,
                }
            };
            self.thumbs.insert(e.path.clone(), Thumb::Pending);
            jobs.push(Job {
                path: e.path.clone(),
                key: (e.mtime, e.size),
                generation: self.generation,
                source,
                icon: Icon {
                    kind,
                    locked: !e.readable,
                },
                cols,
                rows,
                px: THUMB_PX,
                tag: 0,
            });
        }
        self.thumb_srv.request(jobs);
    }

    // ───────────────────────── preview ─────────────────────────

    fn toggle_preview(&mut self) {
        self.preview_on = !self.preview_on && self.current().is_some();
        self.preview = None;
        self.needs_clear = true;
    }

    /// Makes sure `preview` describes the entry under the cursor at this size.
    /// Called on every draw; cheap when nothing changed.
    pub fn ensure_preview(&mut self, cols: u16, rows: u16) {
        let Some(e) = self.current().cloned() else {
            self.preview_on = false;
            self.preview = None;
            return;
        };
        let key = (e.mtime, e.size);
        if let Some(p) = &self.preview {
            let same_file = p.path == e.path && p.key == key;
            let is_image = matches!(p.content, PreviewContent::Image(_) | PreviewContent::Loading);
            if same_file && (!is_image || (p.cols, p.rows) == (cols, rows)) {
                return;
            }
        }
        let kind = e.kind();
        let source = match kind {
            Kind::Image => Some(Source::Image),
            Kind::Video => Some(Source::Video),
            Kind::Pdf => Some(Source::Magick),
            _ => None,
        };
        let mut tag = 0;
        let content = if !e.readable {
            PreviewContent::Info(vec![
                "No access".into(),
                fsops::check_readable(&e.path).err().unwrap_or_default(),
            ])
        } else if let Some(source) = source {
            self.preview_tag += 1;
            tag = self.preview_tag;
            let fs = self.picker.font_size();
            let px = (cols as u32 * fs.width as u32)
                .max(rows as u32 * fs.height as u32)
                .clamp(THUMB_PX + 1, 2400);
            self.thumb_srv.request(vec![Job {
                path: e.path.clone(),
                key,
                generation: self.generation,
                source,
                icon: Icon { kind, locked: false },
                cols,
                rows,
                // Rounded up so small window resizes reuse the cached image.
                px: px.div_ceil(400) * 400,
                tag,
            }]);
            PreviewContent::Loading
        } else if e.is_dir {
            match entry::list_dir(&e.path, self.show_hidden, self.sort) {
                Ok(list) if list.is_empty() => PreviewContent::Info(vec!["(empty folder)".into()]),
                Ok(list) => PreviewContent::Text(
                    list.iter()
                        .map(|c| if c.is_dir { format!("{}/", c.name) } else { c.name.clone() })
                        .collect(),
                ),
                Err(err) => PreviewContent::Info(vec![fsops::explain(&err, &e.path)]),
            }
        } else {
            match read_text(&e.path) {
                Some(lines) => PreviewContent::Text(lines),
                None => PreviewContent::Info(vec![
                    "No preview for this file type".into(),
                    format!("{} · {}", e.mime, fsops::human_size(e.size)),
                    "Press Enter to open it with the default application".into(),
                ]),
            }
        };
        self.preview = Some(Preview {
            path: e.path,
            key,
            cols,
            rows,
            content,
            scroll: 0,
            tag,
        });
    }

    fn preview_is_text(&self) -> bool {
        matches!(
            self.preview.as_ref().map(|p| &p.content),
            Some(PreviewContent::Text(_))
        )
    }

    fn scroll_preview(&mut self, delta: isize) {
        if let Some(p) = self.preview.as_mut() {
            if let PreviewContent::Text(lines) = &p.content {
                let max = lines.len().saturating_sub(1) as isize;
                p.scroll = (p.scroll as isize + delta).clamp(0, max) as usize;
            }
        }
    }

    fn reset_thumbs(&mut self) {
        self.thumbs.clear();
        self.generation = self.thumb_srv.bump();
        self.needs_clear = true;
    }

    pub fn on_msg(&mut self, msg: AppMsg) {
        match msg {
            AppMsg::Thumb(d) if d.tag != 0 => {
                if let Some(p) = self.preview.as_mut().filter(|p| p.tag == d.tag) {
                    p.content = match d.proto {
                        Some(proto) => PreviewContent::Image(proto),
                        None => PreviewContent::Info(vec![
                            "Could not render a preview of this file".into(),
                        ]),
                    };
                }
            }
            AppMsg::Thumb(d) => {
                if d.generation != self.generation || !self.thumbs.contains_key(&d.path) {
                    return;
                }
                let t = match d.proto {
                    Some(p) => Thumb::Ready(d.key, p),
                    None => Thumb::Failed(d.key),
                };
                self.thumbs.insert(d.path, t);
            }
            AppMsg::FsChanged => self.fs_changed = true,
            AppMsg::OpDone(r) => {
                self.busy = None;
                if r.clear_clipboard {
                    self.clipboard = None;
                }
                self.marked.clear();
                self.reload(None);
                if r.errors.is_empty() {
                    self.status = Some((r.ok_msg, false));
                } else {
                    let mut lines = Vec::new();
                    if !r.ok_msg.is_empty() {
                        lines.push(r.ok_msg);
                        lines.push(String::new());
                    }
                    lines.push("Could not complete:".into());
                    lines.extend(limit(r.errors));
                    self.alert(r.title, lines);
                }
            }
        }
    }

    // ───────────────────────── dialogs ─────────────────────────

    fn set_dialog(&mut self, d: Option<Dialog>) {
        self.dialog = d;
        self.needs_clear = true;
    }

    pub fn alert(&mut self, title: &str, lines: Vec<String>) {
        self.set_dialog(Some(Dialog {
            title: title.into(),
            lines,
            input: None,
            buttons: vec![("OK".into(), DialogAction::Close)],
            focus: 0,
            danger: true,
            items: Vec::new(),
            path_input: false,
        }));
    }

    fn help(&mut self) {
        let lines = [
            "Arrows / hjkl        move (Home / End: first / last)",
            "Enter / double-click open folder or file",
            "Backspace            parent folder",
            "Space / Ctrl+click / right-click   mark",
            "Ctrl+A / Esc         mark all / unmark",
            "c  x  v              copy, cut, paste",
            "d / Del              move to trash",
            "D                    delete permanently",
            "r / F2               rename",
            "n                    new folder",
            ".                    show hidden files",
            "s                    change sort order",
            "+  -                 thumbnail size",
            "i                    switch image protocol",
            "/                    filter by name (Esc clears)",
            "g                    go to a path (Tab completes)",
            "b / B                bookmarks / bookmark this folder",
            "Tab                  large preview (arrows: previous / next)",
            "t                    switch between grid and compact list",
            "z                    compress the selection into an archive",
            "e                    extract the selected archives",
            "Esc                  cancel a copy / move in progress",
            "g + sftp:// smb:// nfs://   open a network location",
            "u                    disconnect the current network location",
            "Drag with the mouse  move items onto a folder or a part of the path (Ctrl copies)",
            "Drop files here      copy or move files dragged from another application",
            "o                    drag the selection out to another application",
            "~                    go to home folder",
            "F5                   reload",
            "q                    quit",
        ];
        self.set_dialog(Some(Dialog {
            title: "Help".into(),
            lines: lines.iter().map(|s| s.to_string()).collect(),
            input: None,
            buttons: vec![("Close".into(), DialogAction::Close)],
            focus: 0,
            danger: false,
            items: Vec::new(),
            path_input: false,
        }));
    }

    fn activate(&mut self, action: DialogAction) {
        let input = self.dialog.as_ref().and_then(|d| d.input.clone());
        self.set_dialog(None);
        match action.clone() {
            DialogAction::Close => {}
            DialogAction::Compress(paths) => {
                let Some(name) = self.valid_name(input) else { return };
                if !archive::is_writable_format(&name) {
                    self.alert(
                        "Unknown archive format",
                        vec![
                            format!("“{name}” must end in one of:"),
                            archive::WRITABLE.join("  "),
                        ],
                    );
                    return;
                }
                let dest = self.cwd.join(&name);
                if std::fs::symlink_metadata(&dest).is_ok() {
                    self.alert("Cannot compress", vec![format!("“{name}” already exists in this folder")]);
                    return;
                }
                let base = self.cwd.clone();
                let n = paths.len();
                self.run_op(format!("Compressing {} into “{name}”", count(n)), move |prog| {
                    let res = archive::compress(&paths, &base, &dest, prog);
                    let canceled = prog.canceled();
                    OpResult {
                        title: "Error compressing",
                        ok_msg: match &res {
                            Ok(()) => format!("{} compressed into “{name}”", count(n)),
                            Err(_) if canceled => "Canceled — no archive was created".into(),
                            Err(_) => String::new(),
                        },
                        errors: match res {
                            Err(e) if !canceled => vec![e],
                            _ => Vec::new(),
                        },
                        clear_clipboard: false,
                    }
                });
            }
            DialogAction::Transfer { paths, cut } => {
                let dest = self.cwd.clone();
                self.transfer(paths, dest, cut, false);
            }
            DialogAction::CancelOp => {
                if let Some(b) = &self.busy {
                    b.progress.cancel.store(true, Ordering::Relaxed);
                    self.status = Some(("Canceling…".into(), false));
                }
            }
            DialogAction::Trash(paths) | DialogAction::Delete(paths) => {
                let permanent = matches!(action, DialogAction::Delete(_));
                let n = paths.len();
                let label = if permanent {
                    format!("Deleting {}", count(n))
                } else {
                    format!("Moving {} to trash", count(n))
                };
                self.run_op(label, move |prog| {
                    prog.items_total.store(n, Ordering::Relaxed);
                    let mut errors = Vec::new();
                    let mut done = 0;
                    for p in &paths {
                        if prog.canceled() {
                            break;
                        }
                        let res = if permanent {
                            fsops::remove(p)
                        } else {
                            trash::delete(p).map_err(|e| {
                                format!("“{}”: {e} (try D to delete permanently)", name_of(p))
                            })
                        };
                        match res {
                            Ok(()) => done += 1,
                            Err(e) => errors.push(e),
                        }
                        prog.items_done.fetch_add(1, Ordering::Relaxed);
                    }
                    let what = if permanent { "deleted" } else { "moved to trash" };
                    OpResult {
                        title: if permanent { "Error deleting" } else { "Error moving to trash" },
                        ok_msg: if prog.canceled() {
                            format!("Canceled — {}", count_adj(done, what))
                        } else {
                            count_adj(done, what)
                        },
                        errors,
                        clear_clipboard: false,
                    }
                });
            }
            DialogAction::Rename(path) => {
                let Some(name) = self.valid_name(input) else { return };
                if Some(name.as_str()) == path.file_name().and_then(|n| n.to_str()) {
                    return;
                }
                let dst = self.cwd.join(&name);
                if std::fs::symlink_metadata(&dst).is_ok() {
                    self.alert("Cannot rename", vec![format!("“{name}” already exists in this folder")]);
                    return;
                }
                match std::fs::rename(&path, &dst) {
                    Ok(()) => {
                        self.reload(Some(&name));
                        self.status = Some((format!("Renamed to “{name}”"), false));
                    }
                    Err(e) => self.alert("Cannot rename", vec![fsops::explain(&e, &path)]),
                }
            }
            DialogAction::Goto(path) => match path.to_str() {
                Some(uri) if remote::is_uri(uri) => self.open_uri(uri),
                _ => {
                    self.enter_dir(&path);
                }
            },
            DialogAction::GotoInput => {
                let text = input.unwrap_or_default();
                if text.trim().is_empty() {
                    return;
                }
                if remote::is_uri(text.trim()) {
                    self.open_uri(text.trim());
                    return;
                }
                let path = expand_path(text.trim(), &self.cwd);
                match std::fs::canonicalize(&path) {
                    Ok(p) if p.is_dir() => {
                        self.enter_dir(&p);
                    }
                    // A file: open its folder with the file selected.
                    Ok(p) => {
                        if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
                            let name = name.to_string_lossy().into_owned();
                            if self.enter_dir(parent) {
                                self.reload(Some(&name));
                            }
                        }
                    }
                    Err(e) => self.alert("Cannot open", vec![fsops::explain(&e, &path)]),
                }
            }
            DialogAction::NewDir => {
                let Some(name) = self.valid_name(input) else { return };
                let dst = self.cwd.join(&name);
                match std::fs::create_dir(&dst) {
                    Ok(()) => {
                        self.reload(Some(&name));
                        self.status = Some((format!("Folder “{name}” created"), false));
                    }
                    Err(e) => self.alert("Cannot create folder", vec![fsops::explain(&e, &dst)]),
                }
            }
        }
    }

    fn bookmarks_dialog(&mut self) {
        let mut places: Vec<PathBuf> = dirs::home_dir().into_iter().collect();
        for b in &self.bookmarks {
            if !places.contains(b) {
                places.push(b.clone());
            }
        }
        let home = dirs::home_dir();
        let items = places
            .into_iter()
            .map(|p| {
                let shown = match home.as_ref().and_then(|h| p.strip_prefix(h).ok()) {
                    Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
                    Some(rest) => format!("~/{}", rest.display()),
                    None => p.display().to_string(),
                };
                (shown, DialogAction::Goto(p))
            })
            // Network locations connected right now.
            .chain(
                remote::mounts()
                    .into_iter()
                    .filter(|(label, _)| !self.bookmarks.iter().any(|b| b.to_str() == Some(label)))
                    .map(|(label, path)| (format!("{label}  (connected)"), DialogAction::Goto(path))),
            )
            .enumerate()
            .map(|(i, (shown, action))| {
                let key = if i < 9 { (i + 1).to_string() } else { " ".into() };
                (format!("{key}  {shown}"), action)
            })
            .collect();
        self.set_dialog(Some(Dialog {
            title: "Bookmarks".into(),
            lines: vec!["Click or press a number. B bookmarks the current folder.".into()],
            input: None,
            buttons: vec![("Close".into(), DialogAction::Close)],
            focus: 0,
            danger: false,
            items,
            path_input: false,
        }));
    }

    /// Opens a network address, connecting first if needed.
    pub fn open_uri(&mut self, uri: &str) {
        match remote::local_path(uri) {
            Some(path) => {
                self.enter_dir(&path);
            }
            None => self.pending_mount = Some(uri.to_string()),
        }
    }

    /// Called by the main loop once the interactive mount has finished.
    pub fn finish_mount(&mut self, uri: &str, ok: bool) {
        self.needs_clear = true;
        match remote::local_path(uri) {
            Some(path) => {
                if self.enter_dir(&path) {
                    self.status = Some((format!("Connected to {uri}"), false));
                }
            }
            None if ok => self.alert(
                "Connected, but not browsable",
                vec![
                    format!("{uri} was mounted, but it has no local folder."),
                    remote::NOT_BROWSABLE_HINT.into(),
                ],
            ),
            None => self.status = Some((format!("Could not connect to {uri}"), true)),
        }
    }

    fn disconnect(&mut self) {
        if !remote::is_remote(&self.cwd) {
            self.status = Some(("You are not in a network location".into(), true));
            return;
        }
        let was = self.cwd.clone();
        // Leave the mount first so it isn't busy.
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        if !self.enter_dir(&home) {
            return;
        }
        match remote::unmount(&was) {
            Ok(()) => self.status = Some(("Disconnected".into(), false)),
            Err(e) => self.alert("Could not disconnect", vec![e]),
        }
    }

    /// Adds the current folder to the bookmarks, or removes it if already there.
    fn toggle_bookmark(&mut self) {
        // A network folder is remembered by address: its local mount point
        // disappears when the connection is closed.
        let target = if remote::is_remote(&self.cwd) {
            remote::uri_of(&self.cwd).map_or_else(|| self.cwd.clone(), PathBuf::from)
        } else {
            self.cwd.clone()
        };
        let msg = if let Some(i) = self.bookmarks.iter().position(|b| *b == target) {
            self.bookmarks.remove(i);
            "Bookmark removed"
        } else {
            self.bookmarks.push(target);
            "Folder bookmarked — press b to see your bookmarks"
        };
        match save_bookmarks(&self.bookmarks) {
            Ok(()) => self.status = Some((msg.into(), false)),
            Err(e) => self.alert("Cannot save bookmarks", vec![e.to_string()]),
        }
    }

    fn valid_name(&mut self, input: Option<String>) -> Option<String> {
        let name = input.unwrap_or_default().trim().to_string();
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            self.alert(
                "Invalid name",
                vec!["The name cannot be empty or contain “/”.".into()],
            );
            return None;
        }
        Some(name)
    }

    // ───────────────────────── actions ─────────────────────────

    fn run_op(
        &mut self,
        label: String,
        f: impl FnOnce(&fsops::Progress) -> OpResult + Send + 'static,
    ) {
        let progress = Arc::new(fsops::Progress::default());
        self.busy = Some(Busy {
            label,
            progress: progress.clone(),
        });
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(AppMsg::OpDone(f(&progress)));
        });
    }

    /// Copies or moves `paths` into `dest` in the background, after checking
    /// that the permissions allow it.
    fn transfer(&mut self, paths: Vec<PathBuf>, dest: PathBuf, cut: bool, from_clipboard: bool) {
        if self.busy.is_some() {
            self.status = Some(("Please wait: an operation is in progress".into(), true));
            return;
        }
        let verb = if cut { "move" } else { "copy" };
        if let Err(e) = fsops::check_dir_writable(&dest) {
            self.alert("Permission denied", vec![format!("Cannot {verb} into this folder:"), e]);
            return;
        }
        let (paths, denied) = Self::partition(
            paths,
            if cut { fsops::check_removable } else { fsops::check_readable },
        );
        if !denied.is_empty() {
            let mut lines = vec![format!("You don't have permission to {verb}:")];
            lines.extend(limit(denied));
            self.alert("Permission denied", lines);
            return;
        }
        let label = format!(
            "{} {}",
            if cut { "Moving" } else { "Copying" },
            count(paths.len())
        );
        self.run_op(label, move |prog| {
            let out = fsops::paste(&paths, &dest, cut, prog);
            let what = if cut { "moved" } else { "copied" };
            OpResult {
                title: if cut { "Error moving" } else { "Error copying" },
                ok_msg: if out.canceled {
                    format!("Canceled — {}", count_adj(out.done, what))
                } else {
                    count_adj(out.done, what)
                },
                errors: out.errors,
                // After a canceled move the remaining items are still pending.
                clear_clipboard: from_clipboard && !out.canceled,
            }
        });
    }

    /// Hands the selection to a drag-and-drop helper: a small window from
    /// which the files can be dragged into any other application.
    fn drag_out(&mut self) {
        let targets = self.targets();
        if targets.is_empty() {
            return;
        }
        let (tool, mut cmd) = match find_drag_tool() {
            Some(tool) => {
                let mut cmd = Command::new(&tool);
                cmd.arg("--and-exit").arg("--all");
                (tool, cmd)
            }
            // On macOS the Finder is the helper window: it opens with the
            // items selected, ready to be dragged.
            None if cfg!(target_os = "macos") => {
                let mut cmd = Command::new("open");
                cmd.arg("-R");
                (PathBuf::from("open"), cmd)
            }
            None => {
                self.alert(
                    "No drag-and-drop helper found",
                    vec![
                        "A terminal program cannot start a drag by itself.".into(),
                        "Install ripdrag (cargo install ripdrag) or dragon-drop.".into(),
                    ],
                );
                return;
            }
        };
        let spawned = cmd
            .args(&targets)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(_) => {
                self.status = Some((
                    format!("Drag {} from the window that just opened", count(targets.len())),
                    false,
                ))
            }
            Err(e) => self.alert("Could not start the drag helper", vec![format!("{}: {e}", tool.display())]),
        }
    }

    /// Folder that would receive the items being dragged, if any.
    pub fn drop_target(&self) -> Option<&Path> {
        self.drag
            .as_ref()
            .filter(|d| d.active)
            .and_then(|d| d.target.as_deref())
    }

    /// Items an action applies to: the marked ones or, if none, the one under the cursor.
    fn targets(&self) -> Vec<PathBuf> {
        if !self.marked.is_empty() {
            self.entries
                .iter()
                .filter(|e| self.marked.contains(&e.path))
                .map(|e| e.path.clone())
                .collect()
        } else {
            self.current().map(|e| vec![e.path.clone()]).unwrap_or_default()
        }
    }

    /// Splits targets into allowed ones and those failing the permission check.
    fn partition(
        paths: Vec<PathBuf>,
        check: fn(&Path) -> Result<(), String>,
    ) -> (Vec<PathBuf>, Vec<String>) {
        let mut ok = Vec::new();
        let mut denied = Vec::new();
        for p in paths {
            match check(&p) {
                Ok(()) => ok.push(p),
                Err(e) => denied.push(e),
            }
        }
        (ok, denied)
    }

    pub fn do_action(&mut self, action: Action) {
        self.status = None;
        let mutating = !matches!(
            action,
            Action::Copy
                | Action::ToggleHidden
                | Action::Sort
                | Action::Help
                | Action::Quit
                | Action::Filter
                | Action::Bookmarks
                | Action::Goto
                | Action::Preview
                | Action::View
                | Action::DragOut
        );
        if mutating && self.busy.is_some() {
            self.status = Some(("Please wait: an operation is in progress".into(), true));
            return;
        }
        match action {
            Action::Quit => self.quit = true,
            Action::Help => self.help(),
            Action::Preview => self.toggle_preview(),
            Action::View => self.set_list_view(!self.list_view),
            Action::Disconnect => self.disconnect(),
            Action::DragOut => self.drag_out(),
            Action::Compress => {
                let targets = self.targets();
                if targets.is_empty() {
                    return;
                }
                if let Err(e) = fsops::check_dir_writable(&self.cwd) {
                    self.alert("Permission denied", vec!["Cannot create an archive here:".into(), e]);
                    return;
                }
                let (ok, denied) = Self::partition(targets, fsops::check_readable);
                if !denied.is_empty() {
                    let mut lines = vec!["You don't have permission to read:".to_string()];
                    lines.extend(limit(denied));
                    self.alert("Permission denied", lines);
                    return;
                }
                let base = if ok.len() == 1 { name_of(&ok[0]) } else { name_of(&self.cwd) };
                let what = if ok.len() == 1 { format!("“{}”", name_of(&ok[0])) } else { count(ok.len()) };
                self.set_dialog(Some(Dialog {
                    title: "Compress".into(),
                    lines: vec![
                        format!("Archive name for {what}:"),
                        format!("The ending picks the format: {}", archive::WRITABLE.join(" ")),
                    ],
                    input: Some(format!("{base}.zip")),
                    buttons: vec![
                        ("Compress".into(), DialogAction::Compress(ok)),
                        ("Cancel".into(), DialogAction::Close),
                    ],
                    focus: 0,
                    danger: false,
                    items: Vec::new(),
                    path_input: false,
                }));
            }
            Action::Extract => {
                let targets = self.targets();
                let (archives, others): (Vec<PathBuf>, Vec<PathBuf>) =
                    targets.into_iter().partition(|p| archive::is_archive(p));
                if archives.is_empty() {
                    self.status = Some(("Nothing to extract: select one or more archives".into(), true));
                    return;
                }
                if !others.is_empty() {
                    let mut lines = vec!["These are not archives:".to_string()];
                    lines.extend(limit(others.iter().map(|p| format!("“{}”", name_of(p))).collect()));
                    self.alert("Cannot extract", lines);
                    return;
                }
                if let Err(e) = fsops::check_dir_writable(&self.cwd) {
                    self.alert("Permission denied", vec!["Cannot extract here:".into(), e]);
                    return;
                }
                let (ok, denied) = Self::partition(archives, fsops::check_readable);
                if !denied.is_empty() {
                    let mut lines = vec!["You don't have permission to read:".to_string()];
                    lines.extend(limit(denied));
                    self.alert("Permission denied", lines);
                    return;
                }
                let dest = self.cwd.clone();
                let n = ok.len();
                self.run_op(format!("Extracting {}", count(n)), move |prog| {
                    prog.items_total.store(n, Ordering::Relaxed);
                    let mut errors = Vec::new();
                    let mut done = 0;
                    let mut last = None;
                    for a in &ok {
                        if prog.canceled() {
                            break;
                        }
                        match archive::extract(a, &dest, prog) {
                            Ok(p) => {
                                done += 1;
                                last = Some(p);
                            }
                            Err(_) if prog.canceled() => break,
                            Err(e) => errors.push(format!("“{}”: {e}", name_of(a))),
                        }
                        prog.items_done.fetch_add(1, Ordering::Relaxed);
                    }
                    let ok_msg = match (prog.canceled(), done, &last) {
                        (true, _, _) => format!("Canceled — {}", count_adj(done, "extracted")),
                        (false, 1, Some(p)) => format!("Extracted into “{}”", name_of(p)),
                        _ => count_adj(done, "extracted"),
                    };
                    OpResult {
                        title: "Error extracting",
                        ok_msg,
                        errors,
                        clear_clipboard: false,
                    }
                });
            }
            Action::Filter => {
                self.filter_input = true;
                self.needs_clear = true;
            }
            Action::Bookmarks => self.bookmarks_dialog(),
            Action::Goto => {
                let mut start = self.cwd.display().to_string();
                if !start.ends_with('/') {
                    start.push('/');
                }
                self.set_dialog(Some(Dialog {
                    title: "Go to".into(),
                    lines: vec![
                        "Path (Tab completes, ~ is your home folder) or a network address:".into(),
                        "sftp://user@host/path   smb://host/share   nfs://host/path".into(),
                    ],
                    input: Some(start),
                    buttons: vec![
                        ("Go".into(), DialogAction::GotoInput),
                        ("Cancel".into(), DialogAction::Close),
                    ],
                    focus: 0,
                    danger: false,
                    items: Vec::new(),
                    path_input: true,
                }));
            }
            Action::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                self.reload(None);
                let s = if self.show_hidden { "Showing hidden files" } else { "Hiding hidden files" };
                self.status = Some((s.into(), false));
            }
            Action::Sort => self.set_sort(self.sort.next()),
            Action::Copy | Action::Cut => {
                let cut = action == Action::Cut;
                let targets = self.targets();
                if targets.is_empty() {
                    return;
                }
                let (ok, denied) = Self::partition(
                    targets,
                    if cut { fsops::check_removable } else { fsops::check_readable },
                );
                let verb = if cut { "move" } else { "copy" };
                if !ok.is_empty() {
                    self.status = Some((
                        format!("{} ready to {verb} — press v at the destination", count(ok.len())),
                        false,
                    ));
                    self.clipboard = Some(Clipboard { paths: ok, cut });
                }
                if !denied.is_empty() {
                    let mut lines = vec![format!("You don't have permission to {verb}:")];
                    lines.extend(limit(denied));
                    self.alert("Permission denied", lines);
                }
            }
            Action::Paste => {
                let Some(clip) = &self.clipboard else {
                    self.status = Some(("Nothing to paste (use c or x first)".into(), true));
                    return;
                };
                let (paths, cut, dest) = (clip.paths.clone(), clip.cut, self.cwd.clone());
                self.transfer(paths, dest, cut, cut);
            }
            Action::Trash | Action::Delete => {
                let permanent = action == Action::Delete;
                let targets = self.targets();
                if targets.is_empty() {
                    return;
                }
                let (ok, denied) = Self::partition(targets, fsops::check_deletable);
                if !denied.is_empty() {
                    let mut lines = vec!["You don't have permission to delete:".to_string()];
                    lines.extend(limit(denied));
                    self.alert("Permission denied", lines);
                    return;
                }
                let what = if ok.len() == 1 {
                    format!("“{}”", name_of(&ok[0]))
                } else {
                    count(ok.len())
                };
                let (title, line, act) = if permanent {
                    (
                        "Delete permanently",
                        format!("Delete {what} forever? This cannot be undone."),
                        DialogAction::Delete(ok),
                    )
                } else {
                    (
                        "Move to trash",
                        format!("Move {what} to the trash?"),
                        DialogAction::Trash(ok),
                    )
                };
                self.set_dialog(Some(Dialog {
                    title: title.into(),
                    lines: vec![line],
                    input: None,
                    buttons: vec![("Yes".into(), act), ("No".into(), DialogAction::Close)],
                    // Irreversible actions start with the focus on "No".
                    focus: if permanent { 1 } else { 0 },
                    danger: permanent,
                    items: Vec::new(),
                    path_input: false,
                }));
            }
            Action::Rename => {
                let Some(e) = self.current().cloned() else { return };
                if let Err(msg) = fsops::check_removable(&e.path) {
                    self.alert("Permission denied", vec!["Cannot rename:".into(), msg]);
                    return;
                }
                self.set_dialog(Some(Dialog {
                    title: "Rename".into(),
                    lines: vec![format!("New name for “{}”:", e.name)],
                    input: Some(e.name.clone()),
                    buttons: vec![
                        ("OK".into(), DialogAction::Rename(e.path)),
                        ("Cancel".into(), DialogAction::Close),
                    ],
                    focus: 0,
                    danger: false,
                    items: Vec::new(),
                    path_input: false,
                }));
            }
            Action::NewDir => {
                if let Err(e) = fsops::check_dir_writable(&self.cwd) {
                    self.alert("Permission denied", vec!["Cannot create a folder here:".into(), e]);
                    return;
                }
                self.set_dialog(Some(Dialog {
                    title: "New folder".into(),
                    lines: vec!["Folder name:".into()],
                    input: Some(String::new()),
                    buttons: vec![
                        ("Create".into(), DialogAction::NewDir),
                        ("Cancel".into(), DialogAction::Close),
                    ],
                    focus: 0,
                    danger: false,
                    items: Vec::new(),
                    path_input: false,
                }));
            }
        }
    }

    fn toggle_mark(&mut self, idx: usize) {
        if let Some(e) = self.entries.get(idx) {
            if !self.marked.remove(&e.path) {
                self.marked.insert(e.path.clone());
            }
        }
    }

    fn cycle_protocol(&mut self) {
        let next = self.picker.protocol_type().next();
        self.picker.set_protocol_type(next);
        self.thumb_srv.set_picker(self.picker.clone());
        self.reset_thumbs();
        self.status = Some((format!("Image protocol: {}", protocol_name(next)), false));
    }

    // ───────────────────────── input ─────────────────────────

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if self.dialog.is_some() {
            self.on_dialog_key(key);
            return;
        }
        if self.filter_input {
            let plain = !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            match key.code {
                KeyCode::Esc => {
                    self.filter_input = false;
                    self.set_filter(String::new());
                    return;
                }
                KeyCode::Enter => {
                    self.filter_input = false;
                    self.needs_clear = true;
                    return;
                }
                KeyCode::Backspace => {
                    let mut f = self.filter.clone();
                    if f.pop().is_none() {
                        self.filter_input = false;
                    }
                    self.set_filter(f);
                    return;
                }
                KeyCode::Char(c) if plain => {
                    let mut f = self.filter.clone();
                    f.push(c);
                    self.set_filter(f);
                    return;
                }
                // Arrows and the rest keep working while typing.
                _ => {}
            }
        }
        if key.code == KeyCode::Esc && self.busy.is_some() {
            self.set_dialog(Some(Dialog {
                title: "Cancel operation".into(),
                lines: vec![
                    "Stop the operation in progress?".into(),
                    "Items already finished are kept; the one being copied is discarded.".into(),
                ],
                input: None,
                buttons: vec![
                    ("Yes, stop".into(), DialogAction::CancelOp),
                    ("No, continue".into(), DialogAction::Close),
                ],
                focus: 1,
                danger: true,
                items: Vec::new(),
                path_input: false,
            }));
            return;
        }
        if self.preview_on {
            let text = self.preview_is_text();
            let page = self.preview.as_ref().map_or(10, |p| p.rows.max(2) as isize - 1);
            match key.code {
                KeyCode::Esc | KeyCode::Tab | KeyCode::Char('q') => return self.toggle_preview(),
                KeyCode::Left | KeyCode::Char('h') => return self.move_cursor(-1),
                KeyCode::Right | KeyCode::Char('l') => return self.move_cursor(1),
                KeyCode::Up | KeyCode::Char('k') if text => return self.scroll_preview(-1),
                KeyCode::Down | KeyCode::Char('j') if text => return self.scroll_preview(1),
                KeyCode::PageUp if text => return self.scroll_preview(-page),
                KeyCode::PageDown if text => return self.scroll_preview(page),
                KeyCode::Up | KeyCode::Char('k') | KeyCode::PageUp => return self.move_cursor(-1),
                KeyCode::Down | KeyCode::Char('j') | KeyCode::PageDown => return self.move_cursor(1),
                // Everything else (copy, delete, Enter…) works as in the grid.
                _ => {}
            }
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let cols = self.cols() as isize;
        let page = (self.hits.visible_rows.max(1) * self.cols()) as isize;
        match key.code {
            KeyCode::Char('c') if ctrl => self.do_action(Action::Copy),
            KeyCode::Char('x') if ctrl => self.do_action(Action::Cut),
            KeyCode::Char('v') if ctrl => self.do_action(Action::Paste),
            KeyCode::Char('r') if ctrl => self.reload(None),
            KeyCode::Char('a') if ctrl => {
                self.marked = self.entries.iter().map(|e| e.path.clone()).collect();
            }
            KeyCode::Char('q') => self.do_action(Action::Quit),
            // In the list there is a single column, so left/right walk the tree.
            KeyCode::Left | KeyCode::Char('h') if self.list_view => self.go_parent(),
            KeyCode::Right | KeyCode::Char('l') if self.list_view => {
                if self.current().is_some_and(|e| e.is_dir) {
                    self.open_current();
                }
            }
            KeyCode::Left | KeyCode::Char('h') => self.move_cursor(-1),
            KeyCode::Right | KeyCode::Char('l') => self.move_cursor(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-cols),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(cols),
            KeyCode::PageUp => self.move_cursor(-page),
            KeyCode::PageDown => self.move_cursor(page),
            KeyCode::Home => self.move_cursor(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_cursor(isize::MAX / 2),
            KeyCode::Enter => self.open_current(),
            KeyCode::Backspace => self.go_parent(),
            KeyCode::Char(' ') => {
                self.toggle_mark(self.cursor);
                self.move_cursor(1);
            }
            KeyCode::Esc => {
                if !self.filter.is_empty() {
                    self.set_filter(String::new());
                } else if !self.marked.is_empty() {
                    self.marked.clear();
                } else if self.clipboard.take().is_some() {
                    self.status = Some(("Clipboard cleared".into(), false));
                } else {
                    self.status = None;
                }
            }
            KeyCode::Char('c') | KeyCode::Char('y') => self.do_action(Action::Copy),
            KeyCode::Char('x') => self.do_action(Action::Cut),
            KeyCode::Char('v') | KeyCode::Char('p') => self.do_action(Action::Paste),
            KeyCode::Char('D') => self.do_action(Action::Delete),
            KeyCode::Delete if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.do_action(Action::Delete)
            }
            KeyCode::Char('d') | KeyCode::Delete => self.do_action(Action::Trash),
            KeyCode::Char('r') | KeyCode::F(2) => self.do_action(Action::Rename),
            KeyCode::Char('n') => self.do_action(Action::NewDir),
            KeyCode::Char('.') => self.do_action(Action::ToggleHidden),
            KeyCode::Char('s') => self.do_action(Action::Sort),
            KeyCode::Char('?') | KeyCode::F(1) => self.do_action(Action::Help),
            KeyCode::F(5) => self.reload(None),
            KeyCode::Char('+') | KeyCode::Char('=') => self.zoom_by(1),
            KeyCode::Char('-') => self.zoom_by(-1),
            KeyCode::Char('t') => self.do_action(Action::View),
            KeyCode::Char('u') => self.do_action(Action::Disconnect),
            KeyCode::Char('o') => self.do_action(Action::DragOut),
            KeyCode::Char('z') => self.do_action(Action::Compress),
            KeyCode::Char('e') => self.do_action(Action::Extract),
            KeyCode::Char('i') => self.cycle_protocol(),
            KeyCode::Tab => self.do_action(Action::Preview),
            KeyCode::Char('/') => self.do_action(Action::Filter),
            KeyCode::Char('g') => self.do_action(Action::Goto),
            KeyCode::Char('b') => self.do_action(Action::Bookmarks),
            KeyCode::Char('B') => self.toggle_bookmark(),
            KeyCode::Char('~') => {
                if let Some(home) = dirs::home_dir() {
                    self.enter_dir(&home);
                }
            }
            _ => {}
        }
    }

    fn zoom_by(&mut self, delta: isize) {
        let (level, max) = if self.list_view {
            (&mut self.list_zoom, LIST_ZOOMS.len() - 1)
        } else {
            (&mut self.zoom, ZOOMS.len() - 1)
        };
        let new = (*level as isize + delta).clamp(0, max as isize) as usize;
        if new != *level {
            *level = new;
            self.reset_thumbs();
        }
    }

    pub fn set_list_view(&mut self, on: bool) {
        if on != self.list_view {
            self.list_view = on;
            self.scroll_row = 0;
            // Icons have a different size in each view.
            self.reset_thumbs();
        }
    }

    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
        self.reload(None);
        self.status = Some((format!("Sort: {}", self.sort.label()), false));
    }

    fn on_dialog_key(&mut self, key: KeyEvent) {
        let Some(d) = self.dialog.as_mut() else { return };
        let n = d.buttons.len();
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => self.set_dialog(None),
            KeyCode::Enter => {
                let a = d.buttons[d.focus].1.clone();
                self.activate(a);
            }
            KeyCode::Tab if d.path_input => {
                if let Some(text) = d.input.as_mut() {
                    *text = complete_path(text, &self.cwd);
                }
            }
            KeyCode::Char(c @ '1'..='9') if !d.items.is_empty() => {
                if let Some((_, a)) = d.items.get(c as usize - '1' as usize) {
                    let a = a.clone();
                    self.activate(a);
                }
            }
            KeyCode::Tab | KeyCode::Right => d.focus = (d.focus + 1) % n,
            KeyCode::BackTab | KeyCode::Left => d.focus = (d.focus + n - 1) % n,
            KeyCode::Backspace if d.input.is_some() => {
                if let Some(s) = d.input.as_mut() {
                    s.pop();
                }
            }
            KeyCode::Char(c) if d.input.is_some() => {
                if plain {
                    if let Some(s) = d.input.as_mut() {
                        s.push(c);
                    }
                }
            }
            KeyCode::Char('y') if n > 1 => {
                let a = d.buttons[0].1.clone();
                self.activate(a);
            }
            KeyCode::Char('n') if n > 1 => self.set_dialog(None),
            // Alerts and help: any key closes them.
            _ if n == 1 => self.set_dialog(None),
            _ => {}
        }
    }

    /// Text pasted into the terminal. Terminals deliver files dropped on
    /// them this way too, as a list of paths.
    pub fn on_paste(&mut self, text: &str) {
        let clean = || text.chars().filter(|c| !c.is_control());
        if let Some(d) = self.dialog.as_mut() {
            if let Some(s) = d.input.as_mut() {
                s.extend(clean());
            }
            return;
        }
        if self.filter_input {
            let mut f = self.filter.clone();
            f.extend(clean());
            self.set_filter(f);
            return;
        }
        let Some(paths) = dropped_paths(text) else { return };
        let mut lines = vec![format!(
            "Add {} to “{}”?",
            if paths.len() == 1 { "this item".to_string() } else { format!("these {}", count(paths.len())) },
            name_of(&self.cwd)
        )];
        lines.extend(limit(paths.iter().map(|p| format!("  {}", p.display())).collect()));
        self.set_dialog(Some(Dialog {
            title: "Dropped files".into(),
            lines,
            input: None,
            buttons: vec![
                ("Copy here".into(), DialogAction::Transfer { paths: paths.clone(), cut: false }),
                ("Move here".into(), DialogAction::Transfer { paths, cut: true }),
                ("Cancel".into(), DialogAction::Close),
            ],
            focus: 0,
            danger: false,
            items: Vec::new(),
            path_input: false,
        }));
    }

    pub fn on_mouse(&mut self, m: MouseEvent) {
        let at = |r: &Rect| {
            m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height
        };
        if self.dialog.is_some() {
            self.drag = None;
            if let MouseEventKind::Down(MouseButton::Left) = m.kind {
                let item = self.hits.dialog_items.iter().find(|(r, _)| at(r)).map(|h| h.1);
                if let Some(i) = item {
                    let a = self.dialog.as_ref().and_then(|d| d.items.get(i)).map(|x| x.1.clone());
                    if let Some(a) = a {
                        self.activate(a);
                    }
                    return;
                }
                let hit = self.hits.dialog_buttons.iter().find(|(r, _)| at(r)).map(|h| h.1);
                if let Some(i) = hit {
                    let a = self.dialog.as_ref().map(|d| d.buttons[i].1.clone());
                    if let Some(a) = a {
                        self.activate(a);
                    }
                }
            }
            return;
        }
        if self.preview_on {
            let in_preview = self.hits.preview.is_some_and(|r| at(&r));
            let text = self.preview_is_text();
            match m.kind {
                MouseEventKind::ScrollUp if text => return self.scroll_preview(-3),
                MouseEventKind::ScrollDown if text => return self.scroll_preview(3),
                MouseEventKind::ScrollUp => return self.move_cursor(-1),
                MouseEventKind::ScrollDown => return self.move_cursor(1),
                MouseEventKind::Down(MouseButton::Left) if in_preview => {
                    return self.toggle_preview();
                }
                _ => {}
            }
        }
        match m.kind {
            MouseEventKind::ScrollUp => self.scroll(-1),
            MouseEventKind::ScrollDown => self.scroll(1),
            MouseEventKind::Down(button) => {
                if let Some(idx) = self.hits.cells.iter().find(|(r, _)| at(r)).map(|h| h.1) {
                    let double = matches!(self.last_click, Some((t, i))
                        if i == idx && t.elapsed() < Duration::from_millis(450));
                    self.cursor = idx;
                    self.status = None;
                    match button {
                        MouseButton::Left if m.modifiers.contains(KeyModifiers::CONTROL) => {
                            self.toggle_mark(idx)
                        }
                        MouseButton::Left if double => {
                            self.last_click = None;
                            self.open_current();
                            return;
                        }
                        // A plain press may be the start of a drag: of everything
                        // marked if the item is marked, otherwise of the item alone.
                        MouseButton::Left => {
                            let path = self.entries[idx].path.clone();
                            let sources = if self.marked.contains(&path) {
                                self.targets()
                            } else {
                                vec![path]
                            };
                            self.drag = Some(Drag {
                                sources,
                                origin: idx,
                                active: false,
                                target: None,
                                copy: false,
                            });
                        }
                        MouseButton::Right => self.toggle_mark(idx),
                        MouseButton::Middle => {}
                    }
                    self.last_click = Some((Instant::now(), idx));
                    return;
                }
                if button != MouseButton::Left {
                    return;
                }
                if let Some(p) = self.hits.crumbs.iter().find(|(r, _)| at(r)).map(|h| h.1.clone()) {
                    if p != self.cwd {
                        self.enter_dir(&p);
                    }
                } else if let Some(sort) = self.hits.headers.iter().find(|(r, _)| at(r)).map(|h| h.1) {
                    self.set_sort(sort);
                } else if let Some(a) = self.hits.buttons.iter().find(|(r, _)| at(r)).map(|h| h.1) {
                    self.do_action(a);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let over = self.hits.cells.iter().find(|(r, _)| at(r)).map(|h| h.1);
                let crumb = self.hits.crumbs.iter().find(|(r, _)| at(r)).map(|h| h.1.clone());
                let copy = m.modifiers.contains(KeyModifiers::CONTROL);
                let Some(d) = self.drag.as_mut() else { return };
                if over != Some(d.origin) {
                    d.active = true;
                }
                d.copy = copy;
                // Valid targets: another folder in view, or a part of the path.
                d.target = over
                    .and_then(|i| self.entries.get(i))
                    .filter(|e| e.is_dir && !d.sources.contains(&e.path))
                    .map(|e| e.path.clone())
                    .or(crumb.filter(|p| *p != self.cwd));
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some(d) = self.drag.take() else { return };
                if let (true, Some(target)) = (d.active, d.target) {
                    let copy = m.modifiers.contains(KeyModifiers::CONTROL);
                    self.transfer(d.sources, target, !copy, false);
                }
            }
            _ => {}
        }
    }
}

/// Paths of files dropped on the terminal, which arrive as pasted text: one
/// or more absolute paths or `file://` URIs, separated by spaces or newlines
/// and possibly quoted. None if the text is anything else.
fn dropped_paths(text: &str) -> Option<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let tokens = if line.starts_with("file://") || Path::new(line).is_absolute() && Path::new(line).exists() {
            vec![line.to_string()]
        } else {
            shell_split(line)
        };
        for token in tokens {
            let path = match token.strip_prefix("file://") {
                // file://host/path: skip the (usually empty) host.
                Some(rest) => PathBuf::from(percent_decode(&rest[rest.find('/')?..])),
                None => PathBuf::from(token),
            };
            if !path.is_absolute() || std::fs::symlink_metadata(&path).is_err() {
                return None;
            }
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits a line the way a shell would: spaces separate words unless quoted
/// or escaped with a backslash.
fn shell_split(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    in_word = true;
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
}

/// A drag-and-drop helper on this system: looked up in PATH, then in cargo's
/// bin folder, which is often not in PATH.
fn find_drag_tool() -> Option<PathBuf> {
    let names = ["ripdrag", "dragon-drop", "dragon", "xdragon"];
    let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let cargo_bin = dirs::home_dir().map(|h| h.join(".cargo").join("bin"));
    path_dirs
        .iter()
        .chain(cargo_bin.iter())
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|candidate| fsops::access(candidate, libc::X_OK) && candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_text_is_parsed_into_paths() {
        let dir = std::env::temp_dir().join(format!("clils test {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a b.txt");
        let b = dir.join("c.txt");
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "").unwrap();
        let (sa, sb) = (a.to_str().unwrap(), b.to_str().unwrap());

        // One plain path per line, spaces and all.
        assert_eq!(dropped_paths(&format!("{sa}\n{sb}\n")), Some(vec![a.clone(), b.clone()]));
        // Shell-quoted and backslash-escaped, on one line.
        let escaped = sa.replace(' ', "\\ ");
        assert_eq!(dropped_paths(&format!("'{sa}' \"{sb}\"")), Some(vec![a.clone(), b.clone()]));
        assert_eq!(dropped_paths(&escaped), Some(vec![a.clone()]));
        // file:// URIs with percent-encoding and CRLF, as in a uri-list.
        let uri = format!("file://{}", sa.replace(' ', "%20"));
        assert_eq!(dropped_paths(&format!("{uri}\r\nfile://{sb}\r\n")), Some(vec![a.clone(), b.clone()]));
        // Ordinary pasted text is not a drop.
        assert_eq!(dropped_paths("hello world"), None);
        assert_eq!(dropped_paths(&format!("{sb} /no/such/file")), None);
        assert_eq!(dropped_paths(""), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Shortens long error lists so they fit in a dialog.
fn limit(mut v: Vec<String>) -> Vec<String> {
    const MAX: usize = 6;
    if v.len() > MAX {
        let extra = v.len() - MAX;
        v.truncate(MAX);
        v.push(format!("… and {extra} more"));
    }
    v
}

pub fn protocol_name(p: ProtocolType) -> &'static str {
    match p {
        ProtocolType::Halfblocks => "blocks",
        ProtocolType::Sixel => "sixel",
        ProtocolType::Kitty => "kitty",
        ProtocolType::Iterm2 => "iterm2",
    }
}

fn bookmarks_file() -> Option<PathBuf> {
    fsops::config_dir().map(|d| d.join("bookmarks"))
}

fn load_bookmarks() -> Vec<PathBuf> {
    bookmarks_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|s| s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default()
}

fn save_bookmarks(list: &[PathBuf]) -> std::io::Result<()> {
    let file = bookmarks_file()
        .ok_or_else(|| std::io::Error::other("no configuration folder available"))?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text: String = list.iter().map(|p| format!("{}\n", p.display())).collect();
    std::fs::write(file, text)
}

/// Resolves `~`, `~/x` and relative paths against `cwd`.
fn expand_path(text: &str, cwd: &Path) -> PathBuf {
    if let Some(home) = dirs::home_dir() {
        if text == "~" {
            return home;
        }
        if let Some(rest) = text.strip_prefix("~/") {
            return home.join(rest);
        }
    }
    cwd.join(text) // an absolute `text` replaces `cwd`
}

/// Tab completion for folder paths: extends the last component to the longest
/// prefix shared by the matching folders.
fn complete_path(text: &str, cwd: &Path) -> String {
    let (head, prefix) = match text.rfind('/') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        None => ("", text),
    };
    if head.is_empty() && prefix.starts_with('~') {
        return format!("{prefix}/");
    }
    let dir = if head.is_empty() { cwd.to_path_buf() } else { expand_path(head, cwd) };
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return text.to_string();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(prefix) && (prefix.starts_with('.') || !n.starts_with('.')))
        .collect();
    names.sort();
    let Some(first) = names.first() else {
        return text.to_string();
    };
    if names.len() == 1 {
        return format!("{head}{first}/");
    }
    let mut common = first.clone();
    for n in &names[1..] {
        let shared = common
            .char_indices()
            .zip(n.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map(|((i, a), _)| i + a.len_utf8())
            .unwrap_or(0);
        common.truncate(shared);
    }
    format!("{head}{common}")
}

/// First lines of a text file, or None if it looks binary or can't be read.
fn read_text(path: &Path) -> Option<Vec<String>> {
    use std::io::Read;
    const MAX_BYTES: u64 = 256 * 1024;
    const MAX_LINES: usize = 3000;
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() || buf.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    let text = String::from_utf8_lossy(&buf);
    // Mostly undecodable bytes means it is not text after all.
    if text.chars().filter(|c| *c == '\u{FFFD}').count() * 20 > text.chars().count() {
        return None;
    }
    Some(
        text.lines()
            .take(MAX_LINES)
            .map(|l| {
                l.replace('\t', "    ")
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect()
            })
            .collect(),
    )
}
