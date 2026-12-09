//! Vorschaufenster (wie im Windows-Explorer): zeigt das markierte Element rechts neben der Dateiliste.

use super::*;

pub(super) enum PreviewBody {
    Image,
    Text(String),
    Info,
}

pub(super) struct PreviewData {
    path: PathBuf,
    modified: Option<SystemTime>,
    body: PreviewBody,
}

/// Bilder über dieser Größe werden nicht dekodiert (Vorschau soll flott bleiben).
const MAX_IMAGE_BYTES: u64 = 40 * 1024 * 1024;
const TEXT_PEEK: u64 = 16 * 1024;

fn image_uri(p: &Path) -> String {
    format!("file://{}", p.display())
}

fn load_preview(e: &Entry, local: bool) -> PreviewData {
    let body = if !local || e.is_dir {
        PreviewBody::Info
    } else if is_viewable_image(&e.name) && e.size <= MAX_IMAGE_BYTES {
        PreviewBody::Image
    } else if is_text_ext(&e.name) {
        let mut buf = Vec::new();
        match fs::File::open(&e.path).and_then(|f| f.take(TEXT_PEEK).read_to_end(&mut buf).map(|_| ())) {
            Ok(()) if !buf.iter().take(8000).any(|&b| b == 0) => {
                PreviewBody::Text(String::from_utf8_lossy(&buf).to_string())
            }
            _ => PreviewBody::Info,
        }
    } else {
        PreviewBody::Info
    };
    PreviewData { path: e.path.clone(), modified: e.modified, body }
}

impl ExplorerApp {
    pub(super) fn preview_panel(&mut self, ctx: &egui::Context) {
        if !self.show_preview {
            self.drop_preview();
            return;
        }
        let g = self.active;
        let local = matches!(self.t(g).source, Loc::Local);
        let (n_sel, entry) = {
            let t = self.t(g);
            let sel = if t.selected.len() == 1 { t.selected.iter().next().cloned() } else { None };
            (t.selected.len(), sel.and_then(|p| t.entries.iter().find(|e| e.path == p).cloned()))
        };

        // Cache aktualisieren (Datei nur beim Wechsel/Ändern neu lesen)
        match &entry {
            Some(e) => {
                let stale = self.preview.as_ref().map_or(true, |p| p.path != e.path || p.modified != e.modified);
                if stale {
                    self.drop_preview();
                    self.preview = Some(load_preview(e, local));
                }
            }
            None => self.drop_preview(),
        }

        let t_title = self.tr_or("preview-title", "Vorschau");
        let t_none = self.tr_or("preview-none", "Kein Element ausgewählt");
        let t_multi = {
            let s = self.i18n.tf("preview-multi", &[("count", FluentValue::from(n_sel as i64))]);
            if s == "preview-multi" { format!("{n_sel} Elemente ausgewählt") } else { s }
        };
        let t_size = self.tr_or("preview-size", "Größe");
        let t_mod = self.tr_or("preview-modified", "Geändert");

        egui::SidePanel::right("preview_panel")
            .resizable(true)
            .default_width(320.0)
            .width_range(200.0..=900.0)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.label(RichText::new(t_title).strong());
                ui.separator();
                let (Some(e), Some(pv)) = (entry.as_ref(), self.preview.as_ref()) else {
                    ui.add_space(12.0);
                    ui.weak(if n_sel > 1 { t_multi } else { t_none });
                    return;
                };
                let avail_h = (ui.available_height() - 110.0).max(120.0);
                match &pv.body {
                    PreviewBody::Image => {
                        ui.allocate_ui(egui::vec2(ui.available_width(), avail_h), |ui| {
                            ui.centered_and_justified(|ui| {
                                ui.add(egui::Image::new(image_uri(&e.path)).shrink_to_fit());
                            });
                        });
                    }
                    PreviewBody::Text(txt) => {
                        egui::ScrollArea::both().max_height(avail_h).auto_shrink([false, false]).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(txt.as_str()).monospace().size(12.0)).extend());
                        });
                    }
                    PreviewBody::Info => {
                        ui.add_space(8.0);
                        ui.vertical_centered(|ui| {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(96.0, 96.0), egui::Sense::hover());
                            crate::icons::paint(ui.painter(), rect, &e.name, e.is_dir, e.exec(), None);
                        });
                    }
                }
                ui.add_space(8.0);
                ui.separator();
                ui.add(egui::Label::new(RichText::new(&e.name).strong()).wrap());
                if !e.is_dir {
                    ui.label(format!("{t_size}: {}", fmt_size(e.size)));
                }
                if e.modified.is_some() {
                    ui.label(format!("{t_mod}: {}", fmt_time(e.modified)));
                }
            });
    }

    /// Gibt das Vorschaubild frei (außer es wird gerade im Viewer-Fenster gebraucht).
    fn drop_preview(&mut self) {
        if let Some(old) = self.preview.take() {
            if matches!(old.body, PreviewBody::Image) && self.viewer.as_ref().map_or(true, |v| v.path != old.path) {
                self.ctx.forget_image(&image_uri(&old.path));
            }
        }
    }
}
