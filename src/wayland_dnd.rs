//! Echtes Wayland-Drag-and-Drop (Quelle) für `text/uri-list` – per Maus *und* Touch.
//!
//! winit kann unter Wayland keine Drags starten. Deshalb hängen wir uns über
//! `Backend::from_foreign_display` an dieselbe `wl_display` wie winit und binden
//! eine eigene `wl_seat`/`wl_pointer`/`wl_touch`/`wl_data_device`. So sehen wir die
//! Seriennummern der Klicks/Touch-Downs (nötig für `wl_data_device.start_drag`).
//!
//! Ablauf: `init()` einmal beim Start, später `start_drag(paths, accent)` aus der UI.

use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch,
};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};

const MIME_URI_LIST: &str = "text/uri-list";

// ───────────────────────── öffentliche API ─────────────────────────

struct Request {
    uri_list: String,
    accent: [u8; 3],
    count: usize,
}

struct Global {
    tx: Sender<Request>,
    /// Wird vom Wayland-Thread gesetzt, sobald ein Drag beendet/abgebrochen wurde.
    finished: AtomicBool,
    /// Ein Drag läuft gerade.
    active: AtomicBool,
}

static GLOBAL: OnceLock<Global> = OnceLock::new();
static CTX: OnceLock<Mutex<Option<eframe::egui::Context>>> = OnceLock::new();

/// Einmal beim Start aufrufen (z. B. in `ExplorerApp::new`).
/// Gibt `false` zurück, wenn wir nicht unter Wayland laufen.
pub fn init(
    raw_display: RawDisplayHandle,
    raw_window: RawWindowHandle,
    ctx: eframe::egui::Context,
) -> bool {
    let (display_ptr, surface_ptr) = match (raw_display, raw_window) {
        (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) => {
            (d.display.as_ptr() as usize, w.surface.as_ptr() as usize)
        }
        _ => return false,
    };
    let (tx, rx) = channel::<Request>();
    if GLOBAL
        .set(Global { tx, finished: AtomicBool::new(false), active: AtomicBool::new(false) })
        .is_err()
    {
        return true;
    }
    *CTX.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(ctx);
    std::thread::Builder::new()
        .name("k42-wayland-dnd".into())
        .spawn(move || {
            if let Err(e) = run(display_ptr as *mut c_void, surface_ptr as *mut c_void, rx) {
                eprintln!("[dnd] Wayland-Drag deaktiviert: {e}");
            }
        })
        .is_ok()
}

/// Startet einen System-Drag. `false`, wenn nicht möglich (kein Wayland, kein gedrückter
/// Finger/Mausknopf, schon ein Drag aktiv).
pub fn start_drag(paths: &[PathBuf], accent: [u8; 3]) -> bool {
    let Some(g) = GLOBAL.get() else { return false };
    if paths.is_empty() || g.active.swap(true, Ordering::SeqCst) {
        return false;
    }
    let uri_list = paths_to_uri_list(paths);
    g.tx.send(Request { uri_list, accent, count: paths.len() }).is_ok()
}

pub fn is_active() -> bool {
    GLOBAL.get().map(|g| g.active.load(Ordering::SeqCst)).unwrap_or(false)
}

/// Einmalig `true`, nachdem ein Drag beendet wurde (Ziel hat evtl. Dateien verschoben → neu laden).
pub fn take_finished() -> bool {
    GLOBAL.get().map(|g| g.finished.swap(false, Ordering::SeqCst)).unwrap_or(false)
}

fn wake_ui() {
    if let Some(m) = CTX.get() {
        if let Some(c) = m.lock().unwrap().as_ref() {
            c.request_repaint();
        }
    }
}

pub fn paths_to_uri_list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| {
            let abs = p.canonicalize().unwrap_or_else(|_| p.clone());
            let mut enc = String::from("file://");
            for b in abs.to_string_lossy().bytes() {
                match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => enc.push(b as char),
                    _ => enc.push_str(&format!("%{b:02X}")),
                }
            }
            enc.push_str("\r\n");
            enc
        })
        .collect()
}

// ───────────────────────── Wayland-Zustand ─────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum GrabKind {
    Pointer,
    Touch(i32),
}

struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    touch: Option<wl_touch::WlTouch>,
    data_device: Option<wl_data_device::WlDataDevice>,

    /// Letzte noch „gehaltene“ Press-Seriennummer (Maus-Button oder Touch-Down).
    grab: Option<(u32, GrabKind)>,

    source: Option<wl_data_source::WlDataSource>,
    uri_list: String,
    icon_surface: Option<wl_surface::WlSurface>,
    icon_buffer: Option<wl_buffer::WlBuffer>,
    /// Nach `DndDropPerformed` warten wir max. 3 s auf `DndFinished`/`Cancelled`.
    drop_deadline: Option<std::time::Instant>,
}

