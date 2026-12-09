//! Saved connections (FTP/SMB/NFS/Cloud), mounts, and /etc/fstab management.
//! Passwords are NOT stored in connections.json, but in the encrypted vault (vault.rs).

use crate::app::i18n::I18n;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::cloud;
use crate::elevate;
use crate::ftp::FtpConfig;
use crate::util::{config_dir, esc_fstab, my_uid_gid, new_id, sanitize, unesc_mount};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Ftp,
    Smb,
    Nfs,
    Cloud,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Ftp => "FTP",
            Kind::Smb => "Samba",
            Kind::Nfs => "NFS",
            Kind::Cloud => "Cloud",
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Host; for Cloud: Name of the rclone remote
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Runtime only—is never written to connections.json
    #[serde(skip)]
    pub password: String,
    pub save_password: bool,
    /// FTP: root directory, SMB: share, NFS: export, Cloud: subfolder
    pub path: String,
    pub domain: String,
    pub mountpoint: String,
    pub options: String,
}

impl Connection {
    pub fn new(kind: Kind) -> Self {
        Connection {
            id: new_id(),
            kind,
            port: if kind == Kind::Ftp { 21 } else { 0 },
            ..Default::default()
        }
    }

    pub fn ftp_config(&self) -> FtpConfig {
        FtpConfig {
            host: self.host.trim().to_string(),
            port: if self.port == 0 { 21 } else { self.port },
            user: self.user.trim().to_string(),
            pass: self.password.clone(),
        }
    }

    pub fn is_anonymous(&self) -> bool {
        self.user.trim().is_empty() || self.user.eq_ignore_ascii_case("anonymous")
    }

    /// Is a password required?
    pub fn needs_secret(&self) -> bool {
        matches!(self.kind, Kind::Ftp | Kind::Smb) && !self.is_anonymous()
    }

    pub fn effective_mountpoint(&self) -> PathBuf {
        let m = self.mountpoint.trim();
        if !m.is_empty() {
            return PathBuf::from(m);
        }
        let base = if self.name.trim().is_empty() {
            format!("{}_{}", self.host, self.path)
        } else {
            self.name.clone()
        };
        if self.kind == Kind::Cloud {
            return dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")).join("Cloud").join(sanitize(&base));
        }
        PathBuf::from("/mnt").join(sanitize(&base))
    }

    pub fn is_persistent(&self) -> bool {
        match self.kind {
            Kind::Cloud => cloud::service_exists(self),
            Kind::Smb | Kind::Nfs => fstab_has(&self.effective_mountpoint()),
            Kind::Ftp => false,
        }
    }

    pub fn mount_spec(&self) -> Option<(&'static str, String)> {
        let host = self.host.trim();
        let path = self.path.trim();
        match self.kind {
            Kind::Smb => Some(("cifs", format!("//{}/{}", host, path.trim_matches('/')))),
            Kind::Nfs => {
                let p = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
                Some(("nfs", format!("{host}:{p}")))
            }
            _ => None,
        }
    }

    pub fn from_mount(m: &MountInfo) -> Option<Connection> {
        match m.fstype.as_str() {
            "cifs" | "smb3" => {
                let s = m.src.trim_start_matches('/');
                let (host, share) = s.split_once('/').unwrap_or((s, ""));
                let mut c = Connection::new(Kind::Smb);
                c.host = host.to_string();
                c.path = share.to_string();
                c.name = format!("{host}/{share}");
                c.mountpoint = m.mp.to_string_lossy().to_string();
                Some(c)
            }
            "nfs" | "nfs4" => {
                let (host, export) = m.src.split_once(':')?;
                let mut c = Connection::new(Kind::Nfs);
                c.host = host.to_string();
                c.path = export.to_string();
                c.name = format!("{host}:{export}");
                c.mountpoint = m.mp.to_string_lossy().to_string();
                Some(c)
            }
            "fuse.rclone" => {
                let (remote, sub) = m.src.split_once(':')?;
                let mut c = Connection::new(Kind::Cloud);
                c.host = remote.to_string();
                c.path = sub.to_string();
                c.name = remote.to_string();
                c.mountpoint = m.mp.to_string_lossy().to_string();
                Some(c)
            }
            _ => None,
        }
    }
}

