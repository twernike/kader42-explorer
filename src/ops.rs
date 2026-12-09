//! Dateioperationen (lokal und FTP) im Hintergrund-Thread – mit automatischer
//! Rechte-Erhöhung (pkexec), wenn der normale Zugriff verweigert wird.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use suppaftp::{FtpError, FtpStream};

use crate::elevate;
use crate::ftp::{self, rjoin, FtpConfig};
use crate::util::{file_name, my_uid_gid, new_id, unique_path, unique_with};

#[derive(Clone, PartialEq, Debug)]
pub enum Loc {
    Local,
    Ftp(FtpConfig),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub is_dir: bool,
}

/// Übersetzte Texte für Hintergrund-Threads (die I18n-Instanz ist nicht thread-sicher).
/// Platzhalter: `%NAME%` bzw. `%PATH%`.
#[derive(Clone)]
pub struct Texts {
    pub cancelled: String,
    pub self_copy: String,
    pub as_admin: String,
    pub undo_missing: String,
    pub undo_exists: String,
}

impl Default for Texts {
    fn default() -> Self {
        Texts {
            cancelled: "Abgebrochen".into(),
            self_copy: "„%NAME%“ kann nicht in sich selbst kopiert/verschoben werden".into(),
            as_admin: "%PATH% (als Administrator)".into(),
            undo_missing: "%PATH%: nicht mehr vorhanden".into(),
            undo_exists: "%PATH%: existiert bereits".into(),
        }
    }
}

pub struct Progress {
    pub tr: Texts,
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
    pub done: AtomicBool,
    pub total: Mutex<String>,
    text: Mutex<String>,
}

impl Progress {
    pub fn new() -> Arc<Self> {
        Self::with_texts(Texts::default())
    }
    pub fn with_texts(tr: Texts) -> Arc<Self> {
        Arc::new(Progress {
            tr,
            bytes: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            done: AtomicBool::new(false),
            total: Mutex::new(String::new()),
            text: Mutex::new(String::new()),
        })
    }
    pub fn set_text(&self, s: impl Into<String>) {
        if let Ok(mut t) = self.text.lock() {
            *t = s.into();
        }
    }
    pub fn text(&self) -> String {
        self.text.lock().map(|t| t.clone()).unwrap_or_default()
    }
    pub fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(self.tr.cancelled.clone())
        } else {
            Ok(())
        }
    }
}

pub struct OpErr {
    pub msg: String,
    pub perm: bool,
}

fn oe(path: &Path, e: io::Error) -> OpErr {
    OpErr { msg: format!("{}: {e}", path.display()), perm: elevate::is_perm(&e) }
}

fn cancelled(m: String) -> OpErr {
    OpErr { msg: m, perm: false }
}

fn copy_stream(r: &mut dyn Read, w: &mut dyn Write, p: &Progress) -> io::Result<u64> {
    let mut buf = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        if p.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, p.tr.cancelled.clone()));
        }
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        p.bytes.fetch_add(n as u64, Ordering::Relaxed);
        total += n as u64;
    }
    Ok(total)
}

struct ProgReader<'a> {
    inner: File,
    p: &'a Progress,
}

impl Read for ProgReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.p.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, self.p.tr.cancelled.clone()));
        }
        let n = self.inner.read(buf)?;
        self.p.bytes.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

// ───────────── lokal ─────────────

fn copy_local(src: &Path, dst: &Path, p: &Progress) -> Result<(), OpErr> {
    p.check().map_err(cancelled)?;
    let meta = fs::symlink_metadata(src).map_err(|e| oe(src, e))?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(src).map_err(|e| oe(src, e))?;
        std::os::unix::fs::symlink(target, dst).map_err(|e| oe(dst, e))?;
    } else if ft.is_dir() {
        fs::create_dir_all(dst).map_err(|e| oe(dst, e))?;
        for entry in fs::read_dir(src).map_err(|e| oe(src, e))? {
            let entry = entry.map_err(|e| oe(src, e))?;
            copy_local(&entry.path(), &dst.join(entry.file_name()), p)?;
        }
    } else {
        p.set_text(src.display().to_string());
        let mut r = File::open(src).map_err(|e| oe(src, e))?;
        let mut w = File::create(dst).map_err(|e| oe(dst, e))?;
        copy_stream(&mut r, &mut w, p).map_err(|e| oe(src, e))?;
        let _ = fs::set_permissions(dst, meta.permissions());
    }
    Ok(())
}

