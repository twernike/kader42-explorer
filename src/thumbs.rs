//! Vorschaubilder für Bilddateien (Hintergrund-Threads, Textur-Cache).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use eframe::egui;
use image::ImageReader;

use crate::util::ext_lower;

pub fn is_image(name: &str) -> bool {
    matches!(
        ext_lower(name).as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff"
    )
}

type Key = (PathBuf, u64);

pub struct Thumbs {
    cache: HashMap<Key, Option<egui::TextureHandle>>,
    pending: HashSet<Key>,
    req_tx: Sender<Key>,
    res_rx: Receiver<(Key, Option<egui::ColorImage>)>,
    ctx: egui::Context,
}

fn make(path: &Path) -> Option<egui::ColorImage> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("thumbs: metadata fehlgeschlagen für {}: {e}", path.display());
            return None;
        }
    };
    if meta.len() > 64 * 1024 * 1024 {
        return None;
    }

    let reader = match ImageReader::open(path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("thumbs: ImageReader::open fehlgeschlagen für {}: {e}", path.display());
            return None;
        }
    };

    let reader = match reader.with_guessed_format() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("thumbs: Format-Erkennung fehlgeschlagen für {}: {e}", path.display());
            return None;
        }
    };

    let img = match reader.decode() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("thumbs: Dekodierung fehlgeschlagen für {}: {e}", path.display());
            return None;
        }
    };

    let t = img.thumbnail(256, 256).to_rgba8();
    let (w, h) = t.dimensions();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        t.as_raw(),
    ))
}

impl Thumbs {
    pub fn new(ctx: &egui::Context) -> Self {
        let (req_tx, req_rx) = channel::<Key>();
        let (res_tx, res_rx) = channel();
        let req_rx = Arc::new(Mutex::new(req_rx));
        for _ in 0..3 {
            let rx = req_rx.clone();
            let tx = res_tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || loop {
                let job = {
                    let guard = match rx.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };
                    guard.recv()
                };
                match job {
                    Ok(key) => {
                        let img = make(&key.0);
                        if tx.send((key, img)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                    Err(_) => break,
                }
            });
        }
        Thumbs {
            cache: HashMap::new(),
            pending: HashSet::new(),
            req_tx,
            res_rx,
            ctx: ctx.clone(),
        }
    }

    /// Liefert die Textur, sobald sie fertig ist; stößt sonst die Erzeugung an.
    pub fn get(&mut self, path: &Path, mtime: u64) -> Option<&egui::TextureHandle> {
        let key = (path.to_path_buf(), mtime);
        if !self.cache.contains_key(&key) {
            if self.pending.insert(key.clone()) {
                let _ = self.req_tx.send(key);
            }
            return None;
        }
        self.cache.get(&key).and_then(|v| v.as_ref())
    }

    pub fn poll(&mut self) {
        while let Ok((key, img)) = self.res_rx.try_recv() {
            self.pending.remove(&key);
            let tex = img.map(|ci| {
                self.ctx
                    .load_texture(key.0.to_string_lossy(), ci, egui::TextureOptions::LINEAR)
            });
            self.cache.insert(key, tex);
        }
        if self.cache.len() > 800 {
            self.cache.clear();
        }
    }
}