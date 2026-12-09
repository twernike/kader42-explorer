//! Custom-drawn file and folder icons (scale as desired) and thumbnails.

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Painter, Rect, Rounding, Shape, Stroke};

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use eframe::egui::load::{ImagePoll, SizeHint, TexturePoll};

use crate::util::ext_lower;

static USE_THEME: AtomicBool = AtomicBool::new(true);


#[derive(Clone, Copy, PartialEq, Eq)]
enum Cat {
    Folder,
    Image,
    Audio,
    Video,
    Archive,
    Text,
    Code,
    Pdf,
    Doc,
    Sheet,
    Exec,
    Other,
}

fn category(name: &str, is_dir: bool, exec: bool) -> Cat {
    if is_dir {
        return Cat::Folder;
    }
    match ext_lower(name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico" | "svg" => Cat::Image,
        "mp3" | "flac" | "ogg" | "wav" | "m4a" | "aac" | "opus" => Cat::Audio,
        "mp4" | "mkv" | "avi" | "webm" | "mov" | "m4v" => Cat::Video,
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" => Cat::Archive,
        "txt" | "md" | "log" | "csv" | "json" | "xml" | "toml" | "yaml" | "yml" | "ini" | "conf" => Cat::Text,
        "rs" | "py" | "c" | "h" | "cpp" | "cc" | "hpp" | "js" | "ts" | "html" | "htm" | "css" | "qml" | "java" | "go" | "php" => Cat::Code,
        "pdf" => Cat::Pdf,
        "doc" | "docx" | "odt" | "rtf" => Cat::Doc,
        "xls" | "xlsx" | "ods" => Cat::Sheet,
        "sh" | "bash" | "zsh" | "appimage" | "exe" | "bin" | "run" => Cat::Exec,
        _ if exec => Cat::Exec,
        _ => Cat::Other,
    }
}

fn color(cat: Cat) -> Color32 {
    match cat {
        Cat::Folder => Color32::from_rgb(232, 156, 24),
        Cat::Image => Color32::from_rgb(156, 89, 182),
        Cat::Audio => Color32::from_rgb(230, 126, 34),
        Cat::Video => Color32::from_rgb(231, 76, 60),
        Cat::Archive => Color32::from_rgb(149, 165, 166),
        Cat::Text => Color32::from_rgb(52, 152, 219),
        Cat::Code => Color32::from_rgb(46, 204, 113),
        Cat::Pdf => Color32::from_rgb(192, 57, 43),
        Cat::Doc => Color32::from_rgb(41, 128, 185),
        Cat::Sheet => Color32::from_rgb(39, 174, 96),
        Cat::Exec => Color32::from_rgb(214, 80, 20),
        Cat::Other => Color32::from_rgb(127, 140, 141),
    }
}

/// Should I use the system icon theme (KDE/GTK) instead of the custom icons??
pub fn set_use_theme(on: bool) {
    USE_THEME.store(on, Ordering::Relaxed);
}

pub fn use_theme() -> bool {
    USE_THEME.load(Ordering::Relaxed)
}