// ───────────── Save / Load ─────────────

fn config_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("connections.json"))
}

pub fn load_connections() -> Vec<Connection> {
    config_path()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_connections(list: &[Connection]) -> Result<(), String> {
    let i18n = I18n::new(None);
    let no_configuration_directory_found = i18n.t("no_configuration_directory_found"); 
    let path = config_path().ok_or(no_configuration_directory_found)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    f.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    Ok(())
}

// ───────────── Mounts ─────────────

#[derive(Clone)]
pub struct MountInfo {
    pub src: String,
    pub mp: PathBuf,
    pub fstype: String,
}

impl MountInfo {
    pub fn is_network(&self) -> bool {
        matches!(self.fstype.as_str(), "cifs" | "smb3" | "nfs" | "nfs4" | "fuse.rclone")
    }
    pub fn is_listed(&self) -> bool {
        self.is_network()
            || self.mp.starts_with("/media")
            || self.mp.starts_with("/mnt")
            || self.mp.starts_with("/run/media")
    }
    pub fn label(&self) -> String {
        self.mp
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.mp.to_string_lossy().to_string())
    }
}

pub fn read_mounts() -> Vec<MountInfo> {
    let mut v = Vec::new();
    if let Ok(s) = fs::read_to_string("/proc/mounts") {
        for line in s.lines() {
            let mut it = line.split_whitespace();
            let (Some(src), Some(mp), Some(ft)) = (it.next(), it.next(), it.next()) else { continue };
            v.push(MountInfo {
                src: unesc_mount(src),
                mp: PathBuf::from(unesc_mount(mp)),
                fstype: ft.to_string(),
            });
        }
    }
    v
}

pub fn network_mount_for<'a>(mounts: &'a [MountInfo], path: &Path) -> Option<&'a MountInfo> {
    mounts
        .iter()
        .filter(|m| m.is_network() && path.starts_with(&m.mp))
        .max_by_key(|m| m.mp.components().count())
}

