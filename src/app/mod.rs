mod dialogs;
pub mod i18n;
mod preview;
mod tablet_mode;
mod view;
pub use i18n::*;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use egui::{Color32, RichText};
use fluent_bundle::FluentValue;
use serde::{Deserialize, Serialize};
use suppaftp::FtpStream;

use crate::conn::{self, Connection, Kind, MountInfo};
use crate::ftp::{self, FtpConfig};
use crate::ops::{self, Item, Loc, Progress};
use crate::thumbs::{self, Thumbs};
use crate::util::*;
use crate::vault::Vault;
use crate::{archive, cloud, elevate, icons};

// ───────────────────────────── Plasma-Farbschema ─────────────────────────────

#[derive(Clone, Debug)]
pub(super) struct PlasmaPalette {
    pub is_dark: bool,
    pub window_bg: Color32,
    pub window_fg: Color32,
    pub view_bg: Color32,
    pub view_fg: Color32,
    pub accent: Color32,
    pub selection_fg: Color32,
    pub button_bg: Color32,
    pub button_fg: Color32,
}

fn parse_rgb(val: &str) -> Option<Color32> {
    let parts: Vec<u8> = val
    .split(',')
    .take(3)
    .filter_map(|p| p.trim().parse::<u8>().ok())
    .collect();
    if parts.len() == 3 {
        Some(Color32::from_rgb(parts[0], parts[1], parts[2]))
    } else {
        None
    }
}

pub(super) fn load_plasma_palette() -> Option<PlasmaPalette> {
    let home = dirs::home_dir()?;
    let path = home.join(".config/kdeglobals");
    let content = fs::read_to_string(path).ok()?;

    let mut sections: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut current_section = String::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current_section = line[1..line.len() - 1].trim().to_string();
            sections.entry(current_section.clone()).or_default();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            sections
            .entry(current_section.clone())
            .or_default()
            .insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    let get = |sec: &str, key: &str, fallback: Color32| -> Color32 {
        sections
        .get(sec)
        .and_then(|m| m.get(key))
        .and_then(|v| parse_rgb(v))
        .unwrap_or(fallback)
    };

    let window_bg = get("Colors:Window", "BackgroundNormal", Color32::from_rgb(29, 32, 37));
    let window_fg = get("Colors:Window", "ForegroundNormal", Color32::from_rgb(235, 238, 242));
    let view_bg = get("Colors:View", "BackgroundNormal", Color32::from_rgb(21, 23, 27));
    let view_fg = get("Colors:View", "ForegroundNormal", window_fg);
    let accent = get("Colors:Selection", "BackgroundNormal", Color32::from_rgb(61, 174, 233));
    let selection_fg = get("Colors:Selection", "ForegroundNormal", Color32::WHITE);
    let button_bg = get("Colors:Button", "BackgroundNormal", window_bg);
    let button_fg = get("Colors:Button", "ForegroundNormal", window_fg);

    let luma = 0.2126 * (window_bg.r() as f32)
    + 0.7152 * (window_bg.g() as f32)
    + 0.0722 * (window_bg.b() as f32);
    let is_dark = luma < 128.0;

    Some(PlasmaPalette {
        is_dark,
         window_bg,
         window_fg,
         view_bg,
         view_fg,
         accent,
         selection_fg,
         button_bg,
         button_fg,
    })
}

// ───────────────────────────── Typen ─────────────────────────────

#[derive(Clone)]
struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    size: u64,
    modified: Option<SystemTime>,
    hidden: bool,
    mode: Option<u32>,
}

