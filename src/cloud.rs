//! Cloud storage (Google Drive, Dropbox, OneDrive, … ) via rclone – provider-independent.
//!
//! Setup (OAuth in the browser) is handled by `rclone config` in a terminal.
//! Mounting is done using `rclone mount` (FUSE) without root privileges; permanently via a
//! systemd user service.

use crate::app::i18n::I18n;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::conn::{read_mounts, Connection};
use crate::util::{find_in_path, spawn_in_terminal};

pub fn available() -> bool {
    find_in_path("rclone").is_some()
}

fn rclone() -> Result<PathBuf, String> {
    let i18n = I18n::new(None);
    let no_rclone = i18n.t("rclone_missing"); 
    find_in_path("rclone").ok_or_else(|| no_rclone.to_string())
}

pub fn list_remotes() -> Result<Vec<String>, String> {
    let out = Command::new(rclone()?)
    .arg("listremotes")
    .output()
    .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
    .lines()
    .map(|l| l.trim().trim_end_matches(':').to_string())
    .filter(|l| !l.is_empty())
    .collect())
}

/// Opens the interactive rclone wizard (including browser login) in a terminal.
pub fn open_config_terminal() -> Result<(), String> {
    let r = rclone()?;
    spawn_in_terminal(&r.to_string_lossy(), &["config".to_string()])
}

fn remote_spec(c: &Connection) -> String {
    format!("{}:{}", c.host.trim(), c.path.trim().trim_start_matches('/'))
}

fn fusermount() -> Option<PathBuf> {
    find_in_path("fusermount3").or_else(|| find_in_path("fusermount"))
}

pub fn mount(c: &Connection) -> Result<PathBuf, String> {
    if c.host.trim().is_empty() {
        return Err("Bitte ein rclone-Remote auswählen.".into());
    }
    let mp = c.effective_mountpoint();
    if read_mounts().iter().any(|m| m.mp == mp) {
        return Ok(mp);
    }
    fs::create_dir_all(&mp).map_err(|e| format!("{}: {e}", mp.display()))?;
    let out = Command::new(rclone()?)
    .arg("mount")
    .arg(remote_spec(c))
    .arg(&mp)
    .args(["--vfs-cache-mode", "writes", "--daemon"])
    .output()
    .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    for _ in 0..30 {
        if read_mounts().iter().any(|m| m.mp == mp) {
            return Ok(mp);
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    let i18n = I18n::new(None);
    let no_mountpoint = i18n.t("no_mountpoint"); 

    Err(no_mountpoint.into())
}

pub fn umount(mp: &Path) -> Result<(), String> {
    let i18n = I18n::new(None);
    let no_fusermount = i18n.t("no_fusermount"); 
    let mut last = String::from(no_fusermount);
    let tools: Vec<(PathBuf, Vec<&str>)> = fusermount()
    .map(|f| (f, vec!["-u"]))
    .into_iter()
    .chain(find_in_path("umount").map(|u| (u, vec![])))
    .collect();
    for (tool, args) in tools {
        let out = Command::new(tool).args(args).arg(mp).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(());
        }
        last = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    Err(last)
}

// ───────────── systemd user service for persistent mounting ─────────────

fn service_name(c: &Connection) -> String {
    format!("k42-cloud-{}.service", c.id)
}

fn service_path(c: &Connection) -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("systemd").join("user").join(service_name(c)))
}

pub fn service_exists(c: &Connection) -> bool {
    service_path(c).map(|p| p.exists()).unwrap_or(false)
}

pub fn install_service(c: &Connection) -> Result<PathBuf, String> {

    let i18n = I18n::new(None);
    let err_select_rclone_remote = i18n.t("err_select_rclone_remote"); 

    if c.host.trim().is_empty() {
        return Err(err_select_rclone_remote.into());
    }
    if c.id.is_empty() || !c.id.chars().all(|ch| ch.is_ascii_hexdigit()) {
        let invalid_connection_id = i18n.t("invalid_connection_id");
        return Err(invalid_connection_id.into());
    }
    let mp = c.effective_mountpoint();
    let mp_s = mp.to_string_lossy().to_string();
    if mp_s.contains('"') || mp_s.contains('\n') || c.host.contains('"') || c.path.contains('"') {
        let invalid_character_in_path_or_name = i18n.t("invalid_character_in_path_or_name");
        return Err(invalid_character_in_path_or_name.into());
    }
    let rclone = rclone()?;
    let fuse_not_found = i18n.t("fuse_not_found");
    let fuse = fusermount().ok_or(fuse_not_found)?;
    let unit = format!(
        "[Unit]\nDescription=Kader42 Cloud-Mount {name}\nAfter=network-online.target\nWants=network-online.target\n\n\
[Service]\nType=notify\nExecStartPre=/bin/mkdir -p \"{mp}\"\n\
ExecStart=\"{rclone}\" mount \"{remote}\" \"{mp}\" --vfs-cache-mode writes\n\
ExecStop=\"{fuse}\" -u \"{mp}\"\nRestart=on-failure\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n",
name = c.name.replace('\n', " "),
                       mp = mp_s,
                       rclone = rclone.display(),
                       remote = remote_spec(c),
                       fuse = fuse.display(),
    );
    let no_configuration_directory = i18n.t("no_configuration_directory");
    let path = service_path(c).ok_or(no_configuration_directory)?;
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::write(&path, unit).map_err(|e| e.to_string())?;
    let sd = |args: &[&str]| -> Result<(), String> {
        let out = Command::new("systemctl").arg("--user").args(args).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    };
    sd(&["daemon-reload"])?;
    sd(&["enable", "--now", &service_name(c)])?;
    for _ in 0..30 {
        if read_mounts().iter().any(|m| m.mp == mp) {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(mp)
}

pub fn remove_service(c: &Connection) -> Result<(), String> {
    let name = service_name(c);
    let _ = Command::new("systemctl").arg("--user").args(["disable", "--now", &name]).output();
    if let Some(p) = service_path(c) {
        let _ = fs::remove_file(p);
    }
    let _ = Command::new("systemctl").arg("--user").arg("daemon-reload").output();
    Ok(())
}
