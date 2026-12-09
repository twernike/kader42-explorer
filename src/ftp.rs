//! Dünne Schicht über `suppaftp` (reines FTP, unverschlüsselt).

use std::collections::HashSet;
use std::net::ToSocketAddrs;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

use suppaftp::list::File as ListFile;
use suppaftp::types::FileType;
use suppaftp::FtpStream;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FtpConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
}

impl FtpConfig {
    pub fn key(&self) -> String {
        format!("{}@{}:{}", self.user, self.host, self.port)
    }
}

pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub fn rjoin(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub fn connect(cfg: &FtpConfig) -> Result<FtpStream, String> {
    let addr = (cfg.host.as_str(), cfg.port)
        .to_socket_addrs()
        .map_err(|e| format!("Host „{}“ nicht auflösbar: {e}", cfg.host))?
        .next()
        .ok_or_else(|| format!("Host „{}“ nicht auflösbar", cfg.host))?;
    let mut s = FtpStream::connect_timeout(addr, Duration::from_secs(10))
        .map_err(|e| format!("Verbindung zu {} fehlgeschlagen: {e}", cfg.host))?;
    let anonymous = cfg.user.trim().is_empty() || cfg.user.eq_ignore_ascii_case("anonymous");
    let (user, pass) = if anonymous && cfg.pass.is_empty() {
        ("anonymous", "anonymous@")
    } else {
        (cfg.user.as_str(), cfg.pass.as_str())
    };
    s.login(user, pass)
        .map_err(|e| format!("Anmeldung fehlgeschlagen: {e}"))?;
    s.transfer_type(FileType::Binary)
        .map_err(|e| format!("Binärmodus fehlgeschlagen: {e}"))?;
    Ok(s)
}

pub fn list(s: &mut FtpStream, dir: &str) -> Result<Vec<RemoteEntry>, String> {
    s.cwd(dir)
        .map_err(|e| format!("Wechsel nach „{dir}“ fehlgeschlagen: {e}"))?;
    let lines = s
        .list(None)
        .map_err(|e| format!("Verzeichnis „{dir}“ nicht lesbar: {e}"))?;
    let _ = s.cwd("/");
    let mut out = Vec::new();
    for line in lines {
        if let Ok(f) = ListFile::from_str(&line) {
            let name = f.name().to_string();
            if name == "." || name == ".." {
                continue;
            }
            out.push(RemoteEntry {
                name,
                is_dir: f.is_directory(),
                size: f.size() as u64,
                modified: Some(f.modified()),
            });
        }
    }
    Ok(out)
}

pub fn names(s: &mut FtpStream, dir: &str) -> Result<HashSet<String>, String> {
    Ok(list(s, dir)?.into_iter().map(|e| e.name).collect())
}