impl State {
    fn end_drag(&mut self) {
        self.drop_deadline = None;
        self.grab = None; // der Press gehörte dem Drag; die Freigabe sehen wir nicht mehr
        if let Some(s) = self.source.take() {
            s.destroy();
        }
        if let Some(s) = self.icon_surface.take() {
            s.destroy();
        }
        if let Some(b) = self.icon_buffer.take() {
            b.destroy();
        }
        if let Some(g) = GLOBAL.get() {
            g.active.store(false, Ordering::SeqCst);
            g.finished.store(true, Ordering::SeqCst);
        }
        wake_ui();
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_data_device_manager::WlDataDeviceManager);

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(reg.bind(name, version.min(4), qh, ())),
                "wl_shm" => state.shm = Some(reg.bind(name, 1, qh, ())),
                "wl_data_device_manager" => state.manager = Some(reg.bind(name, version.min(3), qh, ())),
                // Nur den ersten Seat nehmen (Normalfall: "seat0").
                "wl_seat" if state.seat.is_none() => state.seat = Some(reg.bind(name, version.min(5), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        // Fähigkeiten können sich ändern (Touchscreen/Tablet-Modus, USB-Maus) → dynamisch (de)binden.
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Pointer) {
                if state.pointer.is_none() {
                    state.pointer = Some(seat.get_pointer(qh, ()));
                }
            } else if let Some(p) = state.pointer.take() {
                p.release();
            }
            if caps.contains(wl_seat::Capability::Touch) {
                if state.touch.is_none() {
                    state.touch = Some(seat.get_touch(qh, ()));
                }
            } else if let Some(t) = state.touch.take() {
                t.release();
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button { serial, state: btn, .. } = event {
            match btn {
                WEnum::Value(wl_pointer::ButtonState::Pressed) => state.grab = Some((serial, GrabKind::Pointer)),
                _ => {
                    if matches!(state.grab, Some((_, GrabKind::Pointer))) {
                        state.grab = None;
                    }
                }
            }
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { serial, id, .. } => state.grab = Some((serial, GrabKind::Touch(id))),
            wl_touch::Event::Up { id, .. } => {
                if state.grab.map(|(_, k)| k) == Some(GrabKind::Touch(id)) {
                    state.grab = None;
                }
            }
            wl_touch::Event::Cancel => {
                if matches!(state.grab, Some((_, GrabKind::Touch(_)))) {
                    state.grab = None;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Angebote anderer Programme (Zwischenablage / Drag auf unser Fenster) werden
        // nicht benötigt → freigeben, sonst „leaken“ die Offer-Objekte.
        match event {
            wl_data_device::Event::Selection { id: Some(offer) } => offer.destroy(),
            wl_data_device::Event::Enter { id: Some(offer), .. } => offer.destroy(),
            _ => {}
        }
    }

    // Pflicht: `data_offer` erzeugt ein neues Objekt (ohne das gibt es einen Panic).
    event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        _: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for State {
    fn event(
        state: &mut Self,
        src: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                if mime_type == MIME_URI_LIST {
                    let data = state.uri_list.clone();
                    // In eigenem Thread schreiben: ein großer Inhalt darf den Event-Loop nicht blockieren.
                    std::thread::spawn(move || {
                        let mut f = File::from(fd); // schließt den fd beim Drop → Empfänger sieht EOF
                        let _ = f.write_all(data.as_bytes());
                    });
                }
            }
            // Ab Version 3 kommt `DndFinished`, sonst nur `Cancelled`/`DndDropPerformed`.
            wl_data_source::Event::DndDropPerformed => {
                state.drop_deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
            }
            wl_data_source::Event::DndFinished | wl_data_source::Event::Cancelled => {
                if state.source.as_ref().map(|s| s.id()) == Some(src.id()) {
                    state.end_drag();
                }
            }
            _ => {}
        }
    }
}

// ───────────────────────── Drag-Symbol ─────────────────────────

/// Zeichnet ein kleines Dokument-Symbol (bei mehreren Dateien gestapelt) als ARGB8888.
fn render_icon(accent: [u8; 3], count: usize) -> (Vec<u8>, i32, i32) {
    let (w, h) = (64i32, 72i32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut put = |x: i32, y: i32, r: u8, g: u8, b: u8, a: u8| {
        if x < 0 || y < 0 || x >= w || y >= h {
            return;
        }
        // vormultipliziertes ARGB (little endian: B G R A)
        let i = ((y * w + x) * 4) as usize;
        let m = |c: u8| ((c as u32 * a as u32) / 255) as u8;
        px[i] = m(b);
        px[i + 1] = m(g);
        px[i + 2] = m(r);
        px[i + 3] = a;
    };
    let card = |ox: i32, oy: i32, put: &mut dyn FnMut(i32, i32, u8, u8, u8, u8)| {
        let (cw, ch) = (40, 52);
        for y in 0..ch {
            for x in 0..cw {
                let edge = x == 0 || y == 0 || x == cw - 1 || y == ch - 1;
                let band = y > ch * 55 / 100 && y < ch * 80 / 100;
                let fold = x > cw - 11 && y < 11 && (x - (cw - 11)) > y;
                if fold {
                    continue;
                }
                if edge {
                    put(ox + x, oy + y, 150, 150, 150, 255);
                } else if band {
                    put(ox + x, oy + y, accent[0], accent[1], accent[2], 255);
                } else {
                    put(ox + x, oy + y, 255, 255, 255, 255);
                }
            }
        }
    };
    if count > 1 {
        card(18, 14, &mut put);
    }
    card(4, 4, &mut put);
    (px, w, h)
}

fn make_icon(
    st: &mut State,
    qh: &QueueHandle<State>,
    accent: [u8; 3],
    count: usize,
) -> Option<wl_surface::WlSurface> {
    let comp = st.compositor.as_ref()?;
    let shm = st.shm.as_ref()?;
    let (px, w, h) = render_icon(accent, count);
    // Anonymer Speicher: Datei in $XDG_RUNTIME_DIR, sofort gelöscht.
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("k42-dnd-icon-{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    f.write_all(&px).ok()?;
    let pool = shm.create_pool(f.as_fd(), px.len() as i32, qh, ());
    let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    let surf = comp.create_surface(qh, ());
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    st.icon_buffer = Some(buf);
    Some(surf)
}

// ───────────────────────── Thread ─────────────────────────

fn run(display: *mut c_void, surface: *mut c_void, rx: Receiver<Request>) -> Result<(), String> {
    use wayland_backend::client::{Backend, ObjectId};

    // Dieselbe wl_display wie winit (kein eigener Socket → gleiche Seriennummern/Client).
    let backend = unsafe { Backend::from_foreign_display(display as *mut _) };
    let conn = Connection::from_backend(backend);
    let origin_id = unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface as *mut _) }
        .map_err(|e| format!("Surface: {e}"))?;
    let origin = wl_surface::WlSurface::from_id(&conn, origin_id).map_err(|e| format!("Surface: {e}"))?;

    let mut queue: EventQueue<State> = conn.new_event_queue();
    let qh = queue.handle();
    let mut st = State {
        compositor: None,
        shm: None,
        manager: None,
        seat: None,
        pointer: None,
        touch: None,
        data_device: None,
        grab: None,
        source: None,
        uri_list: String::new(),
        icon_surface: None,
        icon_buffer: None,
        drop_deadline: None,
    };
    conn.display().get_registry(&qh, ());

    loop {
        // Datengerät anlegen, sobald Registry-Events Manager und Seat geliefert haben.
        if st.data_device.is_none() {
            if let (Some(m), Some(sd)) = (st.manager.clone(), st.seat.clone()) {
                st.data_device = Some(m.get_data_device(&sd, &qh, ()));
            }
        }

        if st.drop_deadline.map_or(false, |t| std::time::Instant::now() >= t) && st.source.is_some() {
            st.end_drag(); // Ziel hat den Drop nie bestätigt → nicht ewig „aktiv“ bleiben
        }

        // Anfrage der UI?
        if let Ok(req) = rx.try_recv() {
            if !begin(&mut st, &qh, &origin, req) {
                if let Some(g) = GLOBAL.get() {
                    g.active.store(false, Ordering::SeqCst);
                }
                wake_ui();
            }
        }

        // Ereignisse verarbeiten. winit liest vom selben Socket mit und kann unsere Events
        // in unsere Queue legen, ohne dass unser `poll` aufwacht → kurzes Timeout statt
        // endlosem Blockieren (und deshalb auch kein `roundtrip`/`blocking_dispatch`).
        queue.dispatch_pending(&mut st).map_err(|e| e.to_string())?;
        let _ = queue.flush();
        if let Some(guard) = conn.prepare_read() {
            if wait_readable(conn.backend().poll_fd().as_raw_fd(), 15) {
                let _ = guard.read();
            }
            // sonst: Guard fällt weg → Lesen abgebrochen
        }
        queue.dispatch_pending(&mut st).map_err(|e| e.to_string())?;
    }
}

fn wait_readable(fd: i32, ms: i32) -> bool {
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    extern "C" {
        fn poll(fds: *mut PollFd, n: u64, timeout: i32) -> i32;
    }
    let mut p = PollFd { fd, events: 1 /* POLLIN */, revents: 0 };
    unsafe { poll(&mut p, 1, ms) > 0 && (p.revents & 1) != 0 }
}

fn begin(
    st: &mut State,
    qh: &QueueHandle<State>,
    origin: &wl_surface::WlSurface,
    req: Request,
) -> bool {
    let Some(manager) = st.manager.clone() else { return false };
    let Some((serial, _kind)) = st.grab.take() else {
        eprintln!("[dnd] kein gedrückter Mausknopf/Finger → Drag nicht möglich");
        return false;
    };
    let Some(device) = st.data_device.clone() else { return false };
    let source = manager.create_data_source(qh, ());
    source.offer(MIME_URI_LIST.to_string());
    source.set_actions(
        wl_data_device_manager::DndAction::Copy
            | wl_data_device_manager::DndAction::Move
            | wl_data_device_manager::DndAction::Ask,
    );
    st.uri_list = req.uri_list;
    let icon = make_icon(st, qh, req.accent, req.count);
    device.start_drag(Some(&source), origin, icon.as_ref(), serial);
    st.source = Some(source);
    st.icon_surface = icon;
    true
}
