//! Verschlüsselter Passwort-Tresor (Argon2id + AES-256-GCM).
//!
//! Gespeichert in ~/.config/k42-explorer/vault.json. Ohne das Master-Passwort
//! sind die gespeicherten FTP-/Samba-Passwörter nicht lesbar.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::Argon2;
use serde::{Deserialize, Serialize};

use crate::util::config_dir;

#[derive(Serialize, Deserialize)]
struct VaultFile {
    v: u32,
    salt: String,
    nonce: String,
    data: String,
}

pub struct Vault {
    path: Option<PathBuf>,
    key: Option<[u8; 32]>,
    salt: [u8; 16],
    secrets: HashMap<String, String>,
}

fn hex_enc(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex_dec(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("Tresor-Datei beschädigt".into());
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| "Tresor-Datei beschädigt".to_string()))
        .collect()
}

fn random(buf: &mut [u8]) -> Result<(), String> {
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(buf))
        .map_err(|e| format!("Zufallszahlen nicht verfügbar: {e}"))
}

fn derive(master: &str, salt: &[u8]) -> Result<[u8; 32], String> {
    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(master.as_bytes(), salt, &mut key)
        .map_err(|e| format!("Schlüsselableitung fehlgeschlagen: {e}"))?;
    Ok(key)
}

impl Vault {
    pub fn load() -> Self {
        Vault {
            path: config_dir().map(|d| d.join("vault.json")),
            key: None,
            salt: [0; 16],
            secrets: HashMap::new(),
        }
    }

    pub fn exists(&self) -> bool {
        self.path.as_ref().map(|p| p.exists()).unwrap_or(false)
    }

    pub fn unlocked(&self) -> bool {
        self.key.is_some()
    }

    pub fn create(&mut self, master: &str) -> Result<(), String> {
        if master.len() < 6 {
            return Err("Das Master-Passwort muss mindestens 6 Zeichen haben.".into());
        }
        random(&mut self.salt)?;
        self.key = Some(derive(master, &self.salt)?);
        self.secrets.clear();
        self.save()
    }

    pub fn unlock(&mut self, master: &str) -> Result<(), String> {
        let path = self.path.clone().ok_or("Kein Konfigurationsverzeichnis")?;
        let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let vf: VaultFile = serde_json::from_str(&text).map_err(|e| format!("Tresor-Datei beschädigt: {e}"))?;
        let salt = hex_dec(&vf.salt)?;
        let key = derive(master, &salt)?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
        let nonce = hex_dec(&vf.nonce)?;
        if nonce.len() != 12 {
            return Err("Tresor-Datei beschädigt".into());
        }
        let plain = cipher
            .decrypt(Nonce::from_slice(&nonce), &hex_dec(&vf.data)?[..])
            .map_err(|_| "Falsches Master-Passwort.".to_string())?;
        self.secrets = serde_json::from_slice(&plain).map_err(|e| e.to_string())?;
        if salt.len() == 16 {
            self.salt.copy_from_slice(&salt);
        }
        self.key = Some(key);
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<String> {
        self.secrets.get(id).cloned()
    }

    pub fn set(&mut self, id: &str, secret: &str) -> Result<(), String> {
        self.secrets.insert(id.to_string(), secret.to_string());
        self.save()
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        if self.secrets.remove(id).is_some() {
            self.save()
        } else {
            Ok(())
        }
    }

    fn save(&self) -> Result<(), String> {
        let key = self.key.ok_or("Tresor ist gesperrt")?;
        let path = self.path.clone().ok_or("Kein Konfigurationsverzeichnis")?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
        let mut nonce = [0u8; 12];
        random(&mut nonce)?;
        let plain = serde_json::to_vec(&self.secrets).map_err(|e| e.to_string())?;
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce), &plain[..])
            .map_err(|_| "Verschlüsselung fehlgeschlagen".to_string())?;
        let vf = VaultFile { v: 1, salt: hex_enc(&self.salt), nonce: hex_enc(&nonce), data: hex_enc(&ct) };
        let json = serde_json::to_string_pretty(&vf).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("tmp");
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }
}
