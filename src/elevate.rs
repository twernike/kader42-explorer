//! Administrator-Rechte bei Bedarf (über pkexec / Polkit-Passwortabfrage).

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct RawEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub mode: u32,
}

pub fn is_perm(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied
}

fn pkexec(script: &str, args: &[String]) -> Result<Vec<u8>, String> {
    let out = Command::new("pkexec")
        .arg("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("k42")
        .args(args)
        .output()
        .map_err(|e| format!("pkexec konnte nicht gestartet werden ({e}). Ist „polkit“ installiert?"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(match out.status.code() {
            Some(126) | Some(127) if err.is_empty() => "Administrator-Anmeldung abgebrochen oder fehlgeschlagen.".to_string(),
            _ if err.is_empty() => format!("Vorgang fehlgeschlagen (Exit-Code {:?}).", out.status.code()),
            _ => err,
        })
    }
}

pub fn run(script: &str, args: &[String]) -> Result<(), String> {
    pkexec(script, args).map(|_| ())
}

fn s(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

pub fn remove(paths: &[PathBuf]) -> Result<(), String> {
    let args: Vec<String> = paths.iter().map(|p| s(p)).collect();
    run(r##"rm -rf -- "$@""##, &args)
}

/// chown: Some("uid:gid") → Eigentümer nach dem Kopieren auf den Benutzer setzen.
pub fn copy(src: &Path, dst: &Path, chown: Option<String>) -> Result<(), String> {
    run(
        r##"cp -a -- "$1" "$2" && { [ -z "$3" ] || chown -R "$3" "$2"; }"##,
        &[s(src), s(dst), chown.unwrap_or_default()],
    )
}

pub fn rename(src: &Path, dst: &Path) -> Result<(), String> {
    run(r##"mv -n -- "$1" "$2""##, &[s(src), s(dst)])
}

pub fn mkdir(path: &Path, chown: Option<String>) -> Result<(), String> {
    run(
        r##"mkdir -- "$1" && { [ -z "$2" ] || chown "$2" "$1"; }"##,
        &[s(path), chown.unwrap_or_default()],
    )
}

pub fn create_file(path: &Path, chown: Option<String>) -> Result<(), String> {
    run(
        r##"( set -C; : > "$1" ) && { [ -z "$2" ] || chown "$2" "$1"; }"##,
        &[s(path), chown.unwrap_or_default()],
    )
}

pub fn read_head(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    pkexec(r##"head -c "$2" -- "$1""##, &[s(path), max.to_string()])
}

/// Verzeichnis als root auflisten (GNU find -printf, NUL-getrennt).
pub fn list_dir(dir: &Path) -> Result<Vec<RawEntry>, String> {
    let out = pkexec(
        r##"find "$1" -mindepth 1 -maxdepth 1 -printf '%Y\t%s\t%T@\t%m\t%f\0'"##,
        &[s(dir)],
    )?;
    let mut v = Vec::new();
    for rec in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let text = String::from_utf8_lossy(rec);
        let mut f = text.splitn(5, '\t');
        let (Some(t), Some(size), Some(mtime), Some(mode), Some(name)) =
            (f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        let secs: f64 = mtime.parse().unwrap_or(0.0);
        v.push(RawEntry {
            name: name.to_string(),
            is_dir: t == "d",
            size: size.parse().unwrap_or(0),
            modified: Some(UNIX_EPOCH + Duration::from_secs_f64(secs.max(0.0))),
            mode: u32::from_str_radix(mode, 8).unwrap_or(0),
        });
    }
    Ok(v)
}