impl Entry {
    fn item(&self) -> Item {
        Item { path: self.path.clone(), is_dir: self.is_dir }
    }
    fn exec(&self) -> bool {
        !self.is_dir && self.mode.map_or(false, |m| m & 0o111 != 0)
    }
    fn mtime(&self) -> u64 {
        self.modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Icons,
    Details,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
    Date,
    Kind,
}

#[derive(Clone, Copy)]
enum Cmd {
    Undo,
    TogglePreview,
    ToggleTablet,
    ToggleIconTheme,
    Open,
    OpenExternal,
    Run,
    RunTerminal,
    View,
    Cut,
    CopyClip,
    Paste,
    CopyOther,
    MoveOther,
    MkDir,
    NewFile,
    Rename,
    Delete,
    DeletePerm,
    Props,
    SelectAll,
    SelectNone,
    Invert,
    Refresh,
    Up,
    Back,
    Forward,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    ToggleDual,
    ToggleHidden,
    ToggleDark,
    TogglePlasma,
    ToggleInternal,
    ViewIcons,
    ViewDetails,
    SortBy(SortKey),
    Manager,
    PersistDialog,
    Disconnect,
    ExtractHere,
    ExtractTo,
    FocusPath,
    ConnectSaved(usize),
    ZipDialog,
    MountIso,
    TrashRestoreSelected,
    TrashRestoreAll,
    TrashEmpty,
}

enum Ev {
    Click { vi: usize, ctrl: bool, shift: bool },
    CtxSel(usize),
    Open(usize),
    Sort(SortKey),
    Cmd(Cmd),
    Background,
    Zoom(f32),
    DropMove { items: Vec<Item>, dst_dir: PathBuf },
    DropExternal { paths: Vec<PathBuf>, dst_dir: PathBuf },
}

#[derive(Clone, Copy)]
enum DevCmd {
    Umount,
    Persist,
    RemovePersist,
}

enum JobOut {
    Done,
    Fetched { path: PathBuf, view: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HashAlgo {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

enum AppMsg {
    JobDone(Result<JobOut, String>),
    NetDone { what: String, result: Result<Option<PathBuf>, String>, navigate: Option<usize> },
    Shares(Result<Vec<String>, String>),
    SearchDone { group: usize, tab_uid: u64, gen: u64, hits: Vec<PathBuf> },
    HashDone { path: PathBuf, algo: HashAlgo, result: Result<String, String> },
    /// Signal des externen Programms: Tablet-Modus an/aus.
    Tablet(bool),
}

#[derive(Clone, Copy, PartialEq)]
enum NameKind {
    Folder,
    File,
    Rename,
}

#[derive(Clone, Copy, PartialEq)]
enum VaultMode {
    Create,
    Unlock,
}

#[derive(Clone, Copy)]
enum VaultFor {
    Connect(usize),
    SaveMgr,
    Pick,
}

enum Dialog {
    Transfer { mv: bool, from: usize, items: Vec<Item> },
    Delete { g: usize, items: Vec<Item>, permanent: bool },
    Name { kind: NameKind, g: usize, old: Option<PathBuf>, text: String, focus: bool },
    Password { conn: Connection, g: usize, text: String, focus: bool },
    Vault { mode: VaultMode, purpose: VaultFor, text: String, text2: String, msg: String, focus: bool },
    Run { path: PathBuf },
    ExtractTo { archive: PathBuf, dest: String, subfolder: bool, focus: bool },
    Zip {
        g: usize,
        items: Vec<PathBuf>,
        name: String,
        focus: bool,
    },
}

struct JobHandle {
    title: String,
    prog: Arc<Progress>,
}

struct Manager {
    sel: Option<usize>,
    edit: Connection,
    shares: Vec<String>,
    remotes: Vec<String>,
    msg: String,
}

#[derive(Clone, Copy)]
enum MgrAct {
    New(Kind),
    Save,
    Duplicate,
    Delete,
    DeleteAt(usize),
    Connect,
    Persist,
    Unmount,
    RemovePersist,
    Discover,
    RefreshRemotes,
    CloudSetup,
}

enum ViewerKind {
    Text(String),
    Image,
    Binary,
}

struct Viewer {
    path: PathBuf,
    kind: ViewerKind,
    fit: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PropsTab {
    General,
    Permissions,
    Checksums,
    Details,
}

pub(super) struct Props {
    pub tab: PropsTab,
    pub name: String,
    pub edit_name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub disk_size: u64,
    pub items: Option<usize>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub mode: u32,
    pub edit_mode: u32,
    pub octal_input: String,
    pub owner_name: String,
    pub group_name: String,
    pub expected_hash: String,
    pub md5: Option<String>,
    pub sha1: Option<String>,
    pub sha256: Option<String>,
    pub sha512: Option<String>,
    pub hash_busy: Option<HashAlgo>,
    pub tags: Vec<String>,
    pub new_tag: String,
    pub comment: String,
    pub status_msg: String,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    dual: bool,
    details: bool,
    icon_size: f32,
    dark: bool,
    use_plasma: bool,
    show_hidden: bool,
    internal_open: bool,
    show_preview: bool,
    use_icon_theme: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            dual: false,
            details: false,
            icon_size: 88.0,
            dark: false,
            use_plasma: true,
            show_hidden: false,
            internal_open: true,
            show_preview: false,
            use_icon_theme: true,
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.json"))
}

fn load_settings() -> Settings {
    settings_path()
    .and_then(|p| fs::read_to_string(p).ok())
    .and_then(|s| serde_json::from_str(&s).ok())
    .unwrap_or_default()
}

// ───────────────────────────── xattr & Metadaten-Helfer ─────────────────────────────

pub(super) fn read_xattr_value(path: &Path, attr: &str) -> Option<String> {
    let out = Command::new("getfattr")
    .args(["-n", attr, "--only-values", "--absolute-names"])
    .arg(path)
    .output()
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

pub(super) fn write_xattr_value(path: &Path, attr: &str, value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        let _ = Command::new("setfattr")
        .args(["-x", attr])
        .arg(path)
        .output();
        return Ok(());
    }
    let out = Command::new("setfattr")
    .args(["-n", attr, "-v", trimmed])
    .arg(path)
    .output()
    .map_err(|e| format!("setfattr: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub(super) fn read_file_tags(path: &Path) -> Vec<String> {
    read_xattr_value(path, "user.xdg.tags")
    .map(|s| {
        s.split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
    })
    .unwrap_or_default()
}

fn lookup_owner_group(uid: u32, gid: u32) -> (String, String) {
    let user = Command::new("id")
    .args(["-un", &uid.to_string()])
    .output()
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| uid.to_string());

    let group = Command::new("getent")
    .args(["group", &gid.to_string()])
    .output()
    .ok()
    .filter(|o| o.status.success())
    .and_then(|o| {
        String::from_utf8_lossy(&o.stdout)
        .split(':')
        .next()
        .map(|s| s.trim().to_string())
    })
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| gid.to_string());

    (user, group)
}

// ───────────────────────────── Tab / Gruppe ─────────────────────────────

struct Tab {
    uid: u64,
    source: Loc,
    cwd: PathBuf,
    history: Vec<(Loc, PathBuf)>,
    hist_pos: usize,
    entries: Vec<Entry>,
    view: Vec<usize>,
    selected: HashSet<PathBuf>,
    cursor: usize,
    anchor: usize,
    sort_key: SortKey,
    sort_asc: bool,
    filter: String,
    path_edit: bool,
    path_text: String,
    focus_path: bool,
    scroll_to: bool,
    cols: usize,
    pub search_query: String,
    pub search_active: bool,
    pub search_hits: Vec<PathBuf>,
    pub searching: bool,
    pub search_gen: u64,
}

impl Tab {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Tab {
            uid: NEXT.fetch_add(1, Ordering::Relaxed),
            source: Loc::Local,
            cwd: PathBuf::from("/"),
            history: Vec::new(),
            hist_pos: 0,
            entries: Vec::new(),
            view: Vec::new(),
            selected: HashSet::new(),
            cursor: 0,
            anchor: 0,
            sort_key: SortKey::Name,
            sort_asc: true,
            filter: String::new(),
            path_edit: false,
            path_text: String::new(),
            focus_path: false,
            scroll_to: false,
            cols: 1,
            search_query: String::new(),
            search_active: false,
            search_hits: Vec::new(),
            searching: false,
            search_gen: 0,
        }
    }

    fn title(&self) -> String {
        match &self.source {
            Loc::Local => {
                if self.cwd == Path::new("/") {
                    "/".into()
                } else {
                    file_name(&self.cwd)
                }
            }
            Loc::Ftp(c) => {
                if self.cwd == Path::new("/") {
                    format!("ftp: {}", c.host)
                } else {
                    format!("ftp: {}", file_name(&self.cwd))
                }
            }
        }
    }

    fn cursor_entry(&self) -> Option<&Entry> {
        self.view.get(self.cursor).map(|&i| &self.entries[i])
    }

    fn rebuild(&mut self, show_hidden: bool) {
        let cur = self.cursor_entry().map(|e| e.path.clone());
        let q = self.filter.to_lowercase();
        let mut v: Vec<usize> = (0..self.entries.len())
        .filter(|&i| {
            let e = &self.entries[i];
            (show_hidden || !e.hidden) && (q.is_empty() || e.name.to_lowercase().contains(&q))
        })
        .collect();
        let (key, asc) = (self.sort_key, self.sort_asc);
        let entries = &self.entries;
        v.sort_by(|&a, &b| {
            let (ea, eb) = (&entries[a], &entries[b]);
            if ea.is_dir != eb.is_dir {
                return eb.is_dir.cmp(&ea.is_dir);
            }
            let by_name = || ea.name.to_lowercase().cmp(&eb.name.to_lowercase());
            let o = match key {
                SortKey::Name => by_name(),
                  SortKey::Size => ea.size.cmp(&eb.size),
                  SortKey::Date => ea.modified.cmp(&eb.modified),
                  SortKey::Kind => ext_lower(&ea.name).cmp(&ext_lower(&eb.name)),
            }
            .then_with(by_name);
            if asc { o } else { o.reverse() }
        });
        self.view = v;
        let pos = cur.and_then(|c| self.view.iter().position(|&i| self.entries[i].path == c));
        self.cursor = pos.unwrap_or(0).min(self.view.len().saturating_sub(1));
    }

    fn select_only(&mut self, vi: usize) {
        if let Some(&i) = self.view.get(vi) {
            self.selected.clear();
            self.selected.insert(self.entries[i].path.clone());
            self.cursor = vi;
            self.anchor = vi;
        }
    }

    fn toggle(&mut self, vi: usize) {
        if let Some(&i) = self.view.get(vi) {
            let p = self.entries[i].path.clone();
            if !self.selected.remove(&p) {
                self.selected.insert(p);
            }
            self.cursor = vi;
            self.anchor = vi;
        }
    }

    fn select_range(&mut self, a: usize, b: usize) {
        let (lo, hi) = (a.min(b), a.max(b));
        self.selected.clear();
        for vi in lo..=hi {
            if let Some(&i) = self.view.get(vi) {
                self.selected.insert(self.entries[i].path.clone());
            }
        }
        self.cursor = b;
    }

    fn selection(&self) -> Vec<&Entry> {
        self.view
        .iter()
        .map(|&i| &self.entries[i])
        .filter(|e| self.selected.contains(&e.path))
        .collect()
    }

    fn targets(&self) -> Vec<Item> {
        self.selection().into_iter().map(|e| e.item()).collect()
    }
}

struct Group {
    tabs: Vec<Tab>,
    cur: usize,
}

// ───────────────────────────── Hilfsfunktionen ─────────────────────────────

fn read_entries(dir: &Path, i18n: &I18n) -> Result<Vec<Entry>, String> {
    match fs::read_dir(dir) {
        Ok(rd) => {
            let mut v = Vec::new();
            for de in rd.flatten() {
                let path = de.path();
                let name = de.file_name().to_string_lossy().to_string();
                let meta = fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path));
                let (is_dir, size, modified, mode) = match meta {
                    Ok(m) => (
                        m.is_dir(),
                              if m.is_dir() { 0 } else { m.len() },
                                  m.modified().ok(),
                              Some(m.permissions().mode()),
                    ),
                    Err(_) => (false, 0, None, None),
                };
                v.push(Entry { hidden: name.starts_with('.'), name, path, is_dir, size, modified, mode });
            }
            Ok(v)
        }
        Err(e) if elevate::is_perm(&e) => {
            let raw = elevate::list_dir(dir)?;
            Ok(raw
            .into_iter()
            .map(|r| Entry {
                hidden: r.name.starts_with('.'),
                 path: dir.join(&r.name),
                 name: r.name,
                 is_dir: r.is_dir,
                 size: if r.is_dir { 0 } else { r.size },
                 modified: r.modified,
                 mode: Some(r.mode),
            })
            .collect())
        }
        Err(e) => {
            let err_s = e.to_string();
            Err(i18n.tf("err-open-dir", &[("err", FluentValue::from(err_s.as_str()))]))
        }
    }
}

fn is_text_ext(name: &str) -> bool {
    matches!(
        ext_lower(name).as_str(),
             "txt" | "md" | "log" | "csv" | "ini" | "cfg" | "conf" | "json" | "xml" | "yaml" | "yml" | "toml" | "rs" | "py"
             | "js" | "ts" | "c" | "h" | "cpp" | "hpp" | "java" | "go" | "html" | "css" | "sh" | "php" | "tex" | "srt"
             | "service" | "rst" | "sql" | "lua" | "bat" | "env"
    )
}

fn is_viewable_image(name: &str) -> bool {
    thumbs::is_image(name) || ext_lower(name) == "svg"
}

fn push_undo(stack: &Arc<std::sync::Mutex<Vec<ops::UndoOp>>>, op: ops::UndoOp) {
    if let Ok(mut u) = stack.lock() {
        u.push(op);
        if u.len() > 20 {
            u.remove(0);
        }
    }
}

/// Größere Bedienelemente für Touch (Tablet-Modus); `false` stellt die Normalwerte wieder her.
fn tablet_style(ctx: &egui::Context, on: bool) {
    ctx.style_mut(|s| {
        if on {
            s.spacing.item_spacing = egui::vec2(12.0, 10.0);
            s.spacing.button_padding = egui::vec2(16.0, 10.0);
            s.spacing.interact_size.y = 44.0;
        } else {
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(10.0, 5.0);
            s.spacing.interact_size.y = 26.0;
        }
    });
}

fn apply_theme(ctx: &egui::Context, dark: bool, use_plasma: bool) -> Color32 {
    let plasma = if use_plasma { load_plasma_palette() } else { None };
    let accent = plasma.as_ref().map(|p| p.accent).unwrap_or_else(|| Color32::from_rgb(0, 120, 212));

    let mut v = if let Some(ref p) = plasma {
        let mut vis = if p.is_dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        vis.panel_fill = p.window_bg;
        vis.window_fill = p.window_bg;
        vis.extreme_bg_color = p.view_bg;
        vis.faint_bg_color = p.window_bg;
        vis.override_text_color = Some(p.window_fg);

        vis.selection.bg_fill = p.accent.gamma_multiply(0.35);
        vis.selection.stroke = egui::Stroke::new(1.0_f32, p.accent);

        vis.widgets.inactive.bg_fill = p.button_bg;
        vis.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, p.button_fg);
        vis.widgets.hovered.bg_fill = p.accent.gamma_multiply(0.22);
        vis.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, p.view_fg);
        vis.widgets.active.bg_fill = p.accent.gamma_multiply(0.45);
        vis.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, p.selection_fg);
        vis
    } else {
        let mut vis = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        vis.selection.bg_fill = if dark { Color32::from_rgb(0, 70, 130) } else { Color32::from_rgb(204, 228, 247) };
        vis.selection.stroke = egui::Stroke::new(1.0_f32, accent);
        if !dark {
            vis.panel_fill = Color32::from_rgb(249, 250, 252);
        }
        vis
    };

    v.hyperlink_color = accent;
    let r = egui::Rounding::same(6.0);
    v.widgets.noninteractive.rounding = r;
    v.widgets.inactive.rounding = r;
    v.widgets.hovered.rounding = r;
    v.widgets.active.rounding = r;
    v.widgets.open.rounding = r;
    v.window_rounding = egui::Rounding::same(10.0);

    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
    });

    accent
}

fn item(ui: &mut egui::Ui, label: &str, enabled: bool, out: &mut Option<Cmd>, cmd: Cmd) {
    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
        *out = Some(cmd);
        ui.close_menu();
    }
}

// ───────────────────────────── Anwendung ─────────────────────────────

pub struct ExplorerApp {
    ctx: egui::Context,
    /// Tablet-Modus (per Signal von außen); steuert die Touch-Bedienung.
    tablet: bool,
    /// Aktueller Zeiger-Druck kommt von einem Touchscreen.
    touch_active: bool,
    touch_end_pending: bool,
    /// Ein System-Drag ist zu Ende → Ansicht neu laden (Ziel kann Dateien verschoben haben).
    dnd_reload: bool,
    groups: [Group; 2],
    active: usize,
    dual: bool,
    view_mode: ViewMode,
    icon_size: f32,
    show_hidden: bool,
    dark: bool,
    use_plasma: bool,
    accent: Color32,
    internal_open: bool,