fn ext_mime_icon(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "pdf" => "application-pdf",
        "zip" => "application-zip",
        "7z" => "application-x-7z-compressed",
        "rar" => "application-vnd.rar",
        "tar" => "application-x-tar",
        "gz" | "tgz" => "application-gzip",
        "xz" => "application-x-xz",
        "bz2" => "application-x-bzip",
        "deb" => "application-vnd.debian.binary-package",
        "rpm" => "application-x-rpm",
        "iso" => "application-x-cd-image",
        "doc" => "application-msword",
        "docx" => "application-vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt" => "application-vnd.oasis.opendocument.text",
        "rtf" => "application-rtf",
        "xls" => "application-vnd.ms-excel",
        "xlsx" => "application-vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ods" => "application-vnd.oasis.opendocument.spreadsheet",
        "ppt" => "application-vnd.ms-powerpoint",
        "pptx" => "application-vnd.openxmlformats-officedocument.presentationml.presentation",
        "odp" => "application-vnd.oasis.opendocument.presentation",
        "json" => "application-json",
        "xml" => "text-xml",
        "html" | "htm" => "text-html",
        "css" => "text-css",
        "js" => "text-javascript",
        "md" => "text-markdown",
        "csv" => "text-csv",
        "txt" => "text-plain",
        "sh" => "text-x-script",
        "py" => "text-x-python",
        "rs" => "text-rust",
        "c" => "text-x-csrc",
        "h" => "text-x-chdr",
        "cpp" => "text-x-c++src",
        "java" => "text-x-java",
        "go" => "text-x-go",
        "php" => "application-x-php",
        "svg" => "image-svg+xml",
        "png" => "image-png",
        "jpg" | "jpeg" => "image-jpeg",
        "gif" => "image-gif",
        "webp" => "image-webp",
        "bmp" => "image-bmp",
        "tif" | "tiff" => "image-tiff",
        "ico" => "image-x-icon",
        "mp3" => "audio-mpeg",
        "flac" => "audio-flac",
        "ogg" => "audio-x-vorbis+ogg",
        "wav" => "audio-x-wav",
        "mp4" => "video-mp4",
        "mkv" => "video-x-matroska",
        "avi" => "video-x-msvideo",
        "webm" => "video-webm",
        "mov" => "video-quicktime",
        "appimage" => "application-vnd.appimage",
        "desktop" => "application-x-desktop",
        "ttf" | "otf" => "font-x-generic",
        "torrent" => "application-x-bittorrent",
        _ => return None,
    })
}

/// Candidates in descending order of specificity (specific MIME icon name → generic icon).
fn candidate_names(name: &str, is_dir: bool, exec: bool) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    if is_dir {
        match name.to_lowercase().as_str() {
            "documents" | "dokumente" => v.push("folder-documents".into()),
            "downloads" => v.push("folder-download".into()),
            "pictures" | "bilder" => v.push("folder-pictures".into()),
            "music" | "musik" => v.push("folder-music".into()),
            "videos" => v.push("folder-videos".into()),
            "desktop" | "schreibtisch" => v.push("user-desktop".into()),
            "templates" | "vorlagen" => v.push("folder-templates".into()),
            "public" | "öffentlich" => v.push("folder-publicshare".into()),
            _ => {}
        }
        v.push("folder".into());
        return v;
    }
    if let Some(m) = ext_mime_icon(ext_lower(name).as_str()) {
        v.push(m.to_string());
    }
    let generic: &[&str] = match category(name, false, exec) {
        Cat::Image => &["image-x-generic"],
        Cat::Audio => &["audio-x-generic"],
        Cat::Video => &["video-x-generic"],
        Cat::Archive => &["package-x-generic", "application-x-archive"],
        Cat::Text => &["text-x-generic"],
        Cat::Code => &["text-x-script", "text-x-generic"],
        Cat::Pdf => &["application-pdf"],
        Cat::Doc => &["x-office-document"],
        Cat::Sheet => &["x-office-spreadsheet"],
        Cat::Exec => &["application-x-executable", "application-x-shellscript"],
        _ => &["application-octet-stream", "unknown", "text-x-generic"],
    };
    v.extend(generic.iter().map(|s| s.to_string()));
    v
}

/// Result of the check “Is the icon loadable and visible?” for each (URI, size).
static CHECKED: OnceLock<Mutex<HashMap<(String, u32), bool>>> = OnceLock::new();

/// `None` = still loading; `Some(false)` = broken/empty (reported once to stderr).
fn usable(ctx: &egui::Context, uri: &str, bucket: u32) -> Option<bool> {
    let cache = CHECKED.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (uri.to_string(), bucket);
    if let Some(v) = cache.lock().ok()?.get(&key) {
        return Some(*v);
    }
    let verdict = match ctx.try_load_image(uri, SizeHint::Size(bucket, bucket)) {
        Ok(ImagePoll::Ready { image }) => {
            let visible = image.pixels.iter().filter(|c| c.a() > 24).count();
            let ok = visible > (image.pixels.len() / 200).max(4);
            if !ok {
                eprintln!("[K⁴² file manager][icons] Theme icon is empty/invisible; using a replacement: {uri}");
            }
            ok
        }
        Ok(ImagePoll::Pending { .. }) => return None,
        Err(e) => {
                eprintln!("[K⁴² file manager][icons]  Theme icon cannot be loaded ({e}), using a replacement: {uri}");
            false
        }
    };
    cache.lock().ok()?.insert(key, verdict);
    Some(verdict)
}

