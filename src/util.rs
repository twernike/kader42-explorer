//! Small Help Features (Formatting, Names, Search for Programs, Terminal).

use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local};

pub fn fmt_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if b < 1024 {
        return format!("{b} B");
    }
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    format!("{:.1} {}", v, U[i]).replace('.', ",")
}

pub fn fmt_grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

pub fn fmt_time(t: Option<SystemTime>) -> String {
    t.map(|t| DateTime::<Local>::from(t).format("%d.%m.%Y %H:%M").to_string())
        .unwrap_or_default()
}

/// "rwxr-xr-x"
pub fn mode_string(mode: u32) -> String {
    let mut s = String::new();
    for shift in [6u32, 3, 0] {
        let m = (mode >> shift) & 7;
        s.push(if m & 4 != 0 { 'r' } else { '-' });
        s.push(if m & 2 != 0 { 'w' } else { '-' });
        s.push(if m & 1 != 0 { 'x' } else { '-' });
    }
    s
}

pub fn new_id() -> String {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", n)
}

pub fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| p.to_string_lossy().to_string())
}

pub fn ext_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn my_uid_gid() -> (u32, u32) {
    fs::metadata("/proc/self").map(|m| (m.uid(), m.gid())).unwrap_or((1000, 1000))
}

pub fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p).map(|d| d.join(name)).find(|c| c.is_file())
    })
}

/// An executable program (ELF or script with a shebang) with the x-bit set.
pub fn is_runnable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return false;
    }
    if ext_lower(&file_name(path)) == "desktop" {
        return true;
    }
    let mut magic = [0u8; 4];
    match fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)) {
        Ok(()) => magic == [0x7f, b'E', b'L', b'F'] || magic[..2] == *b"#!",
        Err(_) => false,
    }
}

/// Starts a process independently and cleans it up in the background.
pub fn spawn_detached(cmd: &mut Command) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn open_external(path: &Path) -> Result<(), String> {
    spawn_detached(Command::new("xdg-open").arg(path))
        .map_err(|e| format!("Öffnen fehlgeschlagen (xdg-open): {e}"))
}

/// Runs a program in a terminal emulator and waits for the Enter key at the end..
pub fn spawn_in_terminal(prog: &str, args: &[String]) -> Result<(), String> {
    let terms: [(&str, &[&str]); 8] = [
        ("x-terminal-emulator", &["-e"]),
        ("gnome-terminal", &["--"]),
        ("konsole", &["-e"]),
        ("xfce4-terminal", &["-x"]),
        ("kitty", &[]),
        ("alacritty", &["-e"]),
        ("foot", &[]),
        ("xterm", &["-e"]),
    ];
    let script = r##""$@"; echo; printf '[Beendet - Enter zum Schliessen] '; read _x"##;
    for (term, flags) in terms {
        if let Some(path) = find_in_path(term) {
            let mut c = Command::new(path);
            c.args(flags).arg("sh").arg("-c").arg(script).arg("k42").arg(prog).args(args);
            if let Some(dir) = Path::new(prog).parent().filter(|d| d.is_dir()) {
                c.current_dir(dir);
            }
            return spawn_detached(&mut c);
        }
    }
    Err("Kein Terminal-Emulator gefunden.".into())
}

/// Returns a name that does not yet exist (“x - copy.txt”, “x (2).txt”, etc.).
pub fn unique_with(name: &str, copy: bool, exists: impl Fn(&str) -> bool) -> String {
    if !exists(name) {
        return name.to_string();
    }
    let p = Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut n = if copy { 1 } else { 2 };
    loop {
        let cand = match (copy, n) {
            (true, 1) => format!("{stem} - Kopie{ext}"),
            (true, _) => format!("{stem} - Kopie ({n}){ext}"),
            (false, _) => format!("{stem} ({n}){ext}"),
        };
        if !exists(&cand) {
            return cand;
        }
        n += 1;
    }
}

pub fn unique_path(dir: &Path, name: &str, copy: bool) -> PathBuf {
    dir.join(unique_with(name, copy, |n| fs::symlink_metadata(dir.join(n)).is_ok()))
}

pub fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

pub fn esc_fstab(s: &str) -> String {
    s.replace('\\', "\\134").replace(' ', "\\040").replace('\t', "\\011")
}

pub fn unesc_mount(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

pub fn dir_stats(p: &Path) -> (u64, usize) {
    let (mut size, mut n) = (0u64, 0usize);
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_dir() {
                    let (s, c) = dir_stats(&e.path());
                    size += s;
                    n += c + 1;
                } else {
                    size += m.len();
                    n += 1;
                }
            }
        }
    }
    (size, n)
}

/// Actual home directory as listed in the user database (regardless of the `HOME` environment variable).
fn real_home() -> Option<PathBuf> {
    let (uid, _) = my_uid_gid();
    fs::read_to_string("/etc/passwd").ok()?.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() >= 6 && f[2].parse::<u32>().ok() == Some(uid)).then(|| PathBuf::from(f[5]))
    })
}

fn has_k42_data(d: &Path) -> bool {
    d.join("vault.json").exists() || d.join("connections.json").exists()
}

/// Configuration folder (settings, connections, vault); set once.
///
/// Order: `K42_CONFIG_DIR` → `<actual home>/.config/k42-explorer` (from /etc/passwd, not from `$HOME`)
/// → `$XDG_CONFIG_HOME/k42-explorer`. If the program is launched once in an environment with a modified
/// `HOME`/`XDG_CONFIG_HOME` (e.g., by a utility), the vault and connections would otherwise end up in a
/// different folder. If the data is located only there, the environment setting is used; if it is located in a
/// hidden home subfolder (`~/.xyz/.config/k42-explorer`), it is copied once (never moved).
pub fn config_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(p) = std::env::var_os("K42_CONFIG_DIR").filter(|p| !p.is_empty()) {
            return Some(PathBuf::from(p));
        }
        let home = real_home().or_else(dirs::home_dir);
        let real = home.as_ref().map(|h| h.join(".config").join("k42-explorer"));
        let env = dirs::config_dir().map(|d| d.join("k42-explorer"));
        if let (Some(e), Some(r)) = (&env, &real) {
            if has_k42_data(e) && !has_k42_data(r) {
                return env;
            }
        }
        // Do not search for data → in hidden Home subfolders, either in the actual folder or in the surrounding folder
        if let (Some(r), Some(h)) = (&real, &home) {
            if !has_k42_data(r) {
                let mut found: Vec<(SystemTime, PathBuf)> = fs::read_dir(h)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
                    .map(|e| e.path().join(".config").join("k42-explorer"))
                    .filter(|d| has_k42_data(d))
                    .filter_map(|d| {
                        let t = fs::metadata(d.join("vault.json")).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
                        Some((t, d))
                    })
                    .collect();
                found.sort_by(|a, b| b.0.cmp(&a.0));
                if let Some((_, from)) = found.first() {
                    let _ = fs::create_dir_all(r);
                    for f in ["vault.json", "connections.json", "settings.json"] {
                        let (src, dst) = (from.join(f), r.join(f));
                        if src.exists() && !dst.exists() {
                            let _ = fs::copy(&src, &dst);
                        }
                    }
                    eprintln!("[K⁴² file manager] Configuration copied from {} to {}", from.display(), r.display());
                }
            }
        }
        real.or(env)
    })
    .clone()
}
