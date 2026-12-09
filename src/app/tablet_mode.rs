use eframe::egui;
use std::fs;
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

pub fn tablet_state_path() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("kader42-tablet-mode"))
}

pub fn parse_tablet_state_str(raw: &str) -> Option<bool> {
    match raw.trim() {
        "1" | "true" | "on" => Some(true),
        "0" | "false" | "off" => Some(false),
        _ => None,
    }
}

pub fn read_tablet_mode_file() -> Option<bool> {
    let path = tablet_state_path()?;
    let raw = fs::read_to_string(path).ok()?;
    parse_tablet_state_str(&raw)
}

#[cfg(target_os = "linux")]
mod linux_inotify {
    use super::*;
    use std::ffi::CString;

    const IN_MODIFY: u32 = 0x0000_0002;
    const IN_CREATE: u32 = 0x0000_0100;
    const IN_MOVED_TO: u32 = 0x0000_0080;
    const IN_CLOSE_WRITE: u32 = 0x0000_0008;

    #[repr(C)]
    struct InotifyEvent {
        wd: c_int,
        mask: u32,
        cookie: u32,
        len: u32,
    }

    extern "C" {
        fn inotify_init1(flags: c_int) -> c_int;
        fn inotify_add_watch(fd: c_int, pathname: *const c_char, mask: u32) -> c_int;
        fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        fn close(fd: c_int) -> c_int;
    }

    pub fn spawn_watch_loop<F>(state_path: PathBuf, mut on_change: F)
    where
        F: FnMut(bool) + Send + 'static,
    {
        thread::spawn(move || {
            let Some(watch_dir) = state_path.parent().map(Path::to_path_buf) else {
                return;
            };
            let target_name = state_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string());

            let fd = unsafe { inotify_init1(0) };
            if fd < 0 {
                fallback_loop(state_path, on_change);
                return;
            }

            let Ok(c_dir) = CString::new(watch_dir.to_string_lossy().as_bytes()) else {
                unsafe { close(fd) };
                return;
            };

            let mask = IN_MODIFY | IN_CREATE | IN_MOVED_TO | IN_CLOSE_WRITE;
            let wd = unsafe { inotify_add_watch(fd, c_dir.as_ptr(), mask as c_uint) };
            if wd < 0 {
                unsafe { close(fd) };
                fallback_loop(state_path, on_change);
                return;
            }

            let mut last_state = fs::read_to_string(&state_path)
                .ok()
                .and_then(|s| parse_tablet_state_str(&s));
            let mut buf = [0u8; 4096];

            loop {
                let n = unsafe { read(fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
                if n <= 0 {
                    break;
                }
                let bytes = &buf[..n as usize];
                let mut offset = 0usize;
                let mut relevant = false;

                while offset + std::mem::size_of::<InotifyEvent>() <= bytes.len() {
                    let ev = unsafe {
                        std::ptr::read_unaligned(bytes.as_ptr().add(offset) as *const InotifyEvent)
                    };
                    let name_start = offset + std::mem::size_of::<InotifyEvent>();
                    let name_end = (name_start + ev.len as usize).min(bytes.len());
                    if ev.len > 0 && name_end > name_start {
                        let raw_name = &bytes[name_start..name_end];
                        let nul_pos = raw_name.iter().position(|&b| b == 0).unwrap_or(raw_name.len());
                        let name_str = String::from_utf8_lossy(&raw_name[..nul_pos]);
                        if target_name.as_deref() == Some(name_str.as_ref()) {
                            relevant = true;
                        }
                    } else {
                        relevant = true;
                    }
                    offset = name_end;
                }

                if relevant {
                    thread::sleep(Duration::from_millis(15));
                    let cur_state = fs::read_to_string(&state_path)
                        .ok()
                        .and_then(|s| parse_tablet_state_str(&s));
                    if cur_state != last_state {
                        last_state = cur_state;
                        if let Some(enabled) = cur_state {
                            on_change(enabled);
                        }
                    }
                }
            }

            unsafe { close(fd) };
        });
    }

    fn fallback_loop<F>(state_path: PathBuf, mut on_change: F)
    where
        F: FnMut(bool) + Send + 'static,
    {
        let mut last = fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| parse_tablet_state_str(&s));
        loop {
            thread::sleep(Duration::from_millis(400));
            let cur = fs::read_to_string(&state_path)
                .ok()
                .and_then(|s| parse_tablet_state_str(&s));
            if cur != last {
                last = cur;
                if let Some(enabled) = cur {
                    on_change(enabled);
                }
            }
        }
    }
}

pub fn start_tablet_mode_watcher<TEv: Send + 'static>(
    tx: Sender<TEv>,
    ctx: egui::Context,
    make_ev: fn(bool) -> TEv,
) {
    let Some(path) = tablet_state_path() else {
        return;
    };

    #[cfg(target_os = "linux")]
    linux_inotify::spawn_watch_loop(path, move |enabled| {
        let _ = tx.send(make_ev(enabled));
        ctx.request_repaint();
    });

    #[cfg(not(target_os = "linux"))]
    let _ = (path, tx, ctx, make_ev);
}