fn remove_local(path: &Path) -> Result<(), OpErr> {
    let is_dir = fs::symlink_metadata(path).map(|m| m.is_dir()).unwrap_or(false);
    let r = if is_dir { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    r.map_err(|e| oe(path, e))
}

/// Löschen; bei fehlenden Rechten automatisch als Administrator.
pub fn remove_any(path: &Path) -> Result<(), String> {
    match remove_local(path) {
        Ok(()) => Ok(()),
        Err(e) if e.perm => elevate::remove(&[path.to_path_buf()]),
        Err(e) => Err(e.msg),
    }
}

fn chown_for(dst: &Path) -> Option<String> {
    let (uid, gid) = my_uid_gid();
    let parent = dst.parent()?;
    let owned = fs::metadata(parent).map(|m| m.uid() == uid).unwrap_or(false);
    if owned { Some(format!("{uid}:{gid}")) } else { None }
}

fn copy_with_elevation(src: &Path, dst: &Path, p: &Progress) -> Result<(), String> {
    match copy_local(src, dst, p) {
        Ok(()) => Ok(()),
        Err(e) if e.perm => {
            let _ = remove_local(dst); // evtl. angefangenes Ziel verwerfen
            p.set_text(p.tr.as_admin.replace("%PATH%", &src.display().to_string()));
            elevate::copy(src, dst, chown_for(dst))
        }
        Err(e) => Err(e.msg),
    }
}

/// Rename/Verschieben; bei fehlenden Rechten als Administrator.
pub fn rename_any(src: &Path, dst: &Path) -> Result<(), String> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if elevate::is_perm(&e) => elevate::rename(src, dst),
        Err(e) => Err(format!("{}: {e}", src.display())),
    }
}

pub fn mkdir_any(path: &Path) -> Result<(), String> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if elevate::is_perm(&e) => elevate::mkdir(path, chown_for(path)),
        Err(e) => Err(e.to_string()),
    }
}

pub fn create_file_any(path: &Path) -> Result<(), String> {
    match File::create_new(path) {
        Ok(_) => Ok(()),
        Err(e) if elevate::is_perm(&e) => elevate::create_file(path, chown_for(path)),
        Err(e) => Err(e.to_string()),
    }
}

// ───────────── FTP ─────────────

fn download_file(s: &mut FtpStream, remote: &str, local: &Path, p: &Progress) -> Result<(), String> {
    p.set_text(remote.to_string());
    s.retr(remote, |r| {
        let mut out = File::create(local).map_err(FtpError::ConnectionError)?;
        copy_stream(r, &mut out, p).map_err(FtpError::ConnectionError)?;
        Ok(())
    })
    .map_err(|e| format!("{remote}: {e}"))
}

fn download_rec(s: &mut FtpStream, remote: &str, is_dir: bool, local: &Path, p: &Progress) -> Result<(), String> {
    p.check()?;
    if is_dir {
        fs::create_dir_all(local).map_err(|e| format!("{}: {e}", local.display()))?;
        for e in ftp::list(s, remote)? {
            download_rec(s, &rjoin(remote, &e.name), e.is_dir, &local.join(&e.name), p)?;
        }
        Ok(())
    } else {
        download_file(s, remote, local, p)
    }
}

fn upload_file(s: &mut FtpStream, local: &Path, remote: &str, p: &Progress) -> Result<(), String> {
    p.set_text(local.display().to_string());
    let f = File::open(local).map_err(|e| format!("{}: {e}", local.display()))?;
    let mut r = ProgReader { inner: f, p };
    s.put_file(remote, &mut r).map_err(|e| format!("{remote}: {e}"))?;
    Ok(())
}

fn upload_rec(s: &mut FtpStream, local: &Path, remote: &str, p: &Progress) -> Result<(), String> {
    p.check()?;
    let meta = fs::symlink_metadata(local).map_err(|e| format!("{}: {e}", local.display()))?;
    if meta.is_dir() {
        s.mkdir(remote).map_err(|e| format!("{remote}: {e}"))?;
        let rd = fs::read_dir(local).map_err(|e| format!("{}: {e}", local.display()))?;
        for entry in rd.flatten() {
            upload_rec(s, &entry.path(), &rjoin(remote, &entry.file_name().to_string_lossy()), p)?;
        }
    } else if meta.is_file() {
        upload_file(s, local, remote, p)?;
    }
    Ok(())
}

fn remove_remote(s: &mut FtpStream, path: &str, is_dir: bool) -> Result<(), String> {
    if is_dir {
        for e in ftp::list(s, path)? {
            remove_remote(s, &rjoin(path, &e.name), e.is_dir)?;
        }
        s.rmdir(path).map_err(|e| format!("{path}: {e}"))
    } else {
        s.rm(path).map_err(|e| format!("{path}: {e}"))
    }
}

// ───────────── Öffentliche Operationen ─────────────

