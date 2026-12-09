//! Archive entpacken: zip, tar(.gz), 7z nativ; rar & Co. über externe Programme.

use crate::app::i18n::I18n;

use std::fs::File;
use std::path::Path;
use std::process::Command;

const EXTS: &[&str] = &[
    ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tar.xz", ".txz", ".tar.zst", ".tar", ".zip", ".7z", ".rar",
];

pub fn is_archive(name: &str) -> bool {
    let n = name.to_lowercase();
    EXTS.iter().any(|e| n.ends_with(e))
}

/// Archive name without the extension (“foo.tar.gz” → “foo”)
pub fn stem(name: &str) -> String {
    let n = name.to_lowercase();
    for e in EXTS {
        if n.ends_with(e) {
            let cut = name.len() - e.len();
            if cut > 0 {
                return name[..cut].to_string();
            }
        }
    }
    name.to_string()
}

fn native(path: &Path, dest: &Path, name: &str) -> Option<Result<(), String>> {
    let es = |e: &dyn std::fmt::Display| e.to_string();
    if name.ends_with(".zip") {
        Some((|| {
            let f = File::open(path).map_err(|e| es(&e))?;
            let mut z = zip::ZipArchive::new(f).map_err(|e| es(&e))?;
            z.extract(dest).map_err(|e| es(&e))
        })())
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Some((|| {
            let f = File::open(path).map_err(|e| es(&e))?;
            tar::Archive::new(flate2::read::GzDecoder::new(f)).unpack(dest).map_err(|e| es(&e))
        })())
    } else if name.ends_with(".tar") {
        Some((|| {
            let f = File::open(path).map_err(|e| es(&e))?;
            tar::Archive::new(f).unpack(dest).map_err(|e| es(&e))
        })())
    } else if name.ends_with(".7z") {
        Some(sevenz_rust::decompress_file(path, dest).map_err(|e| es(&e)))
    } else {
        None
    }
}

fn external(path: &Path, dest: &Path, name: &str) -> Result<(), String> {

    let i18n = I18n::new(None);
    let nozip_msg = i18n.t("no_zip_program"); 
    let a = path.to_string_lossy().to_string();
    let d = dest.to_string_lossy().to_string();
    let sevenz = |prog: &str| (prog.to_string(), vec!["x".to_string(), "-y".to_string(), format!("-o{d}"), a.clone()]);
    let bsdtar = ("bsdtar".to_string(), vec!["-xf".to_string(), a.clone(), "-C".to_string(), d.clone()]);
    let mut cands: Vec<(String, Vec<String>)> = Vec::new();
    if name.ends_with(".rar") {
        cands.push(("unrar".into(), vec!["x".into(), "-y".into(), a.clone(), format!("{d}/")]));
        cands.extend(["7zz", "7z", "7za"].map(sevenz));
        cands.push(bsdtar);
    } else if name.ends_with(".7z") {
        cands.extend(["7zz", "7z", "7za"].map(sevenz));
        cands.push(bsdtar);
    } else if name.ends_with(".zip") {
        cands.push(("unzip".into(), vec!["-o".into(), a.clone(), "-d".into(), d.clone()]));
        cands.extend(["7zz", "7z", "7za"].map(sevenz));
        cands.push(bsdtar);
    } else {
        cands.push(("tar".into(), vec!["-xf".into(), a.clone(), "-C".into(), d.clone()]));
        cands.push(bsdtar);
        cands.extend(["7zz", "7z", "7za"].map(sevenz));
    }
    let mut last: Option<String> = None;
    for (prog, args) in cands {
        match Command::new(&prog).args(&args).output() {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let e = if e.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { e };
                last = Some(format!("{prog}: {e}"));
            }
            Err(_) => continue, // Program not installed
        }
    }
    Err(last.unwrap_or_else(|| {
        nozip_msg.into()
    }))
}

pub fn extract(path: &Path, dest: &Path) -> Result<(), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let native_err = match native(path, dest, &name) {
        Some(Ok(())) => return Ok(()),
        Some(Err(e)) => Some(e),
        None => None,
    };
    match external(path, dest, &name) {
        Ok(()) => Ok(()),
        Err(e) => Err(match native_err {
            Some(n) => format!("{n} · {e}"),
            None => e,
        }),
    }
}

pub fn create_zip(sources: &[std::path::PathBuf], dest: &Path, prog: &crate::ops::Progress) -> Result<(), String> {
    use std::fs;
    use std::io::{Read, Write};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn collect_files(path: &Path, base: &Path, out: &mut Vec<(std::path::PathBuf, String, bool)>) -> Result<(), String> {
        let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let rel = path
            .strip_prefix(base)
            .map_err(|e| e.to_string())?;
        let mut zip_name = rel.to_string_lossy().replace('\\', "/");
        if meta.is_dir() {
            if !zip_name.is_empty() && !zip_name.ends_with('/') {
                zip_name.push('/');
            }
            if !zip_name.is_empty() {
                out.push((path.to_path_buf(), zip_name, true));
            }
            let rd = fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))?;
            for entry in rd.flatten() {
                collect_files(&entry.path(), base, out)?;
            }
        } else {
            out.push((path.to_path_buf(), zip_name, false));
        }
        Ok(())
    }

    let mut entries: Vec<(std::path::PathBuf, String, bool)> = Vec::new();
    for src in sources {
        let base = src.parent().unwrap_or_else(|| Path::new("/"));
        collect_files(src, base, &mut entries)?;
    }

   let total_entries = entries.len();
    if let Ok(mut g) = prog.total.lock() {
        *g = total_entries.to_string();
    }
    prog.done.store(false, std::sync::atomic::Ordering::Relaxed);
    prog.set_text(format!("0 / {total_entries}"));

    let file = File::create(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let mut buf = [0u8; 64 * 1024];
    for (idx, (src_path, zip_name, is_dir)) in entries.into_iter().enumerate() {
        if is_dir {
            writer
                .add_directory(&zip_name, options)
                .map_err(|e| e.to_string())?;
        } else {
            writer
                .start_file(&zip_name, options)
                .map_err(|e| e.to_string())?;
            let mut f = File::open(&src_path).map_err(|e| format!("{}: {e}", src_path.display()))?;
            loop {
                let n = f.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            }
        }
        prog.set_text(format!("{} / {total_entries}", idx + 1));
    }

    writer.finish().map_err(|e| e.to_string())?;
    prog.done.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}
