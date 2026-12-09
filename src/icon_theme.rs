//! Freedesktop icon themes: Determine the configured theme (KDE `kdeglobals` or GTK `settings.ini`)
//! and search for icons according to the icon theme specification (`index.theme`, `Inherits`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

type Ini = HashMap<String, HashMap<String, String>>;

fn parse_ini(text: &str) -> Ini {
    let mut out: Ini = HashMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
            continue;
        }
        if l.starts_with('[') && l.ends_with(']') {
            section = l[1..l.len() - 1].to_string();
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            out.entry(section.clone()).or_default().insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

fn ini_value(path: &Path, section: &str, key: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    parse_ini(&text).get(section)?.get(key).cloned().filter(|v| !v.is_empty())
}

/// Name of the configured icon theme (KDE first, then GTK, otherwise Breeze).
pub fn configured_theme() -> String {
    if let Some(c) = dirs::config_dir() {
        if let Some(t) = ini_value(&c.join("kdeglobals"), "Icons", "Theme") {
            return t;
        }
        for f in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
            if let Some(t) = ini_value(&c.join(f), "Settings", "gtk-icon-theme-name") {
                return t;
            }
        }
    }
    "breeze".to_string()
}

fn base_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(h) = dirs::home_dir() {
        v.push(h.join(".icons"));
    }
    if let Some(d) = dirs::data_dir() {
        v.push(d.join("icons"));
    }
    let xdg = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for d in xdg.split(':').filter(|d| !d.is_empty()) {
        v.push(PathBuf::from(d).join("icons"));
    }
    v.push(PathBuf::from("/usr/share/icons"));
    let mut seen = HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

struct DirInfo {
    rel: String,
    size: i32,
    min: i32,
    max: i32,
    threshold: i32,
    kind: Kind,
    context: String,
}

impl DirInfo {
    fn distance(&self, size: i32) -> i32 {
        match self.kind {
            Kind::Fixed => (self.size - size).abs(),
            Kind::Scalable => {
                if size < self.min {
                    self.min - size
                } else if size > self.max {
                    size - self.max
                } else {
                    0
                }
            }
            Kind::Threshold => {
                let (lo, hi) = (self.size - self.threshold, self.size + self.threshold);
                if size < lo {
                    lo - size
                } else if size > hi {
                    size - hi
                } else {
                    0
                }
            }
        }
    }
}

struct Theme {
    roots: Vec<PathBuf>,
    dirs: Vec<DirInfo>,
}

/// Loads a single theme; also returns the names of the parent themes (`Inherits`).
fn load_theme(name: &str, bases: &[PathBuf]) -> Option<(Theme, Vec<String>)> {
    let roots: Vec<PathBuf> = bases.iter().map(|b| b.join(name)).filter(|p| p.is_dir()).collect();
    if roots.is_empty() {
        return None;
    }
    let index = roots.iter().map(|r| r.join("index.theme")).find(|p| p.is_file())?;
    let ini = parse_ini(&fs::read_to_string(index).ok()?);
    let head = ini.get("Icon Theme")?;
    let inherits: Vec<String> = head
        .get("Inherits")
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    for key in ["Directories", "ScaledDirectories"] {
        if let Some(d) = head.get(key) {
            names.extend(d.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()));
        }
    }
    let mut dirs = Vec::new();
    for rel in names {
        let Some(sec) = ini.get(&rel) else { continue };
        let num = |k: &str| sec.get(k).and_then(|v| v.parse::<i32>().ok());
        let Some(size) = num("Size") else { continue };
        let kind = match sec.get("Type").map(|s| s.as_str()) {
            Some("Fixed") => Kind::Fixed,
            Some("Scalable") => Kind::Scalable,
            _ => Kind::Threshold,
        };
        dirs.push(DirInfo {
            rel,
            size,
            min: num("MinSize").unwrap_or(size),
            max: num("MaxSize").unwrap_or(size),
            threshold: num("Threshold").unwrap_or(2),
            kind,
            context: sec.get("Context").cloned().unwrap_or_default(),
        });
    }
    Some((Theme { roots, dirs }, inherits))
}

struct Resolver {
    themes: Vec<Theme>,
    cache: HashMap<(String, u32), Option<PathBuf>>,
}

impl Resolver {
    fn new(theme: &str) -> Self {
        let bases = base_dirs();
        let mut themes = Vec::new();
        let mut queue = vec![theme.to_string()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(n) = queue.first().cloned() {
            queue.remove(0);
            if !seen.insert(n.clone()) {
                continue;
            }
            if let Some((t, parents)) = load_theme(&n, &bases) {
                themes.push(t);
                queue.extend(parents);
            }
        }
        if !seen.contains("hicolor") {
            if let Some((t, _)) = load_theme("hicolor", &bases) {
                themes.push(t);
            }
        }
        Resolver { themes, cache: HashMap::new() }
    }

    /// `context` (e.g., “Places,” “MimeTypes”) is given priority first; after that, there are no restrictions.
    fn find(&self, name: &str, size: i32, context: &str) -> Option<PathBuf> {
        for strict in [true, false] {
            for th in &self.themes {
                let mut dirs: Vec<&DirInfo> = th
                    .dirs
                    .iter()
                    .filter(|d| !strict || d.context.is_empty() || d.context.eq_ignore_ascii_case(context))
                    .collect();
                dirs.sort_by_key(|d| (d.distance(size), d.kind != Kind::Scalable));
                for d in dirs {
                    for root in &th.roots {
                        for ext in ["svg", "png"] {
                            let p = root.join(&d.rel).join(format!("{name}.{ext}"));
                            if p.is_file() {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

static RESOLVER: OnceLock<Mutex<Resolver>> = OnceLock::new();

/// Searches for the icon with the `name` and the size `size` (px); `context`, e.g., “Places” or “MimeTypes”.
pub fn icon_path(name: &str, size: u32, context: &str) -> Option<PathBuf> {
    let r = RESOLVER.get_or_init(|| Mutex::new(Resolver::new(&configured_theme())));
    let mut r = r.lock().ok()?;
    let key = (format!("{context}/{name}"), size);
    if let Some(hit) = r.cache.get(&key) {
        return hit.clone();
    }
    let found = r.find(name, size as i32, context);
    r.cache.insert(key, found.clone());
    found
}

/// Was a theme found at all?
pub fn available() -> bool {
    RESOLVER
        .get_or_init(|| Mutex::new(Resolver::new(&configured_theme())))
        .lock()
        .map(|r| !r.themes.is_empty())
        .unwrap_or(false)
}