/// Ein rückgängig machbarer Vorgang (STRG+Z).
pub enum UndoOp {
    Moves(MoveLog),
    Trash(Vec<trash::TrashItem>),
}

/// Paar (ursprünglicher Pfad, neuer Pfad) eines verschobenen Eintrags – Grundlage für „Rückgängig“.
pub type MoveLog = Vec<(PathBuf, PathBuf)>;

pub fn copy_items(src: &Loc, items: &[Item], dst: &Loc, dst_dir: &Path, mv: bool, p: &Progress) -> Result<(), String> {
    copy_items_logged(src, items, dst, dst_dir, mv, p, &mut Vec::new())
}

/// Wie `copy_items`; bei lokalem Verschieben wird jedes erfolgreich verschobene Paar in `log` notiert
/// (auch wenn die Operation später mit einem Fehler endet).
pub fn copy_items_logged(
    src: &Loc,
    items: &[Item],
    dst: &Loc,
    dst_dir: &Path,
    mv: bool,
    p: &Progress,
    log: &mut MoveLog,
) -> Result<(), String> {
    let dst_str = dst_dir.to_string_lossy().to_string();
    match (src, dst) {
        (Loc::Local, Loc::Local) => {
            for it in items {
                p.check()?;
                let name = file_name(&it.path);
                if it.is_dir && dst_dir.starts_with(&it.path) {
                    return Err(p.tr.self_copy.replace("%NAME%", &name));
                }
                if mv && it.path.parent() == Some(dst_dir) {
                    continue;
                }
                let dest = unique_path(dst_dir, &name, true);
                p.set_text(format!("{} → {}", it.path.display(), dest.display()));
                if mv {
                    match fs::rename(&it.path, &dest) {
                        Ok(()) => {
                            log.push((it.path.clone(), dest.clone()));
                            continue;
                        }
                        Err(e) if elevate::is_perm(&e) => {
                            elevate::rename(&it.path, &dest)?;
                            log.push((it.path.clone(), dest.clone()));
                            continue;
                        }
                        Err(_) => {} // z. B. anderes Dateisystem → kopieren + löschen
                    }
                    copy_with_elevation(&it.path, &dest, p)?;
                    remove_any(&it.path)?;
                    log.push((it.path.clone(), dest.clone()));
                } else {
                    copy_with_elevation(&it.path, &dest, p)?;
                }
            }
            Ok(())
        }
        (Loc::Local, Loc::Ftp(c)) => {
            let mut s = ftp::connect(c)?;
            let mut existing = ftp::names(&mut s, &dst_str)?;
            for it in items {
                p.check()?;
                let name = file_name(&it.path);
                let dest_name = unique_with(&name, true, |n| existing.contains(n));
                existing.insert(dest_name.clone());
                upload_rec(&mut s, &it.path, &rjoin(&dst_str, &dest_name), p)?;
                if mv {
                    remove_any(&it.path)?;
                }
            }
            Ok(())
        }
        (Loc::Ftp(c), Loc::Local) => {
            let mut s = ftp::connect(c)?;
            for it in items {
                p.check()?;
                let name = file_name(&it.path);
                let dest = unique_path(dst_dir, &name, true);
                let remote = it.path.to_string_lossy().to_string();
                download_rec(&mut s, &remote, it.is_dir, &dest, p)?;
                if mv {
                    remove_remote(&mut s, &remote, it.is_dir)?;
                }
            }
            Ok(())
        }
        (Loc::Ftp(a), Loc::Ftp(b)) => {
            if a == b && mv {
                let mut s = ftp::connect(a)?;
                let mut existing = ftp::names(&mut s, &dst_str)?;
                for it in items {
                    p.check()?;
                    let name = file_name(&it.path);
                    let dest_name = unique_with(&name, true, |n| existing.contains(n));
                    existing.insert(dest_name.clone());
                    let from = it.path.to_string_lossy().to_string();
                    let to = rjoin(&dst_str, &dest_name);
                    s.rename(from.as_str(), to.as_str()).map_err(|e| format!("{name}: {e}"))?;
                }
                Ok(())
            } else {
                let tmp = std::env::temp_dir().join(format!("k42-{}", new_id()));
                fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
                let result = (|| {
                    copy_items(&Loc::Ftp(a.clone()), items, &Loc::Local, &tmp, mv, p)?;
                    let mut staged = Vec::new();
                    if let Ok(rd) = fs::read_dir(&tmp) {
                        for e in rd.flatten() {
                            let is_dir = e.metadata().map(|m| m.is_dir()).unwrap_or(false);
                            staged.push(Item { path: e.path(), is_dir });
                        }
                    }
                    copy_items(&Loc::Local, &staged, &Loc::Ftp(b.clone()), dst_dir, true, p)
                })();
                let _ = fs::remove_dir_all(&tmp);
                result
            }
        }
    }
}