static ACT_TEX: OnceLock<Mutex<HashMap<(String, u32, [u8; 3]), egui::TextureHandle>>> = OnceLock::new();

/// Einfarbige (symbolische) Icons in die Zielfarbe `fg` umfärben; bunte Icons bleiben unverändert.
fn recolor(img: &egui::ColorImage, fg: Color32) -> egui::ColorImage {
    let vis: Vec<[u8; 4]> = img.pixels.iter().filter(|c| c.a() > 128).map(|c| c.to_srgba_unmultiplied()).collect();
    if vis.is_empty() {
        return img.clone();
    }
    let n = vis.len() as i32;
    let avg = |k: usize| vis.iter().map(|p| p[k] as i32).sum::<i32>() / n;
    let (mr, mg, mb) = (avg(0), avg(1), avg(2));
    let mono = vis
        .iter()
        .all(|p| (p[0] as i32 - mr).abs() < 48 && (p[1] as i32 - mg).abs() < 48 && (p[2] as i32 - mb).abs() < 48);
    let mut out = img.clone();
    if mono {
        for p in &mut out.pixels {
            *p = Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), p.a());
        }
    }
    out
}

/// Toolbar icon from the system theme as a texture; monochrome icons are tinted with `fg`
/// (so they stay readable on dark *and* light backgrounds regardless of the theme variant).
/// `None` → caller uses a text glyph.
pub fn action_icon(ctx: &egui::Context, names: &[&str], logical_px: f32, fg: Color32) -> Option<egui::TextureId> {
    if !use_theme() {
        return None;
    }
    let px = (logical_px * ctx.pixels_per_point()).ceil().max(16.0) as u32;
    let bucket = (px + 15) / 16 * 16;
    for n in names {
        let Some(path) = crate::icon_theme::icon_path(n, bucket, "Actions") else { continue };
        let uri = format!("file://{}", path.display());
        match usable(ctx, &uri, bucket) {
            None => return None, // lädt noch → vorerst Textsymbol
            Some(false) => continue,
            Some(true) => {}
        }
        let key = (uri.clone(), bucket, [fg.r(), fg.g(), fg.b()]);
        let cache = ACT_TEX.get_or_init(|| Mutex::new(HashMap::new()));
        if let Some(t) = cache.lock().ok()?.get(&key) {
            return Some(t.id());
        }
        let Ok(ImagePoll::Ready { image }) = ctx.try_load_image(&uri, SizeHint::Size(bucket, bucket)) else {
            return None;
        };
        let tex = ctx.load_texture(
            format!("k42-act-{uri}-{bucket}-{:02x}{:02x}{:02x}", fg.r(), fg.g(), fg.b()),
            recolor(&image, fg),
            egui::TextureOptions::LINEAR,
        );
        let id = tex.id();
        cache.lock().ok()?.insert(key, tex);
        return Some(id);
    }
    None
}