pub fn fstab_has(mp: &Path) -> bool {
    fs::read_to_string("/etc/fstab")
        .map(|s| {
            s.lines().any(|l| {
                let l = l.trim();
                !l.starts_with('#')
                    && l.split_whitespace().nth(1).map(|f| Path::new(&unesc_mount(f)) == mp).unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

// ───────────── Mount Operations (Samba/NFS via pkexec) ─────────────

const SCRIPT_MOUNT: &str = r##"set -e
fstype="$1"; src="$2"; dst="$3"; opts="$4"; creds="$5"
mkdir -p "$dst"
if [ -n "$creds" ]; then
  if [ -n "$opts" ]; then opts="$opts,credentials=$creds"; else opts="credentials=$creds"; fi
fi
if [ -n "$opts" ]; then
  mount -t "$fstype" -o "$opts" "$src" "$dst"
else
  mount -t "$fstype" "$src" "$dst"
fi
"##;

const SCRIPT_PERSIST: &str = r##"set -e
id="$1"; fstype="$2"; fsrc="$3"; fdst="$4"; dst="$5"; opts="$6"; creds="$7"
mkdir -p "$dst"
if [ -n "$creds" ]; then
  mkdir -p /etc/k42-explorer
  chmod 700 /etc/k42-explorer
  install -m 600 "$creds" "/etc/k42-explorer/$id.cred"
  opts="$opts,credentials=/etc/k42-explorer/$id.cred"
fi
tmp=/etc/fstab.k42-explorer.tmp
grep -v "# k42-explorer:$id\$" /etc/fstab > "$tmp" || true
printf '%s %s %s %s 0 0 # k42-explorer:%s\n' "$fsrc" "$fdst" "$fstype" "$opts" "$id" >> "$tmp"
cp /etc/fstab /etc/fstab.k42-explorer.bak
cat "$tmp" > /etc/fstab
rm -f "$tmp"
systemctl daemon-reload >/dev/null 2>&1 || true
mountpoint -q "$dst" || mount "$dst"
"##;

const SCRIPT_REMOVE: &str = r##"id="$1"
if grep -q "# k42-explorer:$id\$" /etc/fstab; then
  cp /etc/fstab /etc/fstab.k42-explorer.bak
  grep -v "# k42-explorer:$id\$" /etc/fstab > /etc/fstab.k42-explorer.tmp || true
  cat /etc/fstab.k42-explorer.tmp > /etc/fstab
  rm -f /etc/fstab.k42-explorer.tmp
fi
rm -f "/etc/k42-explorer/$id.cred"
systemctl daemon-reload >/dev/null 2>&1 || true
exit 0
"##;

const SCRIPT_UMOUNT: &str = r##"umount "$1""##;

fn validate(c: &Connection) -> Result<(), String> {
    let i18n = I18n::new(None);
    if !matches!(c.kind, Kind::Smb | Kind::Nfs) {
        let only_samba_nfs_mounted = i18n.t("only_samba_nfs_mounted"); 
        return Err(only_samba_nfs_mounted.into());
    }
    if c.host.trim().is_empty() {
        let specify_host = i18n.t("specify_host"); 
        return Err(specify_host.into());
    }
    if c.path.trim().is_empty() {
        let specify_approval = i18n.t("specify_approval"); 
        let specify_export_path = i18n.t("specify_export_path"); 
        return Err(if c.kind == Kind::Smb { specify_approval } else { specify_export_path }.into());
    }
    if c.options.chars().any(|ch| ch.is_whitespace()) {
        let options_no_spaces = i18n.t("options_no_spaces"); 
        return Err(options_no_spaces.into());
    }
    Ok(())
}

fn build_opts(c: &Connection, persistent: bool) -> String {
    let mut o: Vec<String> = Vec::new();
    if c.kind == Kind::Smb {
        let (uid, gid) = my_uid_gid();
        o.push(format!("uid={uid}"));
        o.push(format!("gid={gid}"));
        o.push("iocharset=utf8".into());
        if c.user.trim().is_empty() {
            o.push("guest".into());
        }
    }
    if persistent {
        o.push("_netdev".into());
        o.push("nofail".into());
    }
    let extra = c.options.trim();
    if !extra.is_empty() {
        o.push(extra.to_string());
    }
    o.join(",")
}

/// Temporary credentials file (0600) – is deleted immediately after mounting.
fn write_temp_creds(c: &Connection) -> Result<Option<PathBuf>, String> {
    if c.kind != Kind::Smb || c.user.trim().is_empty() {
        return Ok(None);
    }
    for field in [&c.user, &c.password, &c.domain] {
        if field.contains('\n') || field.contains('\r') {
            let i18n = I18n::new(None);
            let no_line_breaks_in_credentials = i18n.t("no_line_breaks_in_credentials"); 
            return Err(no_line_breaks_in_credentials.into());
        }
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("k42-explorer-{}.cred", new_id()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let mut content = format!("username={}\npassword={}\n", c.user.trim(), c.password);
    if !c.domain.trim().is_empty() {
        content.push_str(&format!("domain={}\n", c.domain.trim()));
    }
    f.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
    Ok(Some(path))
}

fn path_arg(p: &Option<PathBuf>) -> String {
    p.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
}

pub fn mount_temp(c: &Connection) -> Result<PathBuf, String> {
    validate(c)?;
    let i18n = I18n::new(None);
    let invalid_connection_type = i18n.t("invalid_connection_type"); 
    let (fstype, src) = c.mount_spec().ok_or(invalid_connection_type)?;
    let mp = c.effective_mountpoint();
    if read_mounts().iter().any(|m| m.mp == mp) {
        return Ok(mp);
    }
    let creds = write_temp_creds(c)?;
    let res = elevate::run(
        SCRIPT_MOUNT,
        &[fstype.to_string(), src, mp.to_string_lossy().to_string(), build_opts(c, false), path_arg(&creds)],
    );
    if let Some(p) = creds {
        let _ = fs::remove_file(p);
    }
    res.map(|_| mp)
}

pub fn mount_persistent(c: &Connection) -> Result<PathBuf, String> {
    validate(c)?;
    let i18n = I18n::new(None);
    let invalid_connection_type = i18n.t("invalid_connection_type");
    let invalid_connection_id = i18n.t("invalid_connection_id"); 
    let invalid_characters_in_path = i18n.t("invalid_characters_in_path"); 

    if c.id.is_empty() || !c.id.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(invalid_connection_id.into());
    }
    let (fstype, src) = c.mount_spec().ok_or(invalid_connection_type)?;
    let mp = c.effective_mountpoint();
    let mp_str = mp.to_string_lossy().to_string();
    if mp_str.contains('\n') || src.contains('\n') {
        return Err(invalid_characters_in_path.into());
    }
    let creds = write_temp_creds(c)?;
    let res = elevate::run(
        SCRIPT_PERSIST,
        &[
            c.id.clone(),
            fstype.to_string(),
            esc_fstab(&src),
            esc_fstab(&mp_str),
            mp_str,
            build_opts(c, true),
            path_arg(&creds),
        ],
    );
    if let Some(p) = creds {
        let _ = fs::remove_file(p);
    }
    res.map(|_| mp)
}

pub fn remove_persistent(c: &Connection) -> Result<(), String> {
    let i18n = I18n::new(None);
    let invalid_connection_id = i18n.t("invalid_connection_id"); 
    if c.id.is_empty() || !c.id.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(invalid_connection_id.into());
    }
    elevate::run(SCRIPT_REMOVE, &[c.id.clone()])
}

pub fn umount(mp: &Path) -> Result<(), String> {
    elevate::run(SCRIPT_UMOUNT, &[mp.to_string_lossy().to_string()])
}

// ───────────── Search for Shared Files ─────────────

pub fn discover(c: &Connection) -> Result<Vec<String>, String> {
    let host = c.host.trim();
    let i18n = I18n::new(None);
    let specify_host = i18n.t("specify_host"); 
    if host.is_empty() {
        return Err(specify_host.into());
    }
    match c.kind {
        Kind::Smb => {
            let mut cmd = Command::new("timeout");
            cmd.args(["10", "smbclient", "-g", "-L"]).arg(format!("//{host}"));
            if c.user.trim().is_empty() {
                cmd.arg("-N");
            } else {
                cmd.arg("-U").arg(c.user.trim());
                cmd.env("PASSWD", &c.password);
                if !c.domain.trim().is_empty() {
                    cmd.arg("-W").arg(c.domain.trim());
                }
            }
            let err_smb_client_start = i18n.t("err_smb_client_start"); 
            let out = cmd.output().map_err(|e| format!("{err_smb_client_start} {e}"))?;
            let text = String::from_utf8_lossy(&out.stdout);
            let shares: Vec<String> = text
                .lines()
                .filter_map(|l| {
                    let mut p = l.split('|');
                    match (p.next(), p.next()) {
                        (Some("Disk"), Some(name)) if !name.ends_with('$') => Some(name.to_string()),
                        _ => None,
                    }
                })
                .collect();
            if shares.is_empty() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let err_empty_share = i18n.t("err_empty_share"); 
                Err(if err.is_empty() { err_empty_share.into() } else { err })
            } else {
                Ok(shares)
            }
        }
        Kind::Nfs => {
            let err_start_show_mount = i18n.t("err_start_show_mount"); 
            let out = Command::new("timeout")
                .args(["10", "showmount", "-e", host])
                .output()
                .map_err(|e| format!("{err_start_show_mount} {e}"))?;
            let text = String::from_utf8_lossy(&out.stdout);
            let exports: Vec<String> = text
                .lines()
                .filter_map(|l| l.split_whitespace().next())
                .filter(|t| t.starts_with('/'))
                .map(|t| t.to_string())
                .collect();
            if exports.is_empty() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let err_no_exports_found = i18n.t("err_no_exports_found"); 
                Err(if err.is_empty() { err_no_exports_found.into() } else { err })
            } else {
                Ok(exports)
            }
        }
        _ =>{ 
            let not_available_for_this_type = i18n.t("not_available_for_this_type"); 
            Err(not_available_for_this_type.into())
        }
    }
}