/// permanent=false → Papierkorb; schlägt das fehl, wird endgültig gelöscht (bei Bedarf als Administrator).
pub fn delete_items(loc: &Loc, items: &[Item], permanent: bool, p: &Progress) -> Result<(), String> {
    delete_items_logged(loc, items, permanent, p, &mut Vec::new())
}

/// Wie `delete_items`; Pfade, die erfolgreich in den Papierkorb verschoben wurden, landen in `trashed`
/// (Grundlage für „Rückgängig“; endgültig gelöschte Dateien sind nicht wiederherstellbar).
pub fn delete_items_logged(
    loc: &Loc,
    items: &[Item],
    permanent: bool,
    p: &Progress,
    trashed: &mut Vec<PathBuf>,
) -> Result<(), String> {
    match loc {
        Loc::Local => {
            for it in items {
                p.check()?;
                p.set_text(it.path.display().to_string());
                if !permanent && trash::delete(&it.path).is_ok() {
                    trashed.push(it.path.clone());
                } else {
                    remove_any(&it.path)?;
                }
            }
            Ok(())
        }
        Loc::Ftp(c) => {
            let mut s = ftp::connect(c)?;
            for it in items {
                p.check()?;
                p.set_text(it.path.display().to_string());
                remove_remote(&mut s, &it.path.to_string_lossy(), it.is_dir)?;
            }
            Ok(())
        }
    }
}

/// Sucht zu den soeben in den Papierkorb gelegten Pfaden die zugehörigen Papierkorb-Einträge.
pub fn trash_records(paths: &[PathBuf]) -> Vec<trash::TrashItem> {
    let Ok(all) = trash::os_limited::list() else { return Vec::new() };
    paths
        .iter()
        .filter_map(|p| {
            // Elternverzeichnis kann über Symlinks anders aufgelöst im Papierkorb stehen
            let canon = p
                .parent()
                .and_then(|d| d.canonicalize().ok())
                .and_then(|d| p.file_name().map(|n| d.join(n)));
            all.iter()
                .filter(|t| {
                    let o = t.original_path();
                    o == *p || canon.as_ref().map_or(false, |c| o == *c)
                })
                .max_by_key(|t| t.time_deleted)
                .cloned()
        })
        .collect()
}

/// Stellt Einträge aus dem Papierkorb an ihrem ursprünglichen Ort wieder her.
pub fn undo_trash(items: &[trash::TrashItem], p: &Progress) -> Result<(), String> {
    p.check()?;
    p.set_text(items.iter().map(|t| t.name.to_string_lossy().to_string()).collect::<Vec<_>>().join(", "));
    trash::os_limited::restore_all(items.iter().cloned()).map_err(|e| e.to_string())
}

/// Lädt eine einzelne Datei in ein temporäres Verzeichnis (für Ansehen/Öffnen).
pub fn fetch_to_temp(cfg: &FtpConfig, remote: &str, p: &Progress) -> Result<PathBuf, String> {
    let mut s = ftp::connect(cfg)?;
    let dir = std::env::temp_dir().join(format!("k42-{}", new_id()));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let local = dir.join(file_name(Path::new(remote)));
    download_file(&mut s, remote, &local, p)?;
    Ok(local)
}

/// Macht lokale Verschiebungen rückgängig (in umgekehrter Reihenfolge).
pub fn undo_moves(entries: &[(PathBuf, PathBuf)], p: &Progress) -> Result<(), String> {
    let mut errs: Vec<String> = Vec::new();
    for (from, to) in entries.iter().rev() {
        p.check()?;
        p.set_text(format!("{} → {}", to.display(), from.display()));
        if fs::symlink_metadata(to).is_err() {
            errs.push(p.tr.undo_missing.replace("%PATH%", &to.display().to_string()));
            continue;
        }
        if fs::symlink_metadata(from).is_ok() {
            errs.push(p.tr.undo_exists.replace("%PATH%", &from.display().to_string()));
            continue;
        }
        match fs::rename(to, from) {
            Ok(()) => {}
            Err(e) if elevate::is_perm(&e) => {
                if let Err(m) = elevate::rename(to, from) {
                    errs.push(m);
                }
            }
            // z. B. anderes Dateisystem → kopieren + löschen
            Err(_) => match copy_with_elevation(to, from, p) {
                Ok(()) => {
                    if let Err(m) = remove_any(to) {
                        errs.push(m);
                    }
                }
                Err(m) => errs.push(m),
            },
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs.join(" · ")) }
}