    ftp_streams: HashMap<String, FtpStream>,
    connections: Vec<Connection>,
    vault: Vault,
    mounts: Vec<MountInfo>,
    mounts_at: Instant,
    thumbs: Thumbs,

    clipboard: Vec<Item>,
    clip_cut: bool,
    /// Verschiebe-Verlauf für STRG+Z (jeweils eine Operation = ein Eintrag).
    undo: Arc<std::sync::Mutex<Vec<ops::UndoOp>>>,
    tablet_applied: bool,
    dialog_was_open: bool,
    clip_src: Loc,

    dialog: Option<Dialog>,
    mgr: Option<Manager>,
    job: Option<JobHandle>,
    viewer: Option<Viewer>,
    show_preview: bool,
    preview: Option<preview::PreviewData>,
    props: Option<Props>,
    status: String,
    tab_pressed: bool,
    text_focus: bool,
    text_focus_next: bool,

    tx: Sender<AppMsg>,
    rx: Receiver<AppMsg>,

    pub i18n: I18n,
    pub settings_open: bool,
    pub lang_override: Option<String>,
    pub draft_lang_override: Option<String>,
}

impl ExplorerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let st = load_settings();
        if let Some(d) = crate::util::config_dir() {
            eprintln!(
                "[K⁴²] Konfigurationsordner: {} (Einstellungen: {}, Verbindungen: {}, Tresor: {})",
                d.display(),
                d.join("settings.json").exists(),
                d.join("connections.json").exists(),
                d.join("vault.json").exists()
            );
        }
        icons::set_use_theme(st.use_icon_theme);
        let accent = apply_theme(&cc.egui_ctx, st.dark, st.use_plasma);
        let (tx, rx) = channel();
        tablet_mode::start_tablet_mode_watcher(tx.clone(), cc.egui_ctx.clone(), AppMsg::Tablet);
        {
            use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
            if let (Ok(d), Ok(w)) = (cc.display_handle(), cc.window_handle()) {
                // Wayland: echter System-Drag; unter X11 liefert das `false` (kein System-Drag).
                crate::wayland_dnd::init(d.as_raw(), w.as_raw(), cc.egui_ctx.clone());
            }
        }
        let mk = || Group { tabs: vec![Tab::new()], cur: 0 };
        let lang_override: Option<String> = None;
        let i18n = I18n::new(lang_override.as_deref());
        let mut app = ExplorerApp {
            ctx: cc.egui_ctx.clone(),
            tablet: tablet_mode::read_tablet_mode_file().unwrap_or(false),
            touch_active: false,
            touch_end_pending: false,
            dnd_reload: false,
            groups: [mk(), mk()],
            active: 0,
            dual: st.dual,
            view_mode: if st.details { ViewMode::Details } else { ViewMode::Icons },
            icon_size: st.icon_size.clamp(40.0, 160.0),
            show_hidden: st.show_hidden,
            show_preview: st.show_preview,
            preview: None,
            dark: st.dark,
            use_plasma: st.use_plasma,
            accent,
            internal_open: st.internal_open,
            ftp_streams: HashMap::new(),
            connections: conn::load_connections(),
            vault: Vault::load(),
            mounts: conn::read_mounts(),
            mounts_at: Instant::now(),
            thumbs: Thumbs::new(&cc.egui_ctx),
            clipboard: Vec::new(),
            clip_cut: false,
            undo: Arc::new(std::sync::Mutex::new(Vec::new())),
            tablet_applied: false,
            dialog_was_open: false,
            clip_src: Loc::Local,
            dialog: None,
            mgr: None,
            job: None,
            viewer: None,
            props: None,
            status: String::new(),
            tab_pressed: false,
            text_focus: false,
            text_focus_next: false,
            tx,
            rx,
            i18n,
            settings_open: false,
            lang_override,
            draft_lang_override: None,
        };
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let first = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| home.clone());
        let second = dirs::download_dir().filter(|p| p.is_dir()).unwrap_or(home);
        app.goto(0, Loc::Local, first, true, None);
        app.goto(1, Loc::Local, second, true, None);
        app
    }

    fn save_settings(&self) {
        let st = Settings {
            dual: self.dual,
            details: self.view_mode == ViewMode::Details,
            icon_size: self.icon_size,
            dark: self.dark,
            use_plasma: self.use_plasma,
            show_hidden: self.show_hidden,
            internal_open: self.internal_open,
            show_preview: self.show_preview,
            use_icon_theme: icons::use_theme(),
        };
        if let (Some(p), Ok(json)) = (settings_path(), serde_json::to_string_pretty(&st)) {
            if let Some(d) = p.parent() {
                let _ = fs::create_dir_all(d);
            }
            let _ = fs::write(p, json);
        }
    }

    fn refresh_theme(&mut self) {
        self.accent = apply_theme(&self.ctx, self.dark, self.use_plasma);
    }

    pub(super) fn refresh_mounts(&mut self) {
        self.mounts = conn::read_mounts();
        self.mounts_at = Instant::now();
    }

    pub(super) fn open_props_for_path(&mut self, path: PathBuf) {
        let Ok(meta) = fs::symlink_metadata(&path) else { return };
        let is_dir = meta.is_dir();
        let (size, items) = if is_dir {
            let (s, n) = dir_stats(&path);
            (s, Some(n))
        } else {
            (meta.len(), None)
        };
        let disk_size = meta.blocks() * 512;
        let mode = meta.permissions().mode();
        let (owner_name, group_name) = lookup_owner_group(meta.uid(), meta.gid());
        let tags = read_file_tags(&path);
        let comment = read_xattr_value(&path, "user.xdg.comment").unwrap_or_default();
        let name = file_name(&path);

        self.props = Some(Props {
            tab: PropsTab::General,
            edit_name: name.clone(),
                          name,
                          path,
                          is_dir,
                          size,
                          disk_size,
                          items,
                          modified: meta.modified().ok(),
                          accessed: meta.accessed().ok(),
                          created: meta.created().ok(),
                          mode,
                          edit_mode: mode & 0o7777,
                          octal_input: format!("{:04o}", mode & 0o7777),
                          owner_name,
                          group_name,
                          expected_hash: String::new(),
                          md5: None,
                          sha1: None,
                          sha256: None,
                          sha512: None,
                          hash_busy: None,
                          tags,
                          new_tag: String::new(),
                          comment,
                          status_msg: String::new(),
        });
    }

    pub(super) fn compute_hash(&mut self, path: PathBuf, algo: HashAlgo) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let bin = match algo {
                HashAlgo::Md5 => "md5sum",
                HashAlgo::Sha1 => "sha1sum",
                HashAlgo::Sha256 => "sha256sum",
                HashAlgo::Sha512 => "sha512sum",
            };
            let result = match Command::new(bin).arg(&path).output() {
                Ok(out) if out.status.success() => {
                    let s = String::from_utf8_lossy(&out.stdout);
                    let hash = s.split_whitespace().next().unwrap_or("").to_string();
                    if hash.is_empty() {
                        Err("Leere Ausgabe".to_string())
                    } else {
                        Ok(hash)
                    }
                }
                Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
                           Err(e) => Err(format!("{bin}: {e}")),
            };
            let _ = tx.send(AppMsg::HashDone { path, algo, result });
            ctx.request_repaint();
        });
    }

    pub(super) fn start_search(&mut self, g: usize) {
        let cur = self.groups[g].cur;
        let show_hidden = self.show_hidden;
        let (tab_uid, query, cwd, is_local, next_gen) = {
            let t = &mut self.groups[g].tabs[cur];
            t.search_gen = t.search_gen.wrapping_add(1);
            let q = t.search_query.trim().to_string();
            if q.is_empty() {
                t.search_active = false;
                t.searching = false;
                t.search_hits.clear();
                return;
            }
            t.search_active = true;
            t.searching = true;
            t.search_hits.clear();
            (t.uid, q, t.cwd.clone(), t.source == Loc::Local, t.search_gen)
        };

        if !is_local {
            let t = &mut self.groups[g].tabs[cur];
            t.searching = false;
            return;
        }

        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let needle = query.to_lowercase();
            let mut hits = Vec::new();
            view::collect_search_matches(&cwd, &needle, show_hidden, 0, 5, &mut hits, 300);
            let _ = tx.send(AppMsg::SearchDone {
                group: g,
                tab_uid,
                gen: next_gen,
                hits,
            });
            ctx.request_repaint();
        });
    }

    fn t(&self, g: usize) -> &Tab {
        let gr = &self.groups[g];
        &gr.tabs[gr.cur]
    }

    fn t_mut(&mut self, g: usize) -> &mut Tab {
        let gr = &mut self.groups[g];
        let c = gr.cur;
        &mut gr.tabs[c]
    }

    fn ftp_stream(&mut self, cfg: &FtpConfig) -> Result<&mut FtpStream, String> {
        let key = cfg.key();
        if !self.ftp_streams.contains_key(&key) {
            let s = ftp::connect(cfg)?;
            self.ftp_streams.insert(key.clone(), s);
        }
        Ok(self.ftp_streams.get_mut(&key).unwrap())
    }

    fn ftp_list(&mut self, cfg: &FtpConfig, dir: &str) -> Result<Vec<ftp::RemoteEntry>, String> {
        let key = cfg.key();
        let mut last_err = String::new();
        for _ in 0..2 {
            let res = {
                let s = self.ftp_stream(cfg)?;
                ftp::list(s, dir)
            };
            match res {
                Ok(v) => return Ok(v),
                Err(e) => {
                    self.ftp_streams.remove(&key);
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    fn list_dir(&mut self, source: &Loc, path: &Path) -> Result<Vec<Entry>, String> {
        match source {
            Loc::Local => read_entries(path, &self.i18n),
            Loc::Ftp(cfg) => {
                let dir = path.to_string_lossy().to_string();
                let list = self.ftp_list(cfg, &dir)?;
                Ok(list
                .into_iter()
                .map(|e| Entry {
                    hidden: e.name.starts_with('.'),
                     path: path.join(&e.name),
                     name: e.name,
                     is_dir: e.is_dir,
                     size: e.size,
                     modified: e.modified,
                     mode: None,
                })
                .collect())
            }
        }
    }

    fn goto(&mut self, g: usize, source: Loc, path: PathBuf, push: bool, focus: Option<String>) {
        match self.list_dir(&source, &path) {
            Err(e) => self.status = e,
            Ok(entries) => {
                let show = self.show_hidden;
                let t = self.t_mut(g);
                if push {
                    if !t.history.is_empty() {
                        t.history.truncate(t.hist_pos + 1);
                    }
                    let new = (source.clone(), path.clone());
                    if t.history.last() != Some(&new) {
                        t.history.push(new);
                    }
                    t.hist_pos = t.history.len() - 1;
                }
                t.source = source;
                t.cwd = path;
                t.entries = entries;
                t.selected.clear();
                t.filter.clear();
                t.search_active = false;
                t.searching = false;
                t.search_hits.clear();
                t.view.clear();
                t.cursor = 0;
                t.anchor = 0;
                t.rebuild(show);
                if let Some(name) = focus {
                    let pos = t.view.iter().position(|&ix| t.entries[ix].name == name);
                    if let Some(i) = pos {
                        t.select_only(i);
                    }
                }
                t.scroll_to = true;
                t.path_edit = false;
                self.status.clear();
            }
        }
    }

    fn reload(&mut self, g: usize) {
        let (src, mut cwd, focus, sel) = {
            let t = self.t(g);
            (t.source.clone(), t.cwd.clone(), t.cursor_entry().map(|e| e.name.clone()), t.selected.clone())
        };
        if src == Loc::Local {
            while !cwd.is_dir() {
                match cwd.parent() {
                    Some(p) => cwd = p.to_path_buf(),
                    None => break,
                }
            }
        }
        self.goto(g, src, cwd, false, focus);
        let t = self.t_mut(g);
        let existing: HashSet<PathBuf> = t.entries.iter().map(|e| e.path.clone()).collect();
        t.selected = sel.into_iter().filter(|p| existing.contains(p)).collect();
        t.scroll_to = false;
    }

    fn reload_all(&mut self) {
        self.mounts = conn::read_mounts();
        self.mounts_at = Instant::now();
        if self.use_plasma {
            self.refresh_theme();
        }
        self.reload(0);
        self.reload(1);
    }

    fn go_up(&mut self, g: usize) {
        let (src, cwd) = (self.t(g).source.clone(), self.t(g).cwd.clone());
        if let Some(parent) = cwd.parent() {
            let focus = cwd.file_name().map(|n| n.to_string_lossy().to_string());
            self.goto(g, src, parent.to_path_buf(), true, focus);
        }
    }

    fn go_history(&mut self, g: usize, back: bool) {
        let t = self.t(g);
        let target = if back {
            if t.hist_pos == 0 {
                return;
            }
            t.hist_pos - 1
        } else {
            if t.hist_pos + 1 >= t.history.len() {
                return;
            }
            t.hist_pos + 1
        };
        let (src, path) = t.history[target].clone();
        self.t_mut(g).hist_pos = target;
        self.goto(g, src, path, false, None);
    }

    fn go_address(&mut self, g: usize, text: &str) {
        let t = text.trim();
        let src = self.t(g).source.clone();
        match src {
            Loc::Ftp(_) => self.goto(g, src, PathBuf::from(t), true, None),
            Loc::Local => {
                let expanded = if let Some(rest) = t.strip_prefix('~') {
                    dirs::home_dir()
                    .map(|h| h.join(rest.trim_start_matches('/')))
                    .unwrap_or_else(|| PathBuf::from(t))
                } else {
                    PathBuf::from(t)
                };
                let p = fs::canonicalize(&expanded).unwrap_or(expanded);
                if p.is_dir() {
                    self.goto(g, Loc::Local, p, true, None);
                } else {
                    self.status = self.i18n.tf("err-path-not-found", &[("path", FluentValue::from(t))]);
                }
            }
        }
    }

    fn move_cursor(&mut self, g: usize, delta: isize, extend: bool) {
        let t = self.t_mut(g);
        if t.view.is_empty() {
            return;
        }
        let max = t.view.len() as isize - 1;
        let new = (t.cursor as isize + delta).clamp(0, max) as usize;
        if extend {
            let a = t.anchor;
            t.select_range(a, new);
        } else {
            t.select_only(new);
        }
        t.scroll_to = true;
    }

    fn new_tab(&mut self, g: usize) {
        let (src, cwd) = (self.t(g).source.clone(), self.t(g).cwd.clone());
        let mut nt = Tab::new();
        nt.sort_key = self.t(g).sort_key;
        nt.sort_asc = self.t(g).sort_asc;
        self.groups[g].tabs.push(nt);
        self.groups[g].cur = self.groups[g].tabs.len() - 1;
        self.goto(g, src, cwd, true, None);
    }

    fn close_tab(&mut self, g: usize, i: usize) {
        let gr = &mut self.groups[g];
        if gr.tabs.len() <= 1 || i >= gr.tabs.len() {
            return;
        }
        gr.tabs.remove(i);
        if gr.cur >= gr.tabs.len() {
            gr.cur = gr.tabs.len() - 1;
        } else if gr.cur > i {
            gr.cur -= 1;
        }
        self.reload(g);
    }

    fn switch_tab(&mut self, g: usize, i: usize) {
        if i < self.groups[g].tabs.len() && i != self.groups[g].cur {
            self.groups[g].cur = i;
            self.reload(g);
        }
    }

    fn open_cursor(&mut self, g: usize) {
        let Some(e) = self.t(g).cursor_entry().cloned() else { return };
        self.open_entry(g, &e);
    }

    fn open_entry(&mut self, g: usize, e: &Entry) {
        if e.is_dir {
            let src = self.t(g).source.clone();
            self.goto(g, src, e.path.clone(), true, None);
            return;
        }
        match self.t(g).source.clone() {
            Loc::Local => self.open_local(&e.path),
            Loc::Ftp(cfg) => {
                let remote = e.path.to_string_lossy().to_string();
                let view = self.internal_open && (is_viewable_image(&e.name) || is_text_ext(&e.name));
                let title = self.i18n.tf("job-loading", &[("name", FluentValue::from(e.name.as_str()))]);
                self.start_job(title, move |p| {
                    let path = ops::fetch_to_temp(&cfg, &remote, p)?;
                    Ok(JobOut::Fetched { path, view })
                });
            }
        }
    }

    fn open_local(&mut self, path: &Path) {
        let name = file_name(path);
        if is_runnable(path) {
            self.dialog = Some(Dialog::Run { path: path.to_path_buf() });
        } else if self.internal_open && (is_viewable_image(&name) || is_text_ext(&name)) {
            self.view_file(path);
        } else if let Err(e) = open_external(path) {
            self.status = e;
        }
    }

    fn run_file(&mut self, path: &Path, terminal: bool) {
        let dir = path.parent().unwrap_or(Path::new("/")).to_path_buf();
        let name = file_name(path);
        let res = if terminal {
            spawn_in_terminal(&path.to_string_lossy(), &[])
        } else if ext_lower(&name) == "desktop" {
            spawn_detached(Command::new("gio").arg("launch").arg(path)).map_err(|e| format!("gio launch: {e}"))
        } else {
            spawn_detached(Command::new(path).current_dir(dir)).map_err(|e| format!("{}: {e}", path.display()))
        };
        match res {
            Ok(()) => self.status = self.i18n.tf("launched-file", &[("name", FluentValue::from(name.as_str()))]),
            Err(e) => self.status = e,
        }
    }

    fn view_cmd(&mut self, g: usize) {
        let Some(e) = self.t(g).cursor_entry().cloned() else { return };
        if e.is_dir {
            return;
        }
        match self.t(g).source.clone() {
            Loc::Local => self.view_file(&e.path),
            Loc::Ftp(cfg) => {
                let remote = e.path.to_string_lossy().to_string();
                let title = self.i18n.tf("job-loading", &[("name", FluentValue::from(e.name.as_str()))]);
                self.start_job(title, move |p| {
                    let path = ops::fetch_to_temp(&cfg, &remote, p)?;
                    Ok(JobOut::Fetched { path, view: true })
                });
            }
        }
    }

    fn view_file(&mut self, path: &Path) {
        let name = file_name(path);
        if is_viewable_image(&name) {
            self.viewer = Some(Viewer { path: path.to_path_buf(), kind: ViewerKind::Image, fit: true });
            return;
        }
        let mut buf = Vec::new();
        let read = fs::File::open(path).and_then(|f| f.take(1 << 20).read_to_end(&mut buf).map(|_| ()));
        let res: Result<(), String> = match read {
            Ok(()) => Ok(()),
            Err(e) if elevate::is_perm(&e) => elevate::read_head(path, 1 << 20).map(|b| buf = b),
            Err(e) => Err(format!("{}: {e}", path.display())),
        };
        match res {
            Ok(()) => {
                let binary = buf.iter().take(8000).any(|&b| b == 0);
                let kind = if binary {
                    ViewerKind::Binary
                } else {
                    ViewerKind::Text(String::from_utf8_lossy(&buf).to_string())
                };
                self.viewer = Some(Viewer { path: path.to_path_buf(), kind, fit: true });
            }
            Err(e) => self.status = e,
        }
    }

    fn viewer_step(&mut self, delta: i32) {
        let Some(v) = &self.viewer else { return };
        if !matches!(v.kind, ViewerKind::Image) {
            return;
        }
        let cur = v.path.clone();
        let imgs: Vec<PathBuf> = self
        .t(self.active)
        .view
        .iter()
        .map(|&i| &self.t(self.active).entries[i])
        .filter(|e| !e.is_dir && is_viewable_image(&e.name))
        .map(|e| e.path.clone())
        .collect();
        let Some(pos) = imgs.iter().position(|p| *p == cur) else { return };
        let n = imgs.len() as i32;
        let next = ((pos as i32 + delta) % n + n) % n;
        self.ctx.forget_image(&format!("file://{}", cur.display()));
        if let Some(v) = &mut self.viewer {
            v.path = imgs[next as usize].clone();
        }
    }

    fn close_viewer(&mut self) {
        if let Some(v) = self.viewer.take() {
            if matches!(v.kind, ViewerKind::Image) {
                self.ctx.forget_image(&format!("file://{}", v.path.display()));
            }
        }
    }

    fn start_job<F>(&mut self, title: String, work: F)
    where
    F: FnOnce(&Progress) -> Result<JobOut, String> + Send + 'static,
    {
        if self.job.is_some() {
            self.status = self.i18n.t("err-job-running");
            return;
        }
        let prog = Progress::with_texts(self.op_texts());
        let p2 = prog.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r = work(&p2);
            let _ = tx.send(AppMsg::JobDone(r));
            ctx.request_repaint();
        });
        self.job = Some(JobHandle { title, prog });
    }

    fn spawn_net<F>(&mut self, what: String, navigate: Option<usize>, f: F)
    where
    F: FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
    {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.status = format!("{what} …");
        let w = what.clone();
        std::thread::spawn(move || {
            let result = f();
            let _ = tx.send(AppMsg::NetDone { what: w, result, navigate });
            ctx.request_repaint();
        });
    }

    fn poll_msgs(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                AppMsg::Tablet(on) => {
                    self.tablet = on;
                }
                AppMsg::JobDone(r) => {
                    self.job = None;
                    let mut msg = String::new();
                    match r {
                        Ok(JobOut::Done) => msg = self.i18n.t("job-done"),
                        Ok(JobOut::Fetched { path, view }) => {
                            if view {
                                self.view_file(&path);
                            } else if let Err(e) = open_external(&path) {
                                msg = e;
                            }
                        }
                        Err(e) => msg = e,
                    }
                    self.reload_all();
                    self.status = msg;
                }
                AppMsg::NetDone { what, result, navigate } => {
                    let msg = match result {
                        Ok(path) => {
                            self.mounts = conn::read_mounts();
                            if let (Some(g), Some(p)) = (navigate, path) {
                                self.goto(g, Loc::Local, p, true, None);
                            }
                            format!("{what}: OK")
                        }
                        Err(e) => format!("{what}: {e}"),
                    };
                    self.reload_all();
                    self.status = msg.clone();
                    if let Some(m) = &mut self.mgr {
                        m.msg = msg;
                    }
                }
                AppMsg::Shares(r) => {
                    if let Some(m) = &mut self.mgr {
                        match r {
                            Ok(v) => {
                                m.msg = self.i18n.tf("conn-shares-found", &[("count", FluentValue::from(v.len()))]);
                                m.shares = v;
                            }
                            Err(e) => {
                                m.msg = e;
                                m.shares.clear();
                            }
                        }
                    }
                }
                AppMsg::SearchDone { group, tab_uid, gen, hits } => {
                    if let Some(tab) = self.groups.get_mut(group).and_then(|gr| gr.tabs.iter_mut().find(|t| t.uid == tab_uid)) {
                        if tab.search_gen == gen {
                            tab.searching = false;
                            tab.search_hits = hits;
                        }
                    }
                }
                AppMsg::HashDone { path, algo, result } => {
                    if let Some(p) = &mut self.props {
                        if p.path == path {
                            p.hash_busy = None;
                            match result {
                                Ok(h) => match algo {
                                    HashAlgo::Md5 => p.md5 = Some(h),
                                    HashAlgo::Sha1 => p.sha1 = Some(h),
                                    HashAlgo::Sha256 => p.sha256 = Some(h),
                                    HashAlgo::Sha512 => p.sha512 = Some(h),
                                },
                                Err(e) => p.status_msg = e,
                            }
                        }
                    }
                }
            }
        }
    }

    fn clip_set(&mut self, cut: bool) {
        let g = self.active;
        let items = self.t(g).targets();
        if items.is_empty() {
            return;
        }
        let key = if cut { "clip-cut" } else { "clip-copied" };
        self.status = self.i18n.tf(key, &[("count", FluentValue::from(items.len()))]);
        self.clip_src = self.t(g).source.clone();
        self.clipboard = items;
        self.clip_cut = cut;
    }

    /// Kopieren/Verschieben im Hintergrund; lokale Verschiebungen landen im Rückgängig-Verlauf.
    fn start_copy_job(&mut self, title: String, src: Loc, items: Vec<Item>, dst: Loc, dir: PathBuf, mv: bool) {
        let undo = self.undo.clone();
        self.start_job(title, move |p| {
            let mut log = Vec::new();
            let r = ops::copy_items_logged(&src, &items, &dst, &dir, mv, p, &mut log);
            if mv && !log.is_empty() {
                push_undo(&undo, ops::UndoOp::Moves(log));
            }
            r?;
            Ok(JobOut::Done)
        });
    }

    /// Übersetzte Texte für `ops` (läuft in Hintergrund-Threads, daher als einfache Strings).
    fn op_texts(&self) -> ops::Texts {
        let d = ops::Texts::default();
        let with = |key: &str, arg: &str, ph: &str, fb: &str| -> String {
            let s = self.i18n.tf(key, &[(arg, FluentValue::from(ph))]);
            if s == key { fb.to_string() } else { s }
        };
        ops::Texts {
            cancelled: self.tr_or("op-cancelled", &d.cancelled),
            self_copy: with("op-self-copy", "name", "%NAME%", &d.self_copy),
            as_admin: with("op-as-admin", "path", "%PATH%", &d.as_admin),
            undo_missing: with("undo-missing", "path", "%PATH%", &d.undo_missing),
            undo_exists: with("undo-exists", "path", "%PATH%", &d.undo_exists),
        }
    }

    /// Text aus den Sprachdateien; fehlt der Schlüssel, wird `fallback` verwendet.
    fn tr_or(&self, key: &str, fallback: &str) -> String {
        let t = self.i18n.t(key);
        if t == key { fallback.to_string() } else { t }
    }

    /// STRG+Z: letzte lokale Verschiebung zurücknehmen.
    fn undo_last(&mut self) {
        if self.job.is_some() {
            self.status = self.i18n.t("err-job-running");
            return;
        }
        let entry = self.undo.lock().ok().and_then(|mut u| u.pop());
        let Some(entry) = entry else {
            self.status = self.tr_or("undo-empty", "Nichts zum Rückgängigmachen");
            return;
        };
        let title = match &entry {
            ops::UndoOp::Moves(_) => self.tr_or("job-undoing", "Mache Verschieben rückgängig …"),
            ops::UndoOp::Trash(_) => self.tr_or("job-undoing-delete", "Mache Löschen rückgängig …"),
        };
        self.start_job(title, move |p| {
            match &entry {
                ops::UndoOp::Moves(m) => ops::undo_moves(m, p)?,
                ops::UndoOp::Trash(t) => ops::undo_trash(t, p)?,
            }
            Ok(JobOut::Done)
        });
    }

    fn paste(&mut self) {
        if self.clipboard.is_empty() || self.job.is_some() {
            if self.job.is_some() {
                self.status = self.i18n.t("err-job-running");
            }
            return;
        }
        let g = self.active;
        let dst = self.t(g).source.clone();
        let dir = self.t(g).cwd.clone();
        let src = self.clip_src.clone();
        let items = self.clipboard.clone();
        let mv = self.clip_cut;
        if mv {
            self.clipboard.clear();
        }
        let title = self.i18n.tf(
            if mv { "job-moving" } else { "job-copying" },
                &[("count", FluentValue::from(items.len()))],
        );
        self.start_copy_job(title, src, items, dst, dir, mv);
    }

    fn begin_transfer(&mut self, g: usize, mv: bool) {
        if !self.dual {
            self.status = self.i18n.t("err-dual-required");
            return;
        }
        let items = self.t(g).targets();
        if items.is_empty() {
            self.status = self.i18n.t("err-no-file-selected");
            return;
        }
        self.dialog = Some(Dialog::Transfer { mv, from: g, items });
    }

    fn start_transfer(&mut self, from: usize, mv: bool, items: Vec<Item>) {
        let to = 1 - from;
        let src = self.t(from).source.clone();
        let dst = self.t(to).source.clone();
        let dst_dir = self.t(to).cwd.clone();
        let title = self.i18n.tf(
            if mv { "job-moving" } else { "job-copying" },
                &[("count", FluentValue::from(items.len()))],
        );
        self.start_copy_job(title, src, items, dst, dst_dir, mv);
    }

    fn start_delete(&mut self, g: usize, items: Vec<Item>, permanent: bool) {
        let loc = self.t(g).source.clone();
        let title = self.i18n.tf("job-deleting", &[("count", FluentValue::from(items.len()))]);
        let undo = self.undo.clone();
        self.start_job(title, move |p| {
            let mut trashed = Vec::new();
            let r = ops::delete_items_logged(&loc, &items, permanent, p, &mut trashed);
            if !trashed.is_empty() {
                let recs = ops::trash_records(&trashed);
                if !recs.is_empty() {
                    push_undo(&undo, ops::UndoOp::Trash(recs));
                }
            }
            r?;
            Ok(JobOut::Done)
        });
    }

    fn do_name(&mut self, kind: NameKind, g: usize, old: Option<PathBuf>, text: &str) {
        let name = text.trim();
        if name.is_empty() || name.contains('/') {
            self.status = self.i18n.t("err-invalid-name");
            return;
        }
        let src = self.t(g).source.clone();
        let target = self.t(g).cwd.join(name);
        let res: Result<(), String> = match (&src, kind) {
            (Loc::Local, NameKind::Folder) => ops::mkdir_any(&target),
            (Loc::Local, NameKind::File) => ops::create_file_any(&target),
            (Loc::Local, NameKind::Rename) => match &old {
                Some(_) if fs::symlink_metadata(&target).is_ok() => {
                    Err(self.i18n.tf("err-exists", &[("name", FluentValue::from(name))]))
                }
                Some(o) => ops::rename_any(o, &target),
                None => Ok(()),
            },
            (Loc::Ftp(cfg), k) => {
                let remote = target.to_string_lossy().to_string();
                let old_s = old.as_ref().map(|o| o.to_string_lossy().to_string());
                match self.ftp_stream(cfg) {
                    Err(e) => Err(e),
                    Ok(s) => match k {
                        NameKind::Folder => s.mkdir(remote.as_str()).map_err(|e| e.to_string()),
                        NameKind::File => s
                        .put_file(remote.as_str(), &mut std::io::empty())
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                        NameKind::Rename => match old_s {
                            Some(o) => s.rename(o.as_str(), remote.as_str()).map_err(|e| e.to_string()),
                            None => Ok(()),
                        },
                    },
                }
            }
        };
        match res {
            Ok(()) => {
                self.reload(g);
                let t = self.t_mut(g);
                if let Some(i) = t.view.iter().position(|&ix| t.entries[ix].name == name) {
                    t.select_only(i);
                    t.scroll_to = true;
                }
            }
            Err(e) => self.status = e,
        }
    }

    fn start_extract(&mut self, archive_path: PathBuf, dest_dir: PathBuf, subfolder: bool) {
        let name = file_name(&archive_path);
        let title = self.i18n.tf("job-extracting", &[("name", FluentValue::from(name.as_str()))]);
        self.start_job(title, move |p| {
            let target = if subfolder {
                unique_path(&dest_dir, &archive::stem(&name), false)
            } else {
                dest_dir.clone()
            };
            fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
            p.set_text(format!("{} → {}", name, target.display()));
            archive::extract(&archive_path, &target)?;
            Ok(JobOut::Done)
        });
    }

    fn selected_archive(&mut self, g: usize) -> Option<PathBuf> {
        if self.t(g).source != Loc::Local {
            self.status = self.i18n.t("err-extract-local-only");
            return None;
        }
        let found = self
        .t(g)
        .selection()
        .into_iter()
        .find(|e| !e.is_dir && archive::is_archive(&e.name))
        .map(|e| e.path.clone());
        if found.is_none() {
            self.status = self.i18n.t("err-no-archive");
        }
        found
    }

    fn show_props(&mut self, g: usize) {
        let Some(e) = self.t(g).cursor_entry().cloned() else { return };
        if self.t(g).source != Loc::Local {
            self.status = self.i18n.t("err-props-local-only");
            return;
        }
        self.open_props_for_path(e.path);
    }

    fn persist_connections(&mut self) {
        if let Err(e) = conn::save_connections(&self.connections) {
            self.status = self.i18n.tf("err-save-conn", &[("err", FluentValue::from(e.as_str()))]);
        }
    }

    fn open_vault_dialog(&mut self, purpose: VaultFor) {
        let mode = if self.vault.exists() { VaultMode::Unlock } else { VaultMode::Create };
        self.dialog = Some(Dialog::Vault { mode, purpose, text: String::new(), text2: String::new(), msg: String::new(), focus: true });
    }

    fn connect_saved(&mut self, i: usize) {
        let Some(mut c) = self.connections.get(i).cloned() else { return };
        if c.needs_secret() && c.save_password {
            if self.vault.unlocked() {
                c.password = self.vault.get(&c.id).unwrap_or_default();
            } else if self.vault.exists() {
                self.open_vault_dialog(VaultFor::Connect(i));
                return;
            }
        }
        if c.needs_secret() && c.password.is_empty() {
            let g = self.active;
            self.dialog = Some(Dialog::Password { conn: c, g, text: String::new(), focus: true });
            return;
        }
        let g = self.active;
        self.connect_with(g, c);
    }

    fn connect_with(&mut self, g: usize, c: Connection) {
        match c.kind {
            Kind::Ftp => {
                let cfg = c.ftp_config();
                let start = if c.path.trim().is_empty() { "/" } else { c.path.trim() };
                self.goto(g, Loc::Ftp(cfg), PathBuf::from(start), true, None);
            }
            Kind::Smb | Kind::Nfs => {
                let what = self.i18n.tf("conn-connecting", &[("name", FluentValue::from(c.name.as_str()))]);
                self.spawn_net(what, Some(g), move || conn::mount_temp(&c).map(Some));
            }
            Kind::Cloud => {
                let what = self.i18n.tf("conn-connecting", &[("name", FluentValue::from(c.name.as_str()))]);
                self.spawn_net(what, Some(g), move || cloud::mount(&c).map(Some));
            }
        }
    }

    fn open_manager(&mut self, prefill: Option<Connection>, new_kind: Option<Kind>) {
        let mut m = Manager { sel: None, edit: Connection::new(Kind::Ftp), shares: vec![], remotes: vec![], msg: String::new() };
        if let Some(c) = prefill {
            let pos = self.connections.iter().position(|x| x.kind == c.kind && x.host == c.host && x.path == c.path);
            match pos {
                Some(i) => {
                    m.sel = Some(i);
                    m.edit = self.connections[i].clone();
                }
                None => m.edit = c,
            }
        } else if let Some(k) = new_kind {
            m.edit = Connection::new(k);
        } else if let Some(c) = self.connections.first() {
            m.sel = Some(0);
            m.edit = c.clone();
        }
        if m.edit.kind == Kind::Cloud {
            m.remotes = cloud::list_remotes().unwrap_or_default();
        }
        let need_vault = m.edit.save_password && m.sel.is_some();
        self.mgr = Some(m);
        if need_vault {
            self.fill_manager_password();
        }
    }

    fn fill_manager_password(&mut self) {
        let Some(m) = &mut self.mgr else { return };
        if !m.edit.needs_secret() || !m.edit.save_password {
            return;
        }
        if self.vault.unlocked() {
            m.edit.password = self.vault.get(&m.edit.id).unwrap_or_default();
        } else if self.vault.exists() {
            self.open_vault_dialog(VaultFor::Pick);
        }
    }

    fn mgr_save_current(&mut self) {
        if let Some(mut m) = self.mgr.take() {
            self.mgr_save(&mut m);
            self.mgr = Some(m);
        }
    }

    fn mgr_save(&mut self, m: &mut Manager) {
        let mut c = m.edit.clone();
        if c.name.trim().is_empty() {
            c.name = if c.host.trim().is_empty() {
                self.i18n.t("conn-new-default")
            } else {
                c.host.trim().to_string()
            };
        }
        if c.id.is_empty() {
            c.id = new_id();
        }
        if c.kind == Kind::Ftp {
            c.port = c.port.clamp(1, 65535);
        }
        if c.save_password && c.needs_secret() && !c.password.is_empty() {
            if !self.vault.unlocked() {
                m.msg = self.i18n.t("mgr-vault-needed-save");
                self.open_vault_dialog(VaultFor::SaveMgr);
                return;
            }
            if let Err(e) = self.vault.set(&c.id, &c.password) {
                m.msg = e;
                return;
            }
        } else if !c.save_password && self.vault.unlocked() {
            let _ = self.vault.remove(&c.id);
        }
        match m.sel {
            Some(i) if i < self.connections.len() => self.connections[i] = c.clone(),
            _ => {
                self.connections.push(c.clone());
                m.sel = Some(self.connections.len() - 1);
            }
        }
        m.edit = c;
        self.persist_connections();
        m.msg = self.i18n.t("mgr-saved");
    }

    fn mgr_action(&mut self, m: &mut Manager, a: MgrAct) {
        let g = self.active;
        match a {
            MgrAct::New(k) => {
                m.edit = Connection::new(k);
                m.sel = None;
                m.shares.clear();
                m.msg.clear();
                if k == Kind::Cloud {
                    m.remotes = cloud::list_remotes().unwrap_or_default();
                }
            }
            MgrAct::Save => self.mgr_save(m),
            MgrAct::Duplicate => {
                let mut c = m.edit.clone();
                c.id = new_id();
                c.name = self.i18n.tf("conn-copy-suffix", &[("name", FluentValue::from(c.name.as_str()))]);
                m.edit = c;
                m.sel = None;
                self.mgr_save(m);
            }
            MgrAct::DeleteAt(i) => {
                m.sel = Some(i);
                self.mgr_action(m, MgrAct::Delete);
            }
            MgrAct::Delete => {
                if let Some(i) = m.sel {
                    if i < self.connections.len() {
                        let id = self.connections[i].id.clone();
                        self.connections.remove(i);
                        if self.vault.unlocked() {
                            let _ = self.vault.remove(&id);
                        }
                        self.persist_connections();
                    }
                    m.sel = None;
                    m.edit = Connection::new(m.edit.kind);
                    m.msg = self.i18n.t("mgr-deleted");
                }
            }
            MgrAct::Connect => {
                let c = m.edit.clone();
                if c.needs_secret() && c.password.is_empty() {
                    m.msg = self.i18n.t("err-enter-password");
                } else {
                    self.connect_with(g, c);
                }
            }
            MgrAct::Persist => {
                if m.edit.needs_secret() && m.edit.password.is_empty() {
                    m.msg = self.i18n.t("err-persist-password");
                    return;
                }
                self.mgr_save(m);
                if self.dialog.is_some() {
                    return;
                }
                let c = m.edit.clone();
                if c.kind == Kind::Cloud {
                    let what = self.i18n.tf("conn-persist-autostart", &[("name", FluentValue::from(c.name.as_str()))]);
                    self.spawn_net(what, Some(g), move || cloud::install_service(&c).map(Some));
                } else {
                    let what = self.i18n.tf("conn-persist-mount", &[("name", FluentValue::from(c.name.as_str()))]);
                    self.spawn_net(what, Some(g), move || conn::mount_persistent(&c).map(Some));
                }
            }
            MgrAct::Unmount => {
                let mp = m.edit.effective_mountpoint();
                let mp_s = mp.display().to_string();
                let what = self.i18n.tf("conn-unmount", &[("mp", FluentValue::from(mp_s.as_str()))]);
                let cloud_kind = m.edit.kind == Kind::Cloud;
                self.spawn_net(what, None, move || {
                    (if cloud_kind { cloud::umount(&mp) } else { conn::umount(&mp) }).map(|_| None)
                });
            }
            MgrAct::RemovePersist => {
                let c = m.edit.clone();
                let what = self.i18n.t("conn-remove-persist");
                self.spawn_net(what, None, move || {
                    (if c.kind == Kind::Cloud { cloud::remove_service(&c) } else { conn::remove_persistent(&c) }).map(|_| None)
                });
            }
            MgrAct::Discover => {
                let c = m.edit.clone();
                m.msg = self.i18n.t("conn-discover");
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(AppMsg::Shares(conn::discover(&c)));
                    ctx.request_repaint();
                });
            }
            MgrAct::RefreshRemotes => match cloud::list_remotes() {
                Ok(v) => {
                    m.msg = self.i18n.tf("conn-remotes-found", &[("count", FluentValue::from(v.len()))]);
                    m.remotes = v;
                }
                Err(e) => m.msg = e,
            },
            MgrAct::CloudSetup => match cloud::open_config_terminal() {
                Ok(()) => m.msg = self.i18n.t("conn-rclone-wizard"),
                Err(e) => m.msg = e,
            },
        }
    }

    fn dev_cmd(&mut self, m: MountInfo, cmd: DevCmd) {
        match cmd {
            DevCmd::Umount => {
                let mp = m.mp.clone();
                let mp_s = mp.display().to_string();
                let what = self.i18n.tf("conn-unmount", &[("mp", FluentValue::from(mp_s.as_str()))]);
                let fuse = m.fstype.starts_with("fuse");
                self.spawn_net(what, None, move || {
                    (if fuse { cloud::umount(&mp) } else { conn::umount(&mp) }).map(|_| None)
                });
            }
            DevCmd::Persist => {
                let pre = Connection::from_mount(&m);
                self.open_manager(pre, Some(Kind::Smb));
            }
            DevCmd::RemovePersist => match self.connections.iter().find(|c| c.effective_mountpoint() == m.mp).cloned() {
                Some(c) => {
                    let what = self.i18n.t("conn-remove-persist");
                    self.spawn_net(what, None, move || {
                        (if c.kind == Kind::Cloud { cloud::remove_service(&c) } else { conn::remove_persistent(&c) }).map(|_| None)
                    });
                }
                None => {
                    self.status = self.i18n.t("err-not-kader-mount");
                }
            },
        }
    }

    fn run_cmd(&mut self, cmd: Cmd) {
        let g = self.active;
        match cmd {
            Cmd::Open => self.open_cursor(g),
            Cmd::OpenExternal => {
                if let Some(e) = self.t(g).cursor_entry().cloned() {
                    if self.t(g).source == Loc::Local && !e.is_dir {
                        if let Err(m) = open_external(&e.path) {
                            self.status = m;
                        }
                    } else if !e.is_dir {
                        self.open_entry(g, &e);
                    }
                }
            }
            Cmd::Run | Cmd::RunTerminal => {
                if let Some(e) = self.t(g).cursor_entry().cloned() {
                    self.run_file(&e.path, matches!(cmd, Cmd::RunTerminal));
                }
            }
            Cmd::View => self.view_cmd(g),
            Cmd::Cut => self.clip_set(true),
            Cmd::CopyClip => self.clip_set(false),
            Cmd::Paste => self.paste(),
            Cmd::Undo => self.undo_last(),
            Cmd::ToggleTablet => {
                self.tablet = !self.tablet;
            }
            Cmd::ToggleIconTheme => {
                icons::set_use_theme(!icons::use_theme());
                self.save_settings();
            }
            Cmd::TogglePreview => {
                self.show_preview = !self.show_preview;
                self.save_settings();
            }
            Cmd::CopyOther => self.begin_transfer(g, false),
            Cmd::MoveOther => self.begin_transfer(g, true),
            Cmd::MkDir => {
                self.dialog = Some(Dialog::Name {
                    kind: NameKind::Folder,
                    g,
                    old: None,
                    text: self.i18n.t("dlg-default-folder"),
                                   focus: true,
                })
            }
            Cmd::NewFile => {
                self.dialog = Some(Dialog::Name {
                    kind: NameKind::File,
                    g,
                    old: None,
                    text: self.i18n.t("dlg-default-file"),
                                   focus: true,
                })
            }
            Cmd::Rename => {
                let sel: Vec<(PathBuf, String)> = self.t(g).selection().into_iter().map(|e| (e.path.clone(), e.name.clone())).collect();
                if sel.len() == 1 {
                    self.dialog = Some(Dialog::Name { kind: NameKind::Rename, g, old: Some(sel[0].0.clone()), text: sel[0].1.clone(), focus: true });
                } else {
                    self.status = self.i18n.t("err-rename-one");
                }
            }
            Cmd::Delete | Cmd::DeletePerm => {
                let items = self.t(g).targets();
                if !items.is_empty() {
                    self.dialog = Some(Dialog::Delete { g, items, permanent: matches!(cmd, Cmd::DeletePerm) });
                }
            }
            Cmd::Props => self.show_props(g),
            Cmd::SelectAll => {
                let t = self.t_mut(g);
                t.selected = t.view.iter().map(|&i| t.entries[i].path.clone()).collect();
            }
            Cmd::SelectNone => self.t_mut(g).selected.clear(),
            Cmd::Invert => {
                let t = self.t_mut(g);
                let all: Vec<PathBuf> = t.view.iter().map(|&i| t.entries[i].path.clone()).collect();
                for p in all {
                    if !t.selected.remove(&p) {
                        t.selected.insert(p);
                    }
                }
            }
            Cmd::Refresh => self.reload_all(),
            Cmd::Up => self.go_up(g),
            Cmd::Back => self.go_history(g, true),
            Cmd::Forward => self.go_history(g, false),
            Cmd::NewTab => self.new_tab(g),
            Cmd::CloseTab => {
                let c = self.groups[g].cur;
                self.close_tab(g, c);
            }
            Cmd::NextTab | Cmd::PrevTab => {
                let n = self.groups[g].tabs.len();
                let c = self.groups[g].cur;
                let next = if matches!(cmd, Cmd::NextTab) { (c + 1) % n } else { (c + n - 1) % n };
                self.switch_tab(g, next);
            }
            Cmd::ToggleDual => {
                self.dual = !self.dual;
                if !self.dual {
                    self.active = 0;
                }
                self.save_settings();
            }
            Cmd::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                let show = self.show_hidden;
                for gr in &mut self.groups {
                    for t in &mut gr.tabs {
                        t.rebuild(show);
                    }
                }
                self.save_settings();
            }
            Cmd::ToggleDark => {
                self.dark = !self.dark;
                self.refresh_theme();
                self.save_settings();
            }
            Cmd::TogglePlasma => {
                self.use_plasma = !self.use_plasma;
                self.refresh_theme();
                self.save_settings();
            }
            Cmd::ToggleInternal => {
                self.internal_open = !self.internal_open;
                self.save_settings();
            }
            Cmd::ViewIcons => {
                self.view_mode = ViewMode::Icons;
                self.save_settings();
            }
            Cmd::ViewDetails => {
                self.view_mode = ViewMode::Details;
                self.save_settings();
            }
            Cmd::SortBy(k) => {
                let show = self.show_hidden;
                let t = self.t_mut(g);
                if t.sort_key == k {
                    t.sort_asc = !t.sort_asc;
                } else {
                    t.sort_key = k;
                    t.sort_asc = true;
                }
                t.rebuild(show);
            }
            Cmd::Manager => self.open_manager(None, None),
            Cmd::PersistDialog => {
                let cwd = self.t(g).cwd.clone();
                let pre = if self.t(g).source == Loc::Local {
                    conn::network_mount_for(&self.mounts, &cwd).and_then(Connection::from_mount)
                } else {
                    None
                };
                match pre {
                    Some(c) => self.open_manager(Some(c), None),
                    None => self.open_manager(None, Some(Kind::Smb)),
                }
            }
            Cmd::Disconnect => {
                if let Loc::Ftp(cfg) = self.t(g).source.clone() {
                    self.ftp_streams.remove(&cfg.key());
                    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
                    self.goto(g, Loc::Local, home, true, None);
                    self.status = self.i18n.t("conn-ftp-disconnected");
                }
            }
            Cmd::ExtractHere => {
                if let Some(a) = self.selected_archive(g) {
                    let dir = self.t(g).cwd.clone();
                    self.start_extract(a, dir, true);
                }
            }
            Cmd::ExtractTo => {
                if let Some(a) = self.selected_archive(g) {
                    let other = 1 - g;
                    let dest = if self.dual && self.t(other).source == Loc::Local {
                        self.t(other).cwd.clone()
                    } else {
                        self.t(g).cwd.clone()
                    };
                    self.dialog = Some(Dialog::ExtractTo {
                        archive: a,
                        dest: dest.to_string_lossy().to_string(),
                                       subfolder: true,
                                       focus: true,
                    });
                }
            }
            Cmd::FocusPath => {
                let t = self.t_mut(g);
                t.path_edit = true;
                t.path_text = t.cwd.to_string_lossy().to_string();
                t.focus_path = true;
            }
            Cmd::ConnectSaved(i) => self.connect_saved(i),
            Cmd::ZipDialog => {
                let items: Vec<PathBuf> = self.t(g).selection().into_iter().map(|e| e.path.clone()).collect();
                if !items.is_empty() {
                    let default_name = if items.len() == 1 {
                        let stem = items[0]
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("archive");
                        format!("{stem}.zip")
                    } else {
                        "archive.zip".into()
                    };
                    self.dialog = Some(Dialog::Zip {
                        g,
                        items,
                        name: default_name,
                        focus: true,
                    });
                }
            }
            Cmd::MountIso => {
                if let Some(iso) = self.t(g).selection().first().map(|e| e.path.clone()) {
                    self.mount_iso_file(g, &iso);
                }
            }
            Cmd::TrashRestoreSelected | Cmd::TrashRestoreAll | Cmd::TrashEmpty => {
                self.status = self.i18n.t("err-trash-unwired");
            }
        }
    }

    fn apply_ev(&mut self, g: usize, ev: Ev) {
        self.active = g;
        match ev {
            Ev::Click { vi, ctrl, shift } => {
                let t = self.t_mut(g);
                if shift {
                    let a = t.anchor;
                    t.select_range(a, vi);
                } else if ctrl {
                    t.toggle(vi);
                } else {
                    t.select_only(vi);
                }
            }
            Ev::CtxSel(vi) => {
                let t = self.t_mut(g);
                if let Some(&i) = t.view.get(vi) {
                    if t.selected.contains(&t.entries[i].path) {
                        t.cursor = vi;
                    } else {
                        t.select_only(vi);
                    }
                }
            }
            Ev::Open(vi) => {
                if vi < self.t(g).view.len() {
                    self.t_mut(g).cursor = vi;
                    self.open_cursor(g);
                }
            }
            Ev::Sort(k) => self.run_cmd(Cmd::SortBy(k)),
            Ev::Cmd(c) => self.run_cmd(c),
            Ev::Background => self.t_mut(g).selected.clear(),
            Ev::Zoom(z) => {
                self.icon_size = (self.icon_size * z).clamp(40.0, 160.0);
            }
            Ev::DropMove { items, dst_dir } => {
                if self.job.is_some() {
                    self.status = self.i18n.t("err-job-running");
                    return;
                }
                let src = self.t(g).source.clone();
                let other = 1 - g;
                let dst_loc = if self.dual && self.t(other).cwd == dst_dir {
                    self.t(other).source.clone()
                } else {
                    self.t(g).source.clone()
                };
                if items.is_empty() || items.iter().any(|it| it.path == dst_dir || it.path.parent() == Some(&dst_dir)) {
                    return;
                }
                let title = self.i18n.tf("job-moving", &[("count", FluentValue::from(items.len()))]);
                self.start_copy_job(title, src, items, dst_loc, dst_dir, true);
            }

            Ev::DropExternal { paths, dst_dir } => {
                if self.job.is_some() {
                    self.status = self.i18n.t("err-job-running");
                    return;
                }
                let items: Vec<Item> = paths
                    .into_iter()
                    .filter(|p| p.exists() && p.parent() != Some(dst_dir.as_path()))
                    .map(|p| {
                        let is_dir = p.is_dir();
                        Item { path: p, is_dir }
                    })
                    .collect();
                if items.is_empty() {
                    return;
                }
                let other = 1 - g;
                let dst_loc = if self.dual && self.t(other).cwd == dst_dir {
                    self.t(other).source.clone()
                } else {
                    self.t(g).source.clone()
                };
                let title = self.i18n.tf("job-copying", &[("count", FluentValue::from(items.len()))]);
                self.start_job(title, move |p| {
                    ops::copy_items(&Loc::Local, &items, &dst_loc, &dst_dir, false, p)?;
                    Ok(JobOut::Done)
                });
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::Key;
        if self.dialog.is_some() || self.mgr.is_some() || self.props.is_some() || self.text_focus {
            self.tab_pressed = false;
            return;
        }
        if ctx.input(|i| i.modifiers.alt && i.key_pressed(Key::P)) {
            self.run_cmd(Cmd::TogglePreview);
        }
        if self.tab_pressed {
            self.tab_pressed = false;
            if self.dual {
                self.active = 1 - self.active;
            }
            return;
        }
        let g = self.active;
        let mut cmd: Option<Cmd> = None;
        let (mut dx, mut dy) = (0isize, 0isize);
        let mut extend = false;
        ctx.input(|i| {
            let ctrl = i.modifiers.command;
            let alt = i.modifiers.alt;
            let shift = i.modifiers.shift;
            extend = shift;
            let has = |f: fn(&egui::Event) -> bool| i.events.iter().any(f);
            if i.key_pressed(Key::ArrowLeft) && !alt { dx = -1; }
            if i.key_pressed(Key::ArrowRight) && !alt { dx = 1; }
            if i.key_pressed(Key::ArrowUp) && !alt { dy = -1; }
            if i.key_pressed(Key::ArrowDown) { dy = 1; }
            if i.key_pressed(Key::PageUp) && !ctrl { dy = -10; }
            if i.key_pressed(Key::PageDown) && !ctrl { dy = 10; }
            if i.key_pressed(Key::Home) { dy = -1_000_000; }
            if i.key_pressed(Key::End) { dy = 1_000_000; }
            if has(|e| matches!(e, egui::Event::Copy)) || (ctrl && i.key_pressed(Key::C)) {
                cmd = Some(Cmd::CopyClip);
            } else if has(|e| matches!(e, egui::Event::Cut)) || (ctrl && i.key_pressed(Key::X)) {
                cmd = Some(Cmd::Cut);
            } else if has(|e| matches!(e, egui::Event::Paste(_))) || (ctrl && i.key_pressed(Key::V)) {
                cmd = Some(Cmd::Paste);
            } else if ctrl && !shift && i.key_pressed(Key::Z) {
                cmd = Some(Cmd::Undo);
            } else if ctrl && i.key_pressed(Key::A) {
                cmd = Some(Cmd::SelectAll);
            } else if ctrl && i.key_pressed(Key::I) {
                cmd = Some(Cmd::Invert);
            } else if ctrl && shift && i.key_pressed(Key::N) {
                cmd = Some(Cmd::MkDir);
            } else if ctrl && i.key_pressed(Key::T) {
                cmd = Some(Cmd::NewTab);
            } else if ctrl && i.key_pressed(Key::W) {
                cmd = Some(Cmd::CloseTab);
            } else if ctrl && i.key_pressed(Key::PageDown) {
                cmd = Some(Cmd::NextTab);
            } else if ctrl && i.key_pressed(Key::PageUp) {
                cmd = Some(Cmd::PrevTab);
            } else if ctrl && i.key_pressed(Key::L) {
                cmd = Some(Cmd::FocusPath);
            } else if ctrl && i.key_pressed(Key::R) {
                cmd = Some(Cmd::Refresh);
            } else if alt && i.key_pressed(Key::ArrowLeft) {
                cmd = Some(Cmd::Back);
            } else if alt && i.key_pressed(Key::ArrowRight) {
                cmd = Some(Cmd::Forward);
            } else if alt && i.key_pressed(Key::ArrowUp) {
                cmd = Some(Cmd::Up);
            } else if alt && i.key_pressed(Key::Enter) {
                cmd = Some(Cmd::Props);
            } else if i.key_pressed(Key::Enter) {
                cmd = Some(Cmd::Open);
            } else if i.key_pressed(Key::Backspace) {
                cmd = Some(Cmd::Up);
            } else if i.key_pressed(Key::F2) {
                cmd = Some(Cmd::Rename);
            } else if i.key_pressed(Key::F3) {
                cmd = Some(Cmd::View);
            } else if i.key_pressed(Key::F5) {
                cmd = Some(Cmd::CopyOther);
            } else if i.key_pressed(Key::F6) {
                cmd = Some(Cmd::MoveOther);
            } else if i.key_pressed(Key::F7) {
                cmd = Some(Cmd::MkDir);
            } else if shift && i.key_pressed(Key::Delete) {
                cmd = Some(Cmd::DeletePerm);
            } else if i.key_pressed(Key::Delete) || i.key_pressed(Key::F8) {
                cmd = Some(Cmd::Delete);
            } else if i.key_pressed(Key::F9) {
                cmd = Some(Cmd::Manager);
            } else if i.key_pressed(Key::F10) {
                cmd = Some(Cmd::ToggleDual);
            } else if i.key_pressed(Key::Escape) {
                cmd = Some(Cmd::SelectNone);
            }
        });
        if cmd.is_none() && (dx != 0 || dy != 0) {
            let icons_mode = self.view_mode == ViewMode::Icons;
            let cols = self.t(g).cols.max(1) as isize;
            let delta = if !icons_mode {
                dy
            } else if dy.abs() >= 1_000_000 {
                dy
            } else if dy.abs() >= 10 {
                dy.signum() * cols * 3
            } else {
                dx + dy * cols
            };
            if delta != 0 {
                self.move_cursor(g, delta, extend);
            }
        }
        if let Some(c) = cmd {
            self.run_cmd(c);
        }
    }
}

impl eframe::App for ExplorerApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // — Touch erkennen (view.rs liest das Flag über `gesture_is_touch`) —
        if self.touch_end_pending {
            self.touch_active = false;
            self.touch_end_pending = false;
        }
        for e in &raw.events {
            if let egui::Event::Touch { phase, .. } = e {
                match phase {
                    egui::TouchPhase::Start => {
                        self.touch_active = true;
                        self.touch_end_pending = false;
                    }
                    egui::TouchPhase::End | egui::TouchPhase::Cancel => self.touch_end_pending = true,
                    egui::TouchPhase::Move => {}
                }
            }
        }

        // — System-Drag beendet: Während des Drags bekommt unser Fenster keine Zeigerereignisse,
        //   egui hält die Taste sonst für „noch gedrückt“. Release nachliefern. —
        if crate::wayland_dnd::take_finished() {
            self.dnd_reload = true;
            self.touch_active = false;
            self.touch_end_pending = false;
            if ctx.input(|i| i.pointer.any_down()) {
                let pos = ctx.input(|i| i.pointer.latest_pos()).unwrap_or(egui::Pos2::ZERO);
                raw.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: raw.modifiers,
                });
            }
            raw.events.push(egui::Event::PointerGone);
        }
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("k42_touch"), self.touch_active));

        if self.dialog.is_some() || self.mgr.is_some() || self.props.is_some() || self.text_focus {
            return;
        }
        let mut pressed = false;
        raw.events.retain(|e| {
            if let egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers, .. } = e {
                if !modifiers.ctrl && !modifiers.alt {
                    pressed = true;
                    return false;
                }
            }
            true
        });
        if pressed {
            self.tab_pressed = true;
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_msgs();
        // Öffnet Einstellungen/Manager einen Dialog im Hauptfenster (z. B. Tresor-Passwort),
        // das Hauptfenster in den Vordergrund holen, damit er nicht verborgen bleibt.
        let dialog_open = self.dialog.is_some();
        if dialog_open && !self.dialog_was_open && (self.mgr.is_some() || self.settings_open) {
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
        }
        self.dialog_was_open = dialog_open;
        if std::mem::take(&mut self.dnd_reload) {
            self.reload_all();
        }
        // Tablet-Modus: größere Touch-Ziele (jedes Frame, falls apply_theme die Werte zurücksetzt)
        if self.tablet {
            tablet_style(ctx, true);
            self.tablet_applied = true;
        } else if self.tablet_applied {
            tablet_style(ctx, false);
            self.tablet_applied = false;
        }
        self.thumbs.poll();
        if self.mounts_at.elapsed() > Duration::from_secs(3) {
            self.mounts = conn::read_mounts();
            self.mounts_at = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_secs(3));
        self.text_focus = std::mem::take(&mut self.text_focus_next);

        // Modalen Dialog an die Zeigerlogik der Listen melden (view.rs ignoriert dann Maus/Touch/Drops)
        let modal = self.dialog.is_some();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("k42_modal"), modal));

        self.handle_shortcuts(ctx);
        self.command_bar(ctx);
        self.status_bar(ctx);
        self.sidebar(ctx);
        self.preview_panel(ctx);

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.dual {
                ui.columns(2, |cols| {
                    // `columns` vergibt beiden Spalten dieselbe Basis-ID → Widget-IDs kollidieren
                    // („First use / Second use of widget ID“). Jede Spalte bekommt eine eigene ID.
                    cols[0].push_id("k42_pane_0", |ui| self.draw_group(ui, 0));
                    cols[1].push_id("k42_pane_1", |ui| self.draw_group(ui, 1));
                });
            } else {
                self.draw_group(ui, 0);
            }
        });

        if modal {
            self.modal_block(ctx);
        }
        self.dialogs(ctx);
        self.manager_window(ctx);
        self.job_window(ctx);
        self.viewer_window(ctx);
        self.props_window(ctx);
        self.settings_window(ctx);
    }
}