/// Draws the icon from the system theme. `false` → not available/not yet loaded
/// (in which case the caller draws the built-in icon).
fn paint_themed(p: &Painter, rect: Rect, name: &str, is_dir: bool, exec: bool) -> bool {
    if !use_theme() {
        return false;
    }
    let ctx = p.ctx();
    let ppp = ctx.pixels_per_point();
    let px = (rect.width().min(rect.height()) * ppp).ceil().max(16.0) as u32;
    let bucket = (px + 15) / 16 * 16; // Rough rounding: few texture variations when zooming
    let context = if is_dir { "Places" } else { "MimeTypes" };
    // Try candidates in order: specific → generic; skip broken or empty icons.
    for cand in candidate_names(name, is_dir, exec) {
        let Some(path) = crate::icon_theme::icon_path(&cand, bucket, context) else { continue };
        let uri = format!("file://{}", path.display());
        match usable(ctx, &uri, bucket) {
            None => return false,
            Some(false) => continue,
            Some(true) => {}
        }
        if let Ok(TexturePoll::Ready { texture }) =
            ctx.try_load_texture(&uri, egui::TextureOptions::LINEAR, SizeHint::Size(bucket, bucket))
        {
            let s = rect.width().min(rect.height());
            let r = Rect::from_center_size(rect.center(), vec2(s, s));
            p.image(texture.id, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            return true;
        }
        return false;
    }
    false
}

fn folder(p: &Painter, r: Rect) {
    let (w, h) = (r.width(), r.height());
    let dark = Color32::from_rgb(232, 156, 24);
    let light = Color32::from_rgb(255, 202, 70);
    let rd = (w * 0.07).max(2.0);
    let body = Rect::from_min_max(pos2(r.left() + w * 0.05, r.top() + h * 0.24), pos2(r.right() - w * 0.05, r.bottom() - h * 0.12));
    let tab = Rect::from_min_size(pos2(body.left(), r.top() + h * 0.12), vec2(w * 0.40, h * 0.18));
    p.rect_filled(tab, Rounding { nw: rd, ne: rd, sw: 0.0, se: 0.0 }, dark);
    p.rect_filled(body, rd, dark);
    let front = Rect::from_min_max(pos2(body.left(), body.top() + body.height() * 0.2), body.right_bottom());
    p.rect_filled(front, rd, light);
}

fn page(p: &Painter, r: Rect, cat: Cat, name: &str) {
    let w = r.width() * 0.68;
    let h = r.height() * 0.90;
    let x = r.center().x - w / 2.0;
    let y = r.center().y - h / 2.0;
    let fold = w * 0.30;
    let edge = Stroke::new(1.0_f32, Color32::from_gray(185));
    let pts = vec![pos2(x, y), pos2(x + w - fold, y), pos2(x + w, y + fold), pos2(x + w, y + h), pos2(x, y + h)];
    p.add(Shape::convex_polygon(pts, Color32::WHITE, edge));
    p.add(Shape::convex_polygon(
        vec![pos2(x + w - fold, y), pos2(x + w - fold, y + fold), pos2(x + w, y + fold)],
        Color32::from_gray(228),
        edge,
    ));
    let band = Rect::from_min_max(pos2(x, y + h * 0.56), pos2(x + w, y + h * 0.82));
    p.rect_filled(band, 0.0, color(cat));
    if r.width() >= 30.0 {
        let ext = ext_lower(name);
        let label: String = if ext.is_empty() { "FILE".into() } else { ext.chars().take(4).collect::<String>().to_uppercase() };
        p.text(
            band.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional((w * 0.22).clamp(7.0, 22.0)),
            Color32::WHITE,
        );
    }
}

/// Draws the icon (or a thumbnail) in `rect`.
pub fn paint(p: &Painter, rect: Rect, name: &str, is_dir: bool, exec: bool, thumb: Option<&egui::TextureHandle>) {
    if let Some(tex) = thumb {
        let ts = tex.size_vec2();
        let scale = ((rect.width() * 0.96) / ts.x).min((rect.height() * 0.96) / ts.y);
        let ir = Rect::from_center_size(rect.center(), ts * scale);
        p.rect_filled(ir.expand(3.0), 4.0, Color32::WHITE);
        p.rect_stroke(ir.expand(3.0), 4.0, Stroke::new(1.0_f32, Color32::from_gray(190)));
        p.image(tex.id(), ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        return;
    }
    if paint_themed(p, rect, name, is_dir, exec) {
        return;
    }
    let cat = category(name, is_dir, exec);
    if cat == Cat::Folder {
        folder(p, rect);
    } else {
        page(p, rect, cat, name);
    }
}
