use super::*;
use egui::{pos2, vec2, Align, Layout, Pos2, Rect, Sense, Stroke};
use egui_extras::{Column, TableBuilder};
use fluent_bundle::FluentValue;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::process::Command;

#[derive(Clone, Debug)]
struct RemovableDevice {
    label: String,
    mountpoint: Option<PathBuf>,
    dev_path: Option<PathBuf>,
    kind_icon: &'static str,
}

struct MenuInfo<'a> {
    has_clip: bool,
    local: bool,
    is_ftp: bool,
    in_trash: bool,
    multi: bool,
    dual: bool,
    accent: Color32,
    i18n: &'a I18n,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum GestureMode {
    #[default]
    None,
    RubberBand,
    /// Touch: Finger is on an entry, waiting for a long press (otherwise, scroll/tap).
    TouchPending,
    DragItems,
}

/// How long the finger must remain still before a touch-drag begins.
const LONG_PRESS: Duration = Duration::from_millis(420);
/// Motion threshold (pixels): Mouse 4, Finger 12 (finger “shaking”).
const DRAG_SLOP_MOUSE: f32 = 4.0;
const DRAG_SLOP_TOUCH: f32 = 12.0;

#[derive(Clone, Default)]
struct PointerGesture {
    mode: GestureMode,
    start_pos: Option<Pos2>,
    base_sel: HashSet<PathBuf>,
    drag_items: Vec<Item>,
    did_drag: bool,
    origin: Option<Pos2>,
    /// The current gesture comes from a touchscreen.
    touch: bool,
    press_time: Option<Instant>,
    touch_vi: usize,
    /// System Drag (exit window) has already been attempted.
    ext_tried: bool,
}

/// Command bar icon button: Theme icon, otherwise text icon; name appears only as a tooltip.
fn icon_button(ui: &mut egui::Ui, names: &[&str], glyph: &str, tip: &str, enabled: bool, selected: bool, size: f32) -> egui::Response {
    let fg = ui.visuals().text_color();
    let btn = match icons::action_icon(ui.ctx(), names, size, fg) {
        Some(tex) => egui::Button::image(egui::Image::new(egui::load::SizedTexture::new(tex, egui::vec2(size, size)))),
        None => egui::Button::new(RichText::new(glyph).size(size * 0.85)),
    }
    .min_size(egui::vec2(size + 12.0, size + 8.0))
    .selected(selected);
    let r = ui.add_enabled(enabled, btn);
    if enabled { r.on_hover_text(tip) } else { r.on_disabled_hover_text(tip) }
}

/// Like `icon_button`, but it opens a menu
fn icon_menu<R>(ui: &mut egui::Ui, names: &[&str], glyph: &str, tip: &str, size: f32, content: impl FnOnce(&mut egui::Ui) -> R) {
    let fg = ui.visuals().text_color();
    match icons::action_icon(ui.ctx(), names, size, fg) {
        Some(tex) => {
            let img = egui::Image::new(egui::load::SizedTexture::new(tex, egui::vec2(size, size)));
            ui.menu_image_button(img, content).response.on_hover_text(tip);
        }
        None => {
            ui.menu_button(RichText::new(glyph).size(size * 0.85), content).response.on_hover_text(tip);
        }
    }
}

impl ExplorerApp {
    // ───────────── Command Bar (top) ─────────────

    pub(super) fn command_bar(&mut self, ctx: &egui::Context) {
        let mut cmd: Option<Cmd> = None;
        let mut open_settings = false;
        let g = self.active;
        let (has_sel, one_sel) = {
            let t = self.t(g);
            (!t.selected.is_empty(), t.selected.len() == 1)
        };
        let (sort_key, sort_asc) = (self.t(g).sort_key, self.t(g).sort_asc);
        let has_clip = !self.clipboard.is_empty();
        let (view_mode, dual, show_hidden, dark, use_plasma, internal, accent) = (
            self.view_mode,
            self.dual,
            self.show_hidden,
            self.dark,
            self.use_plasma,
            self.internal_open,
            self.accent,
        );
        let show_preview = self.show_preview;
        let tablet = self.tablet;
        let isz: f32 = if tablet { 28.0 } else { 20.0 };
        let use_icon_theme = icons::use_theme();
        let i18n = &self.i18n;
        let preview_label = {
            let t = i18n.t("view-preview");
            if t == "view-preview" { "Preview pane (Alt+P)".to_string() } else { t }
        };

        let ui_label = i18n.t("file_explorer");
        let tablet_label = {
            let t = i18n.t("nav-tablet");
            if t == "nav-tablet" { "Tablet".to_string() } else { t }
        };
        let icon_theme_label = {
            let t = i18n.t("view-icon-theme");
            if t == "view-icon-theme" { "System-Icon-Theme verwenden".to_string() } else { t }
        };

        egui::TopBottomPanel::top("cmdbar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                // ui.label(RichText::new("📁 K⁴² 📂").strong().size(19.0).color(accent));
                ui.add_space(10.0);
                icon_menu(ui, &["document-new", "list-add"], "＋", &i18n.t("menu-new"), isz, |ui| {
                    item(ui, &i18n.t("action-folder"), true, &mut cmd, Cmd::MkDir);
                    item(ui, &i18n.t("action-text-file"), true, &mut cmd, Cmd::NewFile);
                    item(ui, &i18n.t("action-new-tab"), true, &mut cmd, Cmd::NewTab);
                });
                ui.separator();
                if icon_button(ui, &["edit-cut"], "✂", &i18n.t("action-cut"), has_sel, false, isz).clicked() { cmd = Some(Cmd::Cut); }
                if icon_button(ui, &["edit-copy"], "📄", &i18n.t("action-copy"), has_sel, false, isz).clicked() { cmd = Some(Cmd::CopyClip); }
                if icon_button(ui, &["edit-paste"], "📋", &i18n.t("action-paste"), has_clip, false, isz).clicked() { cmd = Some(Cmd::Paste); }
                if icon_button(ui, &["edit-rename", "document-edit"], "✏", &i18n.t("action-rename"), one_sel, false, isz).clicked() { cmd = Some(Cmd::Rename); }
                if icon_button(ui, &["edit-delete", "user-trash"], "🗑", &i18n.t("action-delete"), has_sel, false, isz).clicked() { cmd = Some(Cmd::Delete); }
                ui.separator();
                icon_menu(ui, &["view-sort-ascending", "view-sort"], "↕", &i18n.t("menu-sort"), isz, |ui| {
                    for (k, key) in [
                        (SortKey::Name, "sort-name"),
                        (SortKey::Date, "sort-date"),
                        (SortKey::Size, "sort-size"),
                        (SortKey::Kind, "sort-kind"),
                    ] {
                        let base = i18n.t(key);
                        let label = if sort_key == k {
                            format!("{base} – {}", if sort_asc { i18n.t("sort-asc") } else { i18n.t("sort-desc") })
                        } else {
                            base
                        };
                        if ui.selectable_label(sort_key == k, label).clicked() {
                            cmd = Some(Cmd::SortBy(k));
                            ui.close_menu();
                        }
                    }
                });
                icon_menu(ui, &["view-list-icons", "view-choose", "view-grid"], "☰", &i18n.t("menu-view"), isz, |ui| {
                    if ui.selectable_label(view_mode == ViewMode::Icons, i18n.t("view-icons")).clicked() {
                        cmd = Some(Cmd::ViewIcons);
                        ui.close_menu();
                    }
                    if ui.selectable_label(view_mode == ViewMode::Details, i18n.t("view-details")).clicked() {
                        cmd = Some(Cmd::ViewDetails);
                        ui.close_menu();
                    }
                    ui.separator();
                    let r = ui.add(egui::Slider::new(&mut self.icon_size, 40.0..=160.0).text(i18n.t("view-icon-size")));
                    if r.drag_stopped() {
                        cmd = Some(Cmd::ViewIcons);
                    }
                    ui.separator();
                    let mut sh = show_hidden;
                    if ui.checkbox(&mut sh, i18n.t("view-show-hidden")).clicked() {
                        cmd = Some(Cmd::ToggleHidden);
                        ui.close_menu();
                    }
                    let mut io = internal;
                    if ui.checkbox(&mut io, i18n.t("view-internal-open")).clicked() {
                        cmd = Some(Cmd::ToggleInternal);
                        ui.close_menu();
                    }
                    let mut sp = show_preview;
                    if ui.checkbox(&mut sp, preview_label.as_str()).clicked() {
                        cmd = Some(Cmd::TogglePreview);
                        ui.close_menu();
                    }
                    let mut ut = use_icon_theme;
                    if ui.checkbox(&mut ut, icon_theme_label.as_str()).clicked() {
                        cmd = Some(Cmd::ToggleIconTheme);
                        ui.close_menu();
                    }
                    ui.separator();
                    let mut up = use_plasma;
                    if ui.checkbox(&mut up, i18n.t("view-kde-colors")).clicked() {
                        cmd = Some(Cmd::TogglePlasma);
                        ui.close_menu();
                    }
                    if !use_plasma {
                        let mut dk = dark;
                        if ui.checkbox(&mut dk, i18n.t("view-dark-mode")).clicked() {
                            cmd = Some(Cmd::ToggleDark);
                            ui.close_menu();
                        }
                    }
                });
                // Rechte Symbole (Reihenfolge von rechts nach links)
                let (t_settings, t_net, t_dual) = (i18n.t("settings-title"), i18n.t("nav-net-cloud"), i18n.t("nav-dual-pane"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, &["configure", "preferences-system"], "⚙", &t_settings, true, false, isz).clicked() {
                        open_settings = true;
                    }
                    if icon_button(ui, &["folder-cloud", "folder-remote", "network-server", "network-workgroup"], "🌐", &t_net, true, false, isz).clicked() {
                        cmd = Some(Cmd::Manager);
                    }
                    ui.separator();
                    if icon_button(ui, &["tablet", "input-tablet", "computer-tablet"], "📱", &tablet_label, true, tablet, isz).clicked() {
                        cmd = Some(Cmd::ToggleTablet);
                    }
                    if icon_button(ui, &["view-split-left-right", "view-right-new"], "◫", &t_dual, true, dual, isz).clicked() {
                        cmd = Some(Cmd::ToggleDual);
                    }
                });
            });
            ui.add_space(4.0);
        });
        if open_settings {
            self.draft_lang_override = self.lang_override.clone();
            self.settings_open = true;
        }
        if let Some(c) = cmd {
            self.run_cmd(c);
        }
    }

    // ───────────── Status Bar ─────────────

    pub(super) fn status_bar(&mut self, ctx: &egui::Context) {
        let g = self.active;
        let (n, sel, sel_size) = {
            let t = self.t(g);
            let sel = t.selection();
            (t.view.len(), sel.len(), sel.iter().filter(|e| !e.is_dir).map(|e| e.size).sum::<u64>())
        };
        let clip = self.clipboard.len();
        let icons_mode = self.view_mode == ViewMode::Icons;
        let mut save = false;
        let i18n = &self.i18n;

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(i18n.tf("status-elements", &[("count", FluentValue::from(n))]));
                if sel > 0 {
                    ui.separator();
                    let sz = fmt_size(sel_size);
                    ui.label(i18n.tf(
                        "status-selected",
                        &[
                            ("count", FluentValue::from(sel)),
                            ("size", FluentValue::from(sz.as_str())),
                        ],
                    ));
                }
                if !self.status.is_empty() {
                    ui.separator();
                    ui.label(self.status.as_str());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icons_mode {
                        let r = ui.add(egui::Slider::new(&mut self.icon_size, 40.0..=160.0).show_value(false));
                        if r.drag_stopped() {
                            save = true;
                        }
                    }
                    if clip > 0 {
                        let txt = i18n.tf("status-clipboard", &[("count", FluentValue::from(clip))]);
                        ui.label(RichText::new(txt).weak());
                    }
                });
            });
        });
        if save {
            self.save_settings();
        }
    }

    // ───────────── Sidebar (including removable media & mounted ISOs) ─────────────

    pub(super) fn sidebar(&mut self, ctx: &egui::Context) {
        let g = self.active;
        let cwd = self.t(g).cwd.clone();
        let is_local = self.t(g).source == Loc::Local;
        let mut nav: Option<PathBuf> = None;
        let mut dev: Option<(MountInfo, DevCmd)> = None;
        let mut rem_action: Option<(RemovableDevice, bool)> = None;
        let mut cmd: Option<Cmd> = None;
        let mut props_path: Option<PathBuf> = None;

        let home = dirs::home_dir();
        let trash_dir = home.as_ref().map(|h| h.join(".local/share/Trash/files"));
        let sys_name = |p: &Option<PathBuf>, fallback: &str| -> String {
            p.as_ref()
                .and_then(|dir| dir.file_name())
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| fallback.to_string())
        };

        let desktop_p = dirs::desktop_dir();
        let docs_p = dirs::document_dir();
        let dl_p = dirs::download_dir();
        let pic_p = dirs::picture_dir();
        let mus_p = dirs::audio_dir();
        let vid_p = dirs::video_dir();

        let favs: Vec<(&str, String, Option<PathBuf>)> = vec![
            ("🏠", self.i18n.t("sidebar-home"), home.clone()),
            ("🖥", sys_name(&desktop_p, "Desktop"), desktop_p),
            ("📄", sys_name(&docs_p, "Documents"), docs_p),
            ("⬇", sys_name(&dl_p, "Downloads"), dl_p),
            ("🖼", sys_name(&pic_p, "Pictures"), pic_p),
            ("🎵", sys_name(&mus_p, "Music"), mus_p),
            ("🎬", sys_name(&vid_p, "Videos"), vid_p),
            ("🗑", self.i18n.t("sidebar-trash"), trash_dir.clone()),
        ];
        let removables = collect_removable_devices(&self.mounts, home.as_deref());
        let is_removable_mp = |mp: &Path| -> bool {
            mp.starts_with("/run/media") || mp.starts_with("/media")
        };
        let tablet = self.tablet;
        let i18n = &self.i18n;

        egui::SidePanel::left("sidebar")
            .default_width(if tablet { 300.0 } else { 235.0 })
            .min_width(if tablet { 240.0 } else { 170.0 })
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if tablet {
                        // Touch: größere Schrift und höhere Zeilen in der Seitenleiste
                        let st = ui.style_mut();
                        for (_, f) in st.text_styles.iter_mut() {
                            f.size *= 1.3;
                        }
                        st.spacing.interact_size.y = 46.0;
                        st.spacing.item_spacing.y = 10.0;
                    }
                    let head = |ui: &mut egui::Ui, t: &str| {
                        ui.add_space(8.0);
                        ui.label(RichText::new(t).small().strong().weak());
                    };
                    head(ui, &i18n.t("sidebar-favorites"));
                    let mut fav_row = |ui: &mut egui::Ui| {
                    for (icon, name, p) in &favs {
                        if let Some(p) = p {
                            if p.is_dir() {
                                let sel = is_local && cwd == *p;
                                let r = if tablet {
                                    // nur Symbol (Name als Tooltip) – Heim/Papierkorb & Co. erkennt man am Bild
                                    let names: &[&str] = match *icon {
                                        "🏠" => &["user-home", "go-home"],
                                        "🖥" => &["user-desktop", "folder-desktop"],
                                        "📄" => &["folder-documents", "folder-text"],
                                        "⬇" => &["folder-download"],
                                        "🖼" => &["folder-pictures", "folder-image"],
                                        "🎵" => &["folder-music", "folder-sound"],
                                        "🎬" => &["folder-videos", "folder-video"],
                                        "🗑" => &["user-trash", "edit-delete"],
                                        _ => &[],
                                    };
                                    let fg = ui.visuals().text_color();
                                    let btn = match icons::action_icon(ui.ctx(), names, 36.0, fg) {
                                        Some(t) => egui::Button::image(egui::Image::new(egui::load::SizedTexture::new(t, egui::vec2(36.0, 36.0)))),
                                        None => egui::Button::new(RichText::new(*icon).size(30.0)),
                                    }
                                    .min_size(egui::vec2(60.0, 56.0))
                                    .selected(sel);
                                    ui.add(btn).on_hover_text(name.as_str())
                                } else {
                                    ui.selectable_label(sel, format!("{icon}  {name}"))
                                };
                                if r.clicked() {
                                    nav = Some(p.clone());
                                }
                                let is_trash = trash_dir.as_ref() == Some(p);
                                r.context_menu(|ui| {
                                    if ui.button(i18n.t("ctx-open")).clicked() {
                                        nav = Some(p.clone());
                                        ui.close_menu();
                                    }
                                    if is_trash {
                                        ui.separator();
                                        item(ui, &i18n.t("trash-restore-all"), true, &mut cmd, Cmd::TrashRestoreAll);
                                        item(ui, &i18n.t("trash-empty"), true, &mut cmd, Cmd::TrashEmpty);
                                    }
                                    ui.separator();
                                    if ui.button(i18n.t("ctx-properties")).clicked() {
                                        props_path = Some(p.clone());
                                        ui.close_menu();
                                    }
                                });
                            }
                        }
                    }
                    };
                    if tablet {
                        ui.horizontal_wrapped(|ui| fav_row(ui));
                    } else {
                        fav_row(ui);
                    }

                    head(ui, &i18n.t("sidebar-devices"));
                    let root_r = ui.selectable_label(
                        is_local && cwd == Path::new("/"),
                        format!("🖴  {}", i18n.t("sidebar-filesystem")),
                    );
                    if root_r.clicked() {
                        nav = Some(PathBuf::from("/"));
                    }
                    root_r.context_menu(|ui| {
                        if ui.button(i18n.t("ctx-properties")).clicked() {
                            props_path = Some(PathBuf::from("/"));
                            ui.close_menu();
                        }
                    });

                    for m in self
                        .mounts
                        .iter()
                        .filter(|m| m.is_listed() && !m.is_network() && !is_removable_mp(&m.mp))
                    {
                        let r = ui.selectable_label(is_local && cwd.starts_with(&m.mp), format!("💾  {}", m.label()));
                        if r.clicked() {
                            nav = Some(m.mp.clone());
                        }
                        r.context_menu(|ui| {
                            if ui.button(i18n.t("media-unmount")).clicked() {
                                dev = Some((m.clone(), DevCmd::Umount));
                                ui.close_menu();
                            }
                            if ui.button(i18n.t("ctx-properties")).clicked() {
                                props_path = Some(m.mp.clone());
                                ui.close_menu();
                            }
                        });
                    }

                    for rd in &removables {
                        let sel = rd
                            .mountpoint
                            .as_ref()
                            .map_or(false, |mp| is_local && cwd.starts_with(mp));
                        let suffix = if rd.mountpoint.is_none() {
                            format!(" {}", i18n.t("media-not-mounted"))
                        } else {
                            String::new()
                        };
                        let r = ui.selectable_label(sel, format!("{}  {}{}", rd.kind_icon, rd.label, suffix));
                        if r.clicked() {
                            if let Some(mp) = &rd.mountpoint {
                                nav = Some(mp.clone());
                            } else {
                                rem_action = Some((rd.clone(), true));
                            }
                        }
                        r.context_menu(|ui| {
                            if rd.mountpoint.is_some() {
                                if ui.button(i18n.t("media-eject")).clicked() {
                                    rem_action = Some((rd.clone(), false));
                                    ui.close_menu();
                                }
                            } else if ui.button(i18n.t("media-mount")).clicked() {
                                rem_action = Some((rd.clone(), true));
                                ui.close_menu();
                            }
                            if let Some(mp) = &rd.mountpoint {
                                if ui.button(i18n.t("ctx-properties")).clicked() {
                                    props_path = Some(mp.clone());
                                    ui.close_menu();
                                }
                            }
                        });
                    }

                    head(ui, &i18n.t("nav-net-cloud").to_uppercase());
                    for m in self.mounts.iter().filter(|m| m.is_network()) {
                        let r = ui
                            .selectable_label(is_local && cwd.starts_with(&m.mp), format!("🌐  {}", m.label()))
                            .on_hover_text(format!("{} ({}) → {}", m.src, m.fstype, m.mp.display()));
                        if r.clicked() {
                            nav = Some(m.mp.clone());
                        }
                        r.context_menu(|ui| {
                            if ui.button(i18n.t("media-unmount")).clicked() {
                                dev = Some((m.clone(), DevCmd::Umount));
                                ui.close_menu();
                            }
                            if ui.button(i18n.t("media-persist")).clicked() {
                                dev = Some((m.clone(), DevCmd::Persist));
                                ui.close_menu();
                            }
                            if ui.button(i18n.t("media-remove-persist")).clicked() {
                                dev = Some((m.clone(), DevCmd::RemovePersist));
                                ui.close_menu();
                            }
                            if ui.button(i18n.t("ctx-properties")).clicked() {
                                props_path = Some(m.mp.clone());
                                ui.close_menu();
                            }
                        });
                    }
                    ui.add_space(4.0);
                    for (i, c) in self.connections.iter().enumerate() {
                        let r = ui.selectable_label(false, format!("☁  {}  ·  {}", c.name, c.kind.label()));
                        if r.clicked() {
                            cmd = Some(Cmd::ConnectSaved(i));
                        }
                        r.context_menu(|ui| {
                            item(ui, &i18n.t("conn-connect"), true, &mut cmd, Cmd::ConnectSaved(i));
                            item(ui, &i18n.t("conn-manage"), true, &mut cmd, Cmd::Manager);
                        });
                    }
                    ui.add_space(6.0);
                    if ui.button(i18n.t("conn-manage-all")).clicked() {
                        cmd = Some(Cmd::Manager);
                    }
                });
            });

        if let Some(p) = nav {
            self.goto(g, Loc::Local, p, true, None);
        }
        if let Some((m, c)) = dev {
            self.dev_cmd(m, c);
        }
        if let Some((rd, do_mount)) = rem_action {
            self.handle_removable_action(g, rd, do_mount);
        }
        if let Some(p) = props_path {
            self.open_props_for_path(p);
        }
        if let Some(c) = cmd {
            self.run_cmd(c);
        }
    }

    fn handle_removable_action(&mut self, g: usize, rd: RemovableDevice, do_mount: bool) {
        if do_mount {
            let Some(dev_path) = rd.dev_path else {
                self.status = self.i18n.tf("removable-no-dev", &[("label", FluentValue::from(rd.label.as_str()))]);
                return;
            };
            let out = Command::new("udisksctl")
                .args(["mount", "-b", &dev_path.to_string_lossy()])
                .output();
            match out {
                Ok(o) if o.status.success() => {
                    let stdout = String::from_utf8_lossy(&o.stdout);
                    self.refresh_mounts();
                    let target = stdout
                        .split(" at ")
                        .nth(1)
                        .map(|s| s.trim().trim_end_matches('.').to_string())
                        .map(PathBuf::from)
                        .or_else(|| {
                            dirs::home_dir()
                                .and_then(|h| h.file_name().map(|u| PathBuf::from("/run/media").join(u).join(&rd.label)))
                                .filter(|p| p.is_dir())
                        });
                    if let Some(mp) = target {
                        self.goto(g, Loc::Local, mp, true, None);
                    }
                    self.status = self.i18n.tf("removable-mounted", &[("label", FluentValue::from(rd.label.as_str()))]);
                }
                Ok(o) => {
                    let err_s = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    self.status = self.i18n.tf(
                        "removable-mount-failed",
                        &[
                            ("label", FluentValue::from(rd.label.as_str())),
                            ("err", FluentValue::from(err_s.as_str())),
                        ],
                    );
                }
                Err(e) => {
                    let err_s = e.to_string();
                    self.status = self.i18n.tf("removable-udisks-unavail", &[("err", FluentValue::from(err_s.as_str()))]);
                }
            }
        } else if let Some(mp) = rd.mountpoint {
            let dev_str = rd.dev_path.as_ref().map(|p| p.to_string_lossy().to_string());
            let mut ok = Command::new("udisksctl")
                .args(["unmount", "-p", &mp.to_string_lossy()])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if !ok {
                if let Some(ref b) = dev_str {
                    ok = Command::new("udisksctl")
                        .args(["unmount", "-b", b])
                        .output()
                        .map(|o| o.status.success())
                        .unwrap_or(false);
                }
            }
            if !ok {
                ok = Command::new("umount")
                    .arg(&mp)
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false);
            }
            if let Some(ref b) = dev_str {
                if b.starts_with("/dev/loop") {
                    let _ = Command::new("udisksctl").args(["loop-delete", "-b", b]).output();
                }
            }
            self.refresh_mounts();
            if ok {
                self.status = self.i18n.tf("removable-unmounted", &[("label", FluentValue::from(rd.label.as_str()))]);
            } else {
                self.status = self.i18n.tf("removable-unmount-failed", &[("label", FluentValue::from(rd.label.as_str()))]);
            }
        }
    }

    pub fn mount_iso_file(&mut self, g: usize, iso_path: &Path) {
        let setup = Command::new("udisksctl")
            .args(["loop-setup", "-r", "-f", &iso_path.to_string_lossy()])
            .output();
        let Ok(out) = setup else {
            self.status = self.i18n.t("err-udisks-missing");
            return;
        };
        if !out.status.success() {
            let err_s = String::from_utf8_lossy(&out.stderr).trim().to_string();
            self.status = self.i18n.tf("err-iso-loop-failed", &[("err", FluentValue::from(err_s.as_str()))]);
            return;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let loop_dev = stdout
            .split_whitespace()
            .find(|tok| tok.starts_with("/dev/loop"))
            .map(|s| s.trim_end_matches('.').to_string());

        let Some(dev) = loop_dev else {
            let out_s = stdout.trim().to_string();
            self.status = self.i18n.tf("err-iso-loop-dev", &[("out", FluentValue::from(out_s.as_str()))]);
            return;
        };

        let mnt = Command::new("udisksctl")
            .args(["mount", "-b", &dev])
            .output();
        match mnt {
            Ok(mo) if mo.status.success() => {
                let m_out = String::from_utf8_lossy(&mo.stdout);
                self.refresh_mounts();
                if let Some(mp_str) = m_out.split(" at ").nth(1) {
                    let mp = PathBuf::from(mp_str.trim().trim_end_matches('.'));
                    self.goto(g, Loc::Local, mp, true, None);
                }
                let fname = file_name(iso_path);
                self.status = self.i18n.tf(
                    "iso-mounted",
                    &[
                        ("name", FluentValue::from(fname.as_str())),
                        ("dev", FluentValue::from(dev.as_str())),
                    ],
                );
            }
            Ok(mo) => {
                let _ = Command::new("udisksctl").args(["loop-delete", "-b", &dev]).output();
                let err_s = String::from_utf8_lossy(&mo.stderr).trim().to_string();
                self.status = self.i18n.tf("err-iso-mount-failed", &[("err", FluentValue::from(err_s.as_str()))]);
            }
            Err(e) => {
                let _ = Command::new("udisksctl").args(["loop-delete", "-b", &dev]).output();
                let err_s = e.to_string();
                self.status = self.i18n.tf("err-iso-mount-failed", &[("err", FluentValue::from(err_s.as_str()))]);
            }
        }
    }

    // ───────────── Group (Tabs + Navigation + Area Search + File View) ─────────────

    pub(super) fn draw_group(&mut self, ui: &mut egui::Ui, g: usize) {
        let rect = ui.max_rect();
        ui.data_mut(|d| d.insert_temp(egui::Id::new(("pane_rect", g)), rect));

        let pressed = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().map_or(false, |p| rect.contains(p)));
        if pressed {
            self.active = g;
        }
        let active = self.active == g || !self.dual;
        self.tab_bar(ui, g);
        self.nav_bar(ui, g);
        ui.add_space(2.0);

        let show_search_panel = {
            let t = &self.groups[g].tabs[self.groups[g].cur];
            !t.search_query.trim().is_empty() && t.search_active
        };
        if show_search_panel {
            self.search_results_panel(ui, g);
            return;
        }

        let cur = self.groups[g].cur;
        let cut: HashSet<PathBuf> = if self.clip_cut {
            self.clipboard.iter().map(|i| i.path.clone()).collect()
        } else {
            HashSet::new()
        };
        let local = self.groups[g].tabs[cur].source == Loc::Local;
        let is_ftp = matches!(self.groups[g].tabs[cur].source, Loc::Ftp(_));
        let in_trash = local
            && dirs::home_dir()
                .map(|h| self.groups[g].tabs[cur].cwd.starts_with(h.join(".local/share/Trash/files")))
                .unwrap_or(false);
        let other_target = if self.dual {
            let og = 1 - g;
            let ocur = self.groups[og].cur;
            let orect = ui.data(|d| d.get_temp::<Rect>(egui::Id::new(("pane_rect", og))));
            orect.map(|r| (r, self.groups[og].tabs[ocur].cwd.clone()))
        } else {
            None
        };

        let info = MenuInfo {
            has_clip: !self.clipboard.is_empty(),
            local,
            is_ftp,
            in_trash,
            multi: self.groups[g].tabs[cur].selected.len() > 1,
            dual: self.dual,
            accent: self.accent,
            i18n: &self.i18n,
        };
        let size = if self.tablet { self.icon_size.max(110.0) } else { self.icon_size };
        let evs = match self.view_mode {
            ViewMode::Icons => {
                let tab = &mut self.groups[g].tabs[cur];
                draw_icons(ui, tab, &mut self.thumbs, local, size, active, &cut, &info, other_target)
            }
            ViewMode::Details => {
                let tab = &mut self.groups[g].tabs[cur];
                draw_details(ui, tab, &mut self.thumbs, local, &cut, &info, other_target)
            }
        };
        for ev in evs {
            self.apply_ev(g, ev);
        }
    }

    fn search_results_panel(&mut self, ui: &mut egui::Ui, g: usize) {
        let cur = self.groups[g].cur;
        let (query, cwd, hits, searching) = {
            let t = &self.groups[g].tabs[cur];
            (t.search_query.clone(), t.cwd.clone(), t.search_hits.clone(), t.searching)
        };

        let mut open_target: Option<PathBuf> = None;
        let mut close_search = false;
        let i18n = &self.i18n;

        ui.horizontal(|ui| {
            let path_s = cwd.display().to_string();
            ui.label(
                RichText::new(i18n.tf(
                    "search-results",
                    &[
                        ("query", FluentValue::from(query.as_str())),
                        ("path", FluentValue::from(path_s.as_str())),
                    ],
                ))
                .strong(),
            );
            if searching {
                ui.spinner();
            } else {
                ui.label(
                    RichText::new(i18n.tf("search-hits", &[("count", FluentValue::from(hits.len()))]))
                        .weak(),
                );
            }
            if ui.small_button(i18n.t("search-close")).clicked() {
                close_search = true;
            }
        });
        ui.separator();

        egui::ScrollArea::vertical().show(ui, |ui| {
            if hits.is_empty() && !searching {
                ui.label(RichText::new(i18n.t("search-none")).weak());
            }
            for p in hits {
                let is_dir = p.is_dir();
                let icon = if is_dir { "📁" } else { "📄" };
                let name = p
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| p.display().to_string());
                if ui
                    .selectable_label(false, format!("{icon}  {name}   —   {}", p.display()))
                    .clicked()
                {
                    open_target = Some(p);
                }
            }
        });

        if close_search {
            let t = &mut self.groups[g].tabs[cur];
            t.search_gen = t.search_gen.wrapping_add(1);
            t.searching = false;
            t.search_active = false;
            t.search_query.clear();
            t.search_hits.clear();
        }
        if let Some(p) = open_target {
            if p.is_dir() {
                let t = &mut self.groups[g].tabs[cur];
                t.searching = false;
                t.search_active = false;
                self.goto(g, Loc::Local, p, true, None);
            } else if let Some(parent) = p.parent() {
                let t = &mut self.groups[g].tabs[cur];
                t.searching = false;
                t.search_active = false;
                let fname = p.file_name().map(|s| s.to_string_lossy().to_string());
                self.goto(g, Loc::Local, parent.to_path_buf(), true, fname);
            }
        }
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui, g: usize) {
        let mut switch: Option<usize> = None;
        let mut close: Option<usize> = None;
        let mut new = false;
        let cur = self.groups[g].cur;
        let n = self.groups[g].tabs.len();
        let titles: Vec<String> = self.groups[g].tabs.iter().map(|t| t.title()).collect();
        let i18n = &self.i18n;
        ui.horizontal(|ui| {
            for (i, title) in titles.iter().enumerate() {
                let r = ui.selectable_label(i == cur, title.as_str());
                if r.clicked() {
                    switch = Some(i);
                }
                if r.middle_clicked() {
                    close = Some(i);
                }
                if n > 1 && ui.small_button("×").on_hover_text(i18n.t("btn-close")).clicked() {
                    close = Some(i);
                }
            }
            if ui.small_button("+").on_hover_text(i18n.t("action-new-tab")).clicked() {
                new = true;
            }
        });
        if let Some(i) = switch {
            self.active = g;
            self.switch_tab(g, i);
        }
        if let Some(i) = close {
            self.active = g;
            self.close_tab(g, i);
        }
        if new {
            self.active = g;
            self.new_tab(g);
        }
    }

    fn nav_bar(&mut self, ui: &mut egui::Ui, g: usize) {
        let mut cmd: Option<Cmd> = None;
        let mut go: Option<PathBuf> = None;
        let mut edit_go: Option<String> = None;
        let mut trigger_search = false;
        let mut clear_search = false;
        let show = self.show_hidden;
        let cur = self.groups[g].cur;
        let (can_back, can_fwd, can_up, uid) = {
            let t = &self.groups[g].tabs[cur];
            (t.hist_pos > 0, t.hist_pos + 1 < t.history.len(), t.cwd.parent().is_some(), t.uid)
        };
        let (prefix, parts): (Option<String>, Vec<(String, PathBuf)>) = {
            let t = &self.groups[g].tabs[cur];
            let prefix = if let Loc::Ftp(c) = &t.source {
                let user = if c.user.is_empty() { "anonymous" } else { c.user.as_str() };
                Some(format!("ftp://{}@{}", user, c.host))
            } else {
                None
            };
            let mut parts = vec![("/".to_string(), PathBuf::from("/"))];
            let mut acc = PathBuf::from("/");
            for c in t.cwd.components() {
                if let std::path::Component::Normal(n) = c {
                    acc.push(n);
                    parts.push((n.to_string_lossy().to_string(), acc.clone()));
                }
            }
            (prefix, parts)
        };
        let i18n = &self.i18n;

        ui.horizontal(|ui| {
            if ui.add_enabled(can_back, egui::Button::new("⬅")).on_hover_text(i18n.t("nav-back")).clicked() {
                cmd = Some(Cmd::Back);
            }
            if ui.add_enabled(can_fwd, egui::Button::new("➡")).on_hover_text(i18n.t("nav-forward")).clicked() {
                cmd = Some(Cmd::Forward);
            }
            if ui.add_enabled(can_up, egui::Button::new("⬆")).on_hover_text(i18n.t("nav-up")).clicked() {
                cmd = Some(Cmd::Up);
            }
            if ui.button("🔄").on_hover_text(i18n.t("nav-refresh")).clicked() {
                cmd = Some(Cmd::Refresh);
            }

            let w = (ui.available_width() - 330.0).max(120.0);
            ui.allocate_ui_with_layout(vec2(w, 32.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(w);
                if self.groups[g].tabs[cur].path_edit {
                    let t = &mut self.groups[g].tabs[cur];
                    let r = ui.add(egui::TextEdit::singleline(&mut t.path_text).desired_width(f32::INFINITY));
                    if t.focus_path {
                        r.request_focus();
                        t.focus_path = false;
                    }
                    self.text_focus_next |= r.has_focus();
                    if r.lost_focus() {
                        if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            edit_go = Some(t.path_text.clone());
                        }
                        t.path_edit = false;
                    }
                } else {
                    egui::Frame::none()
                        .fill(ui.visuals().extreme_bg_color)
                        .rounding(6.0)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                        .show(ui, |ui| {
                            ui.set_width(w - 20.0);
                            egui::ScrollArea::horizontal()
                                .id_salt(("crumbs", uid))
                                .stick_to_right(true)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        if let Some(p) = &prefix {
                                            ui.label(RichText::new(p).weak());
                                        }
                                        for (i, (name, path)) in parts.iter().enumerate() {
                                            if i > 1 {
                                                ui.label("›");
                                            }
                                            if ui.add(egui::Button::new(name.as_str()).frame(false)).clicked() {
                                                go = Some(path.clone());
                                            }
                                        }
                                        if ui.add(egui::Button::new("✏").frame(false)).on_hover_text(i18n.t("nav-enter-path")).clicked() {
                                            cmd = Some(Cmd::FocusPath);
                                        }
                                    });
                                });
                        });
                }
            });

            let t = &mut self.groups[g].tabs[cur];
            let r_filter = ui.add(
                egui::TextEdit::singleline(&mut t.filter)
                    .hint_text(i18n.t("filter-hint"))
                    .desired_width(120.0),
            );
            self.text_focus_next |= r_filter.has_focus();
            if r_filter.changed() {
                t.rebuild(show);
            }

            let r_search = ui.add(
                egui::TextEdit::singleline(&mut t.search_query)
                    .hint_text(i18n.t("search-hint"))
                    .desired_width(150.0),
            );
            self.text_focus_next |= r_search.has_focus();
            if r_search.changed() {
                if t.search_query.trim().is_empty() {
                    clear_search = true;
                } else if t.search_query.trim().len() >= 2 {
                    trigger_search = true;
                }
            }
            if r_search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                trigger_search = true;
            }
        });

        if clear_search {
            let t = &mut self.groups[g].tabs[cur];
            t.search_gen = t.search_gen.wrapping_add(1);
            t.searching = false;
            t.search_active = false;
            t.search_query.clear();
            t.search_hits.clear();
        } else if trigger_search {
            self.start_search(g);
        }
        if let Some(c) = cmd {
            self.active = g;
            self.run_cmd(c);
        }
        if let Some(p) = go {
            self.active = g;
            let src = self.groups[g].tabs[cur].source.clone();
            self.goto(g, src, p, true, None);
        }
        if let Some(t) = edit_go {
            self.go_address(g, &t);
        }
    }
}

// ───────────────────────────── Context Menus ─────────────────────────────

fn is_iso_file(name: &str) -> bool {
    ext_lower(name) == "iso"
}

fn entry_menu(ui: &mut egui::Ui, e: &Entry, info: &MenuInfo<'_>, cmd: &mut Option<Cmd>) {
    let i18n = info.i18n;
    if info.in_trash {
        item(ui, &i18n.t("trash-restore"), true, cmd, Cmd::TrashRestoreSelected);
        ui.separator();
    }
    item(ui, &i18n.t("ctx-open"), true, cmd, Cmd::Open);
    if !e.is_dir {
        item(ui, &i18n.t("ctx-open-external"), true, cmd, Cmd::OpenExternal);
        item(ui, &i18n.t("ctx-preview"), true, cmd, Cmd::View);
        if info.local && e.exec() {
            item(ui, &i18n.t("ctx-run"), true, cmd, Cmd::Run);
            item(ui, &i18n.t("ctx-run-terminal"), true, cmd, Cmd::RunTerminal);
        }
    }
    if info.local && !e.is_dir && is_iso_file(&e.name) && !info.multi {
        ui.separator();
        item(ui, &i18n.t("ctx-iso-mount"), true, cmd, Cmd::MountIso);
    }
    if info.local && !e.is_dir && archive::is_archive(&e.name) && !info.multi {
        ui.separator();
        item(ui, &i18n.t("ctx-extract-here"), true, cmd, Cmd::ExtractHere);
        item(ui, &i18n.t("ctx-extract-to"), true, cmd, Cmd::ExtractTo);
    }
    if info.local {
        item(ui, &i18n.t("ctx-zip-create"), true, cmd, Cmd::ZipDialog);
    }
    ui.separator();
    item(ui, &i18n.t("action-cut"), true, cmd, Cmd::Cut);
    item(ui, &i18n.t("action-copy"), true, cmd, Cmd::CopyClip);
    item(ui, &i18n.t("action-paste"), info.has_clip, cmd, Cmd::Paste);
    if info.dual {
        item(ui, &i18n.t("ctx-copy-other"), true, cmd, Cmd::CopyOther);
        item(ui, &i18n.t("ctx-move-other"), true, cmd, Cmd::MoveOther);
    }
    ui.separator();
    item(ui, &i18n.t("action-rename"), !info.multi, cmd, Cmd::Rename);
    item(ui, &i18n.t("action-delete"), true, cmd, Cmd::Delete);
    item(ui, &i18n.t("action-delete-perm"), true, cmd, Cmd::DeletePerm);
    ui.separator();
    item(ui, &i18n.t("media-persist"), true, cmd, Cmd::PersistDialog);
    item(ui, &i18n.t("ctx-properties-sc"), true, cmd, Cmd::Props);
}

fn bg_menu(ui: &mut egui::Ui, info: &MenuInfo<'_>, cmd: &mut Option<Cmd>) {
    let i18n = info.i18n;
    if info.in_trash {
        item(ui, &i18n.t("trash-restore-all"), true, cmd, Cmd::TrashRestoreAll);
        item(ui, &i18n.t("trash-empty"), true, cmd, Cmd::TrashEmpty);
        ui.separator();
    }
    item(ui, &i18n.t("ctx-new-folder-sc"), true, cmd, Cmd::MkDir);
    item(ui, &i18n.t("action-text-file"), true, cmd, Cmd::NewFile);
    ui.separator();
    item(ui, &i18n.t("action-paste"), info.has_clip, cmd, Cmd::Paste);
    item(ui, &i18n.t("ctx-select-all"), true, cmd, Cmd::SelectAll);
    item(ui, &i18n.t("ctx-invert-selection"), true, cmd, Cmd::Invert);
    item(ui, &i18n.t("nav-refresh"), true, cmd, Cmd::Refresh);
    ui.separator();
    item(ui, &i18n.t("ctx-open-new-tab"), true, cmd, Cmd::NewTab);
    item(ui, &i18n.t("media-persist"), true, cmd, Cmd::PersistDialog);
    item(ui, &i18n.t("conn-manage-all"), true, cmd, Cmd::Manager);
    if info.is_ftp {
        item(ui, &i18n.t("conn-ftp-disconnected"), true, cmd, Cmd::Disconnect);
    }
    ui.separator();
    item(ui, &i18n.t("ctx-properties"), true, cmd, Cmd::Props);
}

fn paint_drag_badge(ui: &egui::Ui, pos: Pos2, count: usize, accent: Color32) {
    let label = if count == 1 {
        "1 Element verschieben".to_string()
    } else {
        format!("{count} Elemente verschieben")
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(label, egui::FontId::proportional(12.5), Color32::WHITE));
    let badge_rect = Rect::from_min_size(pos + vec2(14.0, 14.0), galley.size() + vec2(16.0, 8.0));
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("k42_drag_badge")));
    p.rect_filled(badge_rect, 6.0, accent);
    p.galley(badge_rect.min + vec2(8.0, 4.0), galley, Color32::WHITE);
}

/// Is the current gesture occurring on a touchscreen? (Flag sets `raw_input_hook` in mod.rs.)
fn gesture_is_touch(ui: &egui::Ui) -> bool {
    ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::new("k42_touch"))).unwrap_or(false)
}

/// If the pointer leaves the window, we hand off the drag to the system (Wayland `start_drag`),
/// so that other programs (VS Code, the desktop, etc.) receive the files as `text/uri-list`.
/// Local files only; `true` = System drag is now active.
fn left_window(ui: &egui::Ui, pos: Pos2) -> bool {
    !ui.ctx().screen_rect().shrink(2.0).contains(pos)
}

fn try_system_drag(local: bool, items: &[Item], accent: Color32) -> bool {
    if !local || items.is_empty() {
        return false;
    }
    let paths: Vec<PathBuf> = items.iter().map(|it| it.path.clone()).collect();
    crate::wayland_dnd::start_drag(&paths, [accent.r(), accent.g(), accent.b()])
}

// ───────────────────────────── Symbol View ─────────────────────────────

fn draw_icons(
    ui: &mut egui::Ui,
    tab: &mut Tab,
    thumbs: &mut Thumbs,
    local: bool,
    size: f32,
    active: bool,
    cut: &HashSet<PathBuf>,
    info: &MenuInfo<'_>,
    other_target: Option<(Rect, PathBuf)>,
) -> Vec<Ev> {
    let mut evs: Vec<Ev> = Vec::new();
    let mut cmd: Option<Cmd> = None;
    let (ctrl, shift, pointer_pos, primary_pressed, primary_down, primary_released, hovered_files, dropped_files) =
        ui.input(|i| {
            (
                i.modifiers.command,
                i.modifiers.shift,
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.raw.hovered_files.clone(),
                i.raw.dropped_files.clone(),
            )
        });
    // Modaler Dialog offen: Maus-/Touch-/Drop-Eingaben der Liste ignorieren (Klicks fängt zusätzlich
    // die Sperrfläche `modal_block` ab; hier geht es um die eigene Zeigerlogik/Drags).
    let modal = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::new("k42_modal"))).unwrap_or(false);
    let (pointer_pos, primary_pressed, primary_down, primary_released, hovered_files, dropped_files) = if modal {
        (None, false, false, false, Default::default(), Default::default())
    } else {
        (pointer_pos, primary_pressed, primary_down, primary_released, hovered_files, dropped_files)
    };
    let zoom = ui.input(|i| i.zoom_delta());
    if zoom != 1.0 && ui.rect_contains_pointer(ui.max_rect()) {
        evs.push(Ev::Zoom(zoom));
    }

    let cell_w = size + 30.0;
    let cell_h = size + 54.0;
    let avail = ui.available_width();
    let cols = (((avail - 8.0) / cell_w).floor().max(1.0)) as usize;
    tab.cols = cols;
    let n = tab.view.len();
    let rows = (n + cols - 1) / cols;
    let total_h = rows as f32 * cell_h + 8.0;
    let scroll_to = if tab.scroll_to { Some(tab.cursor) } else { None };
    tab.scroll_to = false;

    let area_rect = ui.available_rect_before_wrap();
    let bg = ui.interact(area_rect, ui.id().with(("gbg", tab.uid)), Sense::click());

    let gesture_id = ui.id().with(("gesture", tab.uid));
    let mut gesture = ui.data(|d| d.get_temp::<PointerGesture>(gesture_id)).unwrap_or_default();
    let mut drop_hover_dir: Option<PathBuf> = None;

    egui::ScrollArea::vertical()
        .drag_to_scroll(gesture.mode != GestureMode::DragItems)
        .id_salt(("grid", tab.uid))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let origin = ui.next_widget_position();
            ui.set_height(total_h);
            if let Some(c) = scroll_to {
                let r = Rect::from_min_size(
                    origin + vec2((c % cols) as f32 * cell_w, (c / cols) as f32 * cell_h),
                    vec2(cell_w, cell_h),
                );
                ui.scroll_to_rect(r, None);
            }

            let cell_rect_for = |vi: usize| -> Rect {
                let r = vi / cols;
                let c = vi % cols;
                Rect::from_min_size(
                    origin + vec2(c as f32 * cell_w + 4.0, r as f32 * cell_h + 4.0),
                    vec2(cell_w - 4.0, cell_h - 4.0),
                )
            };

            let hit_vi_at = |pos: Pos2| -> Option<usize> {
                let rel = pos - origin;
                if rel.x < 0.0 || rel.y < 0.0 {
                    return None;
                }
                let c = (rel.x / cell_w).floor() as usize;
                let r = (rel.y / cell_h).floor() as usize;
                let vi = r * cols + c;
                if c < cols && vi < n && cell_rect_for(vi).contains(pos) {
                    Some(vi)
                } else {
                    None
                }
            };

            if primary_pressed {
                if let Some(pos) = pointer_pos {
                    if area_rect.contains(pos) {
                        gesture.did_drag = false;
                        gesture.start_pos = Some(pos);
                        gesture.touch = gesture_is_touch(ui);
                        gesture.ext_tried = false;
                        gesture.press_time = None;
                        if let Some(vi) = hit_vi_at(pos) {
                            if !ctrl && !shift && gesture.touch {
                                // Touch: Drag only after a long press; tapping and swiping remain clicks and scrolls.
                                gesture.mode = GestureMode::TouchPending;
                                gesture.press_time = Some(Instant::now());
                                gesture.touch_vi = vi;
                                } else if !ctrl && !shift {
                                let clicked_path = &tab.entries[tab.view[vi]].path;
                                if !tab.selected.contains(clicked_path) {
                                    tab.select_only(vi);
                                }
                                let mut items = tab.targets();
                                if items.is_empty() {
                                    items.push(tab.entries[tab.view[vi]].item());
                                }
                                gesture.mode = GestureMode::DragItems;
                                gesture.drag_items = items;
                            } else {
                                gesture.mode = GestureMode::None;
                            }
                        } else {
                            gesture.mode = if gesture.touch { GestureMode::None } else { GestureMode::RubberBand };
                            gesture.base_sel = if ctrl { tab.selected.clone() } else { HashSet::new() };
                            gesture.drag_items.clear();
                        }
                    }
                }
            }

            if primary_down || primary_released {
        if primary_down && gesture.mode == GestureMode::TouchPending {
            if let (Some(start), Some(cur), Some(t0)) = (gesture.start_pos, pointer_pos, gesture.press_time) {
                if start.distance(cur) > DRAG_SLOP_TOUCH {
                    gesture.mode = GestureMode::None; // Swipe → List scrolls
                } else if t0.elapsed() >= LONG_PRESS {
                    let vi = gesture.touch_vi;
                    if vi < tab.view.len() {
                        let p = tab.entries[tab.view[vi]].path.clone();
                        if !tab.selected.contains(&p) {
                            tab.select_only(vi);
                        }
                        let mut items = tab.targets();
                        if items.is_empty() {
                            items.push(tab.entries[tab.view[vi]].item());
                        }
                        gesture.drag_items = items;
                        gesture.mode = GestureMode::DragItems;
                        gesture.did_drag = true;
                    } else {
                        gesture.mode = GestureMode::None;
                    }
                } else {
                    ui.ctx().request_repaint_after(LONG_PRESS - t0.elapsed());
                }
            }
        }
        if let (Some(start), Some(cur_pos)) = (gesture.start_pos, pointer_pos) {
            let slop = if gesture.touch { DRAG_SLOP_TOUCH } else { DRAG_SLOP_MOUSE };
            if start.distance(cur_pos) > slop || (gesture.touch && gesture.mode == GestureMode::DragItems) {
                        gesture.did_drag = true;
                        match gesture.mode {
                            GestureMode::RubberBand => {
                                let box_rect = Rect::from_two_pos(start, cur_pos);
                                let mut next_sel = gesture.base_sel.clone();
                                for vi in 0..n {
                                    if box_rect.intersects(cell_rect_for(vi)) {
                                        next_sel.insert(tab.entries[tab.view[vi]].path.clone());
                                    }
                                }
                                tab.selected = next_sel;
                                let p = ui.painter();
                                p.rect_filled(box_rect, 4.0, info.accent.gamma_multiply(0.18));
                                p.rect_stroke(box_rect, 4.0, Stroke::new(1.0_f32, info.accent));
                                ui.ctx().request_repaint();
                            }
                            GestureMode::DragItems => {
                                if let Some(vi) = hit_vi_at(cur_pos) {
                                    let target_e = &tab.entries[tab.view[vi]];
                                    if target_e.is_dir
                                        && !gesture.drag_items.iter().any(|it| it.path == target_e.path)
                                    {
                                        drop_hover_dir = Some(target_e.path.clone());
                                    }
                                } else if let Some((other_rect, ref other_cwd)) = other_target {
                                    if other_rect.contains(cur_pos) {
                                        drop_hover_dir = Some(other_cwd.clone());
                                    }
                                }
                                paint_drag_badge(ui, cur_pos, gesture.drag_items.len(), info.accent);
                        if !gesture.ext_tried && left_window(ui, cur_pos) {
                            gesture.ext_tried = true;
                            if try_system_drag(local, &gesture.drag_items, info.accent) {
                                // From now on, the system handles the drag; end the internal gesture.
                                gesture = PointerGesture::default();
                            }
                        }
                                ui.ctx().request_repaint();
                            }
                            GestureMode::None | GestureMode::TouchPending => {}
                        }
                    }
                }
            } else if !hovered_files.is_empty() {
                if let Some(pos) = pointer_pos {
                    if area_rect.contains(pos) {
                        if let Some(vi) = hit_vi_at(pos) {
                            let target_e = &tab.entries[tab.view[vi]];
                            if target_e.is_dir {
                                drop_hover_dir = Some(target_e.path.clone());
                            }
                        }
                    }
                }
            }

            let first = (viewport.min.y / cell_h).floor().max(0.0) as usize;
            let last = (((viewport.max.y / cell_h).ceil() as usize) + 1).min(rows);
            for r in first..last {
                for c in 0..cols {
                    let vi = r * cols + c;
                    if vi >= n {
                        break;
                    }
                    let e = &tab.entries[tab.view[vi]];
                    let rect = cell_rect_for(vi);
                    let resp = ui.interact(rect, ui.id().with(("cell", vi)), Sense::click());
                    let sel = tab.selected.contains(&e.path);
                    let is_drop_target = drop_hover_dir.as_ref() == Some(&e.path);
                    {
                        let p = ui.painter();
                        if is_drop_target {
                            p.rect_filled(rect, 8.0, info.accent.gamma_multiply(0.32));
                            p.rect_stroke(rect, 8.0, Stroke::new(2.0_f32, info.accent));
                        } else if sel {
                            p.rect_filled(rect, 8.0, ui.visuals().selection.bg_fill);
                            p.rect_stroke(rect, 8.0, Stroke::new(1.0_f32, info.accent));
                        } else if resp.hovered() {
                            p.rect_filled(rect, 8.0, ui.visuals().widgets.hovered.bg_fill.gamma_multiply(0.45));
                        }
                        if active && vi == tab.cursor {
                            p.rect_stroke(rect.shrink(1.0), 8.0, Stroke::new(1.5_f32, info.accent));
                        }
                    }
                    let icon_rect = Rect::from_center_size(pos2(rect.center().x, rect.top() + 10.0 + size / 2.0), vec2(size, size));
                    let thumb = if local && thumbs::is_image(&e.name) { thumbs.get(&e.path, e.mtime()) } else { None };
                    icons::paint(ui.painter(), icon_rect, &e.name, e.is_dir, e.exec(), thumb);

                    let color = if cut.contains(&e.path) { ui.visuals().weak_text_color() } else { ui.visuals().text_color() };
                    let mut job = egui::text::LayoutJob::simple(e.name.clone(), egui::FontId::proportional(13.0), color, rect.width() - 10.0);
                    job.wrap.max_rows = 2;
                    job.wrap.break_anywhere = true;
                    let galley = ui.fonts(|f| f.layout_job(job));
                    let gx = rect.center().x - galley.size().x / 2.0;
                    ui.painter().galley(pos2(gx, icon_rect.bottom() + 6.0), galley, color);

                    if resp.double_clicked() {
                        evs.push(Ev::Open(vi));
                    } else if resp.clicked() && !gesture.did_drag {
                        evs.push(Ev::Click { vi, ctrl, shift });
                    }
                    if resp.secondary_clicked() {
                        evs.push(Ev::CtxSel(vi));
                    }
                    let _ = resp.clone().on_hover_text(e.name.as_str());
                    resp.context_menu(|ui| entry_menu(ui, e, info, &mut cmd));
                }
            }
        });

    if !dropped_files.is_empty() {
        let external_paths: Vec<PathBuf> = dropped_files.into_iter().filter_map(|f| f.path).collect();
        if !external_paths.is_empty() && pointer_pos.map_or(true, |p| area_rect.contains(p)) {
            let dst_dir = drop_hover_dir.clone().unwrap_or_else(|| tab.cwd.clone());
            evs.push(Ev::DropExternal {
                paths: external_paths,
                dst_dir,
            });
        }
    }

if primary_released {
        if gesture.mode == GestureMode::DragItems && gesture.did_drag {
            let final_drop = drop_hover_dir.or_else(|| {
                pointer_pos.and_then(|pos| {
                    if let Some(orig) = gesture.origin {
                        let rel = pos - orig;
                        if rel.x >= 0.0 && rel.y >= 0.0 {
                            let c = (rel.x / cell_w).floor() as usize;
                            let r = (rel.y / cell_h).floor() as usize;
                            let vi = r * cols + c;
                            if c < cols && vi < n {
                                let target_e = &tab.entries[tab.view[vi]];
                                if target_e.is_dir
                                    && !gesture.drag_items.iter().any(|it| it.path == target_e.path)
                                {
                                    return Some(target_e.path.clone());
                                }
                            }
                        }
                    }
                    if let Some((ref other_rect, ref other_cwd)) = other_target {
                        if other_rect.contains(pos) {
                            return Some(other_cwd.clone());
                        }
                    }
                    None
                })
            });
            if let Some(dst_dir) = final_drop {
                evs.push(Ev::DropMove {
                    items: std::mem::take(&mut gesture.drag_items),
                    dst_dir,
                });
            }
        }
        let was_drag = gesture.did_drag;
        gesture = PointerGesture::default();
        if bg.clicked() && !was_drag {
            evs.push(Ev::Background);
        }
    } else if bg.clicked() && !gesture.did_drag {
        evs.push(Ev::Background);
    }

    ui.data_mut(|d| d.insert_temp(gesture_id, gesture));
    bg.context_menu(|ui| bg_menu(ui, info, &mut cmd));
    if let Some(c) = cmd {
        evs.push(Ev::Cmd(c));
    }
    evs
}

// ───────────────────────────── Detail View ─────────────────────────────

fn kind_label(e: &Entry, i18n: &I18n) -> String {
    if e.is_dir {
        i18n.t("kind-folder")
    } else {
        let ext = ext_lower(&e.name);
        if ext.is_empty() {
            i18n.t("kind-file")
        } else {
            let up = ext.to_uppercase();
            i18n.tf("kind-ext", &[("ext", FluentValue::from(up.as_str()))])
        }
    }
}

fn draw_details(
    ui: &mut egui::Ui,
    tab: &mut Tab,
    thumbs: &mut Thumbs,
    local: bool,
    cut: &HashSet<PathBuf>,
    info: &MenuInfo<'_>,
    other_target: Option<(Rect, PathBuf)>,
) -> Vec<Ev> {
    let mut evs: Vec<Ev> = Vec::new();
    let mut cmd: Option<Cmd> = None;
    let i18n = info.i18n;
    ui.style_mut().interaction.selectable_labels = false;
    let (ctrl, shift, pointer_pos, primary_pressed, primary_down, primary_released, hovered_files, dropped_files) =
        ui.input(|i| {
            (
                i.modifiers.command,
                i.modifiers.shift,
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.raw.hovered_files.clone(),
                i.raw.dropped_files.clone(),
            )
        });
    // Modaler Dialog offen: Maus-/Touch-/Drop-Eingaben der Liste ignorieren (Klicks fängt zusätzlich
    // die Sperrfläche `modal_block` ab; hier geht es um die eigene Zeigerlogik/Drags).
    let modal = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::new("k42_modal"))).unwrap_or(false);
    let (pointer_pos, primary_pressed, primary_down, primary_released, hovered_files, dropped_files) = if modal {
        (None, false, false, false, Default::default(), Default::default())
    } else {
        (pointer_pos, primary_pressed, primary_down, primary_released, hovered_files, dropped_files)
    };
    let scroll_to = tab.scroll_to;
    tab.scroll_to = false;

    let area_rect = ui.available_rect_before_wrap();
    let bg = ui.interact(area_rect, ui.id().with(("dbg", tab.uid)), Sense::click());

    let gesture_id = ui.id().with(("det_gesture", tab.uid));
    let mut gesture = ui.data(|d| d.get_temp::<PointerGesture>(gesture_id)).unwrap_or_default();
    let mut row_rects: Vec<(usize, Rect)> = Vec::new();
    let mut drop_hover_dir: Option<PathBuf> = None;

    let mut tb = TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .auto_shrink([false, false])
        .column(Column::initial(340.0).at_least(120.0).clip(true))
        .column(Column::initial(150.0).at_least(90.0).clip(true))
        .column(Column::initial(120.0).at_least(60.0).clip(true))
        .column(Column::remainder().at_least(60.0));
    if scroll_to {
        tb = tb.scroll_to_row(tab.cursor, None);
    }
    let head = |ui: &mut egui::Ui, key: SortKey, label: &str| -> bool {
        let arrow = if tab.sort_key == key { if tab.sort_asc { " ⬆" } else { " ⬇" } } else { "" };
        ui.add(egui::Label::new(RichText::new(format!("{label}{arrow}")).strong()).sense(Sense::click())).clicked()
    };
    tb.header(26.0, |mut header| {
        header.col(|ui| {
            if head(ui, SortKey::Name, &i18n.t("col-name")) {
                evs.push(Ev::Sort(SortKey::Name));
            }
        });
        header.col(|ui| {
            if head(ui, SortKey::Date, &i18n.t("col-date")) {
                evs.push(Ev::Sort(SortKey::Date));
            }
        });
        header.col(|ui| {
            if head(ui, SortKey::Kind, &i18n.t("col-kind")) {
                evs.push(Ev::Sort(SortKey::Kind));
            }
        });
        header.col(|ui| {
            if head(ui, SortKey::Size, &i18n.t("col-size")) {
                evs.push(Ev::Sort(SortKey::Size));
            }
        });
    })
    .body(|body| {
        body.rows(28.0, tab.view.len(), |mut row| {
            let vi = row.index();
            let e = &tab.entries[tab.view[vi]];
            row.set_selected(tab.selected.contains(&e.path));
            row.col(|ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                    let thumb = if local && thumbs::is_image(&e.name) {
                        thumbs.get(&e.path, e.mtime())
                    } else {
                        None
                    };
                    icons::paint(ui.painter(), r, &e.name, e.is_dir, e.exec(), thumb);
                    let mut t = RichText::new(&e.name);
                    if cut.contains(&e.path) {
                        t = t.weak();
                    }
                    ui.label(t);
                });
            });
            row.col(|ui| {
                ui.label(fmt_time(e.modified));
            });
            row.col(|ui| {
                ui.label(kind_label(e, i18n));
            });
            row.col(|ui| {
                if !e.is_dir {
                    ui.label(fmt_size(e.size));
                }
            });
            let resp = row.response();
            row_rects.push((vi, resp.rect));

            if resp.double_clicked() {
                evs.push(Ev::Open(vi));
            } else if resp.clicked() && !gesture.did_drag {
                evs.push(Ev::Click { vi, ctrl, shift });
            }
            if resp.secondary_clicked() {
                evs.push(Ev::CtxSel(vi));
            }
            resp.context_menu(|ui| entry_menu(ui, e, info, &mut cmd));
        });
    });

    let body_rect = Rect::from_min_max(pos2(area_rect.min.x, area_rect.min.y + 26.0), area_rect.max);
    if primary_pressed {
        if let Some(pos) = pointer_pos {
            if body_rect.contains(pos) {
                gesture.did_drag = false;
                gesture.start_pos = Some(pos);
                gesture.touch = gesture_is_touch(ui);
                gesture.ext_tried = false;
                gesture.press_time = None;
                let hit = row_rects.iter().find(|(_, r)| r.contains(pos)).map(|(vi, _)| *vi);
                if let Some(vi) = hit {
                    if !ctrl && !shift && gesture.touch {
                        // Touch: erst nach langem Drücken ziehen; Tippen/Wischen bleibt Klick/Scrollen.
                        gesture.mode = GestureMode::TouchPending;
                        gesture.press_time = Some(Instant::now());
                        gesture.touch_vi = vi;
                        } else if !ctrl && !shift {
                        let clicked_path = &tab.entries[tab.view[vi]].path;
                        if !tab.selected.contains(clicked_path) {
                            tab.select_only(vi);
                        }
                        let mut items = tab.targets();
                        if items.is_empty() {
                            items.push(tab.entries[tab.view[vi]].item());
                        }
                        gesture.mode = GestureMode::DragItems;
                        gesture.drag_items = items;
                    } else {
                        gesture.mode = GestureMode::None;
                    }
                } else {
                    gesture.mode = if gesture.touch { GestureMode::None } else { GestureMode::RubberBand };
                    gesture.base_sel = if ctrl { tab.selected.clone() } else { HashSet::new() };
                    gesture.drag_items.clear();
                }
            }
        }
    }

    if primary_down || primary_released {
        if primary_down && gesture.mode == GestureMode::TouchPending {
            if let (Some(start), Some(cur), Some(t0)) = (gesture.start_pos, pointer_pos, gesture.press_time) {
                if start.distance(cur) > DRAG_SLOP_TOUCH {
                    gesture.mode = GestureMode::None; // Wischen → Liste scrollt
                } else if t0.elapsed() >= LONG_PRESS {
                    let vi = gesture.touch_vi;
                    if vi < tab.view.len() {
                        let p = tab.entries[tab.view[vi]].path.clone();
                        if !tab.selected.contains(&p) {
                            tab.select_only(vi);
                        }
                        let mut items = tab.targets();
                        if items.is_empty() {
                            items.push(tab.entries[tab.view[vi]].item());
                        }
                        gesture.drag_items = items;
                        gesture.mode = GestureMode::DragItems;
                        gesture.did_drag = true;
                    } else {
                        gesture.mode = GestureMode::None;
                    }
                } else {
                    ui.ctx().request_repaint_after(LONG_PRESS - t0.elapsed());
                }
            }
        }
        if let (Some(start), Some(cur_pos)) = (gesture.start_pos, pointer_pos) {
            let slop = if gesture.touch { DRAG_SLOP_TOUCH } else { DRAG_SLOP_MOUSE };
            if start.distance(cur_pos) > slop || (gesture.touch && gesture.mode == GestureMode::DragItems) {
                gesture.did_drag = true;
                match gesture.mode {
                    GestureMode::RubberBand => {
                        let box_rect = Rect::from_two_pos(start, cur_pos);
                        let mut next_sel = gesture.base_sel.clone();
                        for (vi, r) in &row_rects {
                            if box_rect.intersects(*r) {
                                next_sel.insert(tab.entries[tab.view[*vi]].path.clone());
                            }
                        }
                        tab.selected = next_sel;
                        let p = ui.painter();
                        p.rect_filled(box_rect, 4.0, info.accent.gamma_multiply(0.18));
                        p.rect_stroke(box_rect, 4.0, Stroke::new(1.0_f32, info.accent));
                        ui.ctx().request_repaint();
                    }
                    GestureMode::DragItems => {
                        if let Some((vi, r)) = row_rects.iter().find(|(_, r)| r.contains(cur_pos)) {
                            let target_e = &tab.entries[tab.view[*vi]];
                            if target_e.is_dir
                                && !gesture.drag_items.iter().any(|it| it.path == target_e.path)
                            {
                                drop_hover_dir = Some(target_e.path.clone());
                                ui.painter().rect_stroke(*r, 4.0, Stroke::new(2.0_f32, info.accent));
                            }
                        } else if let Some((other_rect, ref other_cwd)) = other_target {
                            if other_rect.contains(cur_pos) {
                                drop_hover_dir = Some(other_cwd.clone());
                            }
                        }
                        paint_drag_badge(ui, cur_pos, gesture.drag_items.len(), info.accent);
                        if !gesture.ext_tried && left_window(ui, cur_pos) {
                            gesture.ext_tried = true;
                            if try_system_drag(local, &gesture.drag_items, info.accent) {
                                // Ab jetzt führt das System den Drag; interne Geste beenden.
                                gesture = PointerGesture::default();
                            }
                        }
                        ui.ctx().request_repaint();
                    }
                    GestureMode::None | GestureMode::TouchPending => {}
                }
            }
        }
    } else if !hovered_files.is_empty() {
        if let Some(pos) = pointer_pos {
            if body_rect.contains(pos) {
                if let Some((vi, r)) = row_rects.iter().find(|(_, r)| r.contains(pos)) {
                    let target_e = &tab.entries[tab.view[*vi]];
                    if target_e.is_dir {
                        drop_hover_dir = Some(target_e.path.clone());
                        ui.painter().rect_stroke(*r, 4.0, Stroke::new(2.0_f32, info.accent));
                    }
                }
            }
        }
    }

    if !dropped_files.is_empty() {
        let external_paths: Vec<PathBuf> = dropped_files.into_iter().filter_map(|f| f.path).collect();
        if !external_paths.is_empty() && pointer_pos.map_or(true, |p| area_rect.contains(p)) {
            let dst_dir = drop_hover_dir.clone().unwrap_or_else(|| tab.cwd.clone());
            evs.push(Ev::DropExternal {
                paths: external_paths,
                dst_dir,
            });
        }
    }

    if primary_released {
        if gesture.mode == GestureMode::DragItems && gesture.did_drag {
            if let Some(dst_dir) = drop_hover_dir {
                evs.push(Ev::DropMove {
                    items: std::mem::take(&mut gesture.drag_items),
                    dst_dir,
                });
            }
        }
        let was_drag = gesture.did_drag;
        gesture = PointerGesture::default();
        if bg.clicked() && !was_drag {
            evs.push(Ev::Background);
        }
    } else if bg.clicked() && !gesture.did_drag {
        evs.push(Ev::Background);
    }

    ui.data_mut(|d| d.insert_temp(gesture_id, gesture));
    bg.context_menu(|ui| bg_menu(ui, info, &mut cmd));
    if let Some(c) = cmd {
        evs.push(Ev::Cmd(c));
    }
    evs
}

// ───────────────────────────── Removable Media & Search (Helper) ─────────────────────────────

fn resolve_symlink(link_path: &Path) -> Option<PathBuf> {
    let target = std::fs::read_link(link_path).ok()?;
    let base = link_path.parent().unwrap_or(Path::new("/"));
    let joined = if target.is_absolute() { target } else { base.join(target) };
    joined.canonicalize().ok().or(Some(joined))
}

fn collect_removable_devices(mounts: &[MountInfo], home: Option<&Path>) -> Vec<RemovableDevice> {
    let mut out: Vec<RemovableDevice> = Vec::new();
    let mut seen_mps: HashSet<PathBuf> = HashSet::new();
    let mut seen_devs: HashSet<PathBuf> = HashSet::new();

    for m in mounts {
        if let Some(c) = Path::new(&m.src).canonicalize().ok() {
            seen_devs.insert(c);
        }
        seen_devs.insert(PathBuf::from(&m.src));
    }

    if let Some(h) = home {
        if let Some(user) = h.file_name().and_then(|s| s.to_str()) {
            let user_media = PathBuf::from("/run/media").join(user);
            if let Ok(entries) = std::fs::read_dir(&user_media) {
                for e in entries.flatten() {
                    let mp = e.path();
                    if mp.is_dir() {
                        let m_match = mounts.iter().find(|m| m.mp == mp);
                        let fstype = m_match.map(|m| m.fstype.to_lowercase()).unwrap_or_default();
                        let dev_path = m_match.map(|m| PathBuf::from(&m.src));
                        let is_disc = fstype.contains("iso9660")
                            || fstype.contains("udf")
                            || dev_path
                                .as_ref()
                                .and_then(|p| p.canonicalize().ok())
                                .map_or(false, |c| c.to_string_lossy().contains("/sr"));
                        let icon = if is_disc { "💿" } else { "🔌" };
                        let label = mp
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| mp.display().to_string());
                        seen_mps.insert(mp.clone());
                        if let Some(ref dp) = dev_path {
                            seen_devs.insert(dp.clone());
                            if let Ok(c) = dp.canonicalize() {
                                seen_devs.insert(c);
                            }
                        }
                        out.push(RemovableDevice {
                            label,
                            mountpoint: Some(mp),
                            dev_path,
                            kind_icon: icon,
                        });
                    }
                }
            }
        }
    }

    if let Ok(entries) = std::fs::read_dir("/media") {
        for e in entries.flatten() {
            let mp = e.path();
            if mp.is_dir() && !seen_mps.contains(&mp) {
                let m_match = mounts.iter().find(|m| m.mp == mp);
                let label = mp
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| mp.display().to_string());
                seen_mps.insert(mp.clone());
                out.push(RemovableDevice {
                    label,
                    mountpoint: Some(mp),
                    dev_path: m_match.map(|m| PathBuf::from(&m.src)),
                    kind_icon: "🔌",
                });
            }
        }
    }

    if let Ok(by_label) = std::fs::read_dir("/dev/disk/by-label") {
        for e in by_label.flatten() {
            if let Some(dev_path) = resolve_symlink(&e.path()) {
                if seen_devs.contains(&dev_path) {
                    continue;
                }
                let label = e.file_name().to_string_lossy().replace("\\x20", " ");
                let icon = if dev_path.to_string_lossy().contains("/sr") {
                    "💿"
                } else {
                    "🔌"
                };
                seen_devs.insert(dev_path.clone());
                out.push(RemovableDevice {
                    label,
                    mountpoint: None,
                    dev_path: Some(dev_path),
                    kind_icon: icon,
                });
            }
        }
    }

    if let Ok(by_uuid) = std::fs::read_dir("/dev/disk/by-uuid") {
        for e in by_uuid.flatten() {
            if let Some(dev_path) = resolve_symlink(&e.path()) {
                if seen_devs.contains(&dev_path) {
                    continue;
                }
                let dev_str = dev_path.to_string_lossy();
                let is_usb_or_sr = dev_str.contains("/sr")
                    || dev_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(|kname| {
                            std::fs::read_link(Path::new("/sys/class/block").join(kname).join("device"))
                                .ok()
                                .map(|p| p.to_string_lossy().contains("usb"))
                        })
                        .unwrap_or(false);
                if !is_usb_or_sr {
                    continue;
                }
                let uuid_short = e.file_name().to_string_lossy().chars().take(8).collect::<String>();
                let label = format!("USB ({uuid_short})");
                seen_devs.insert(dev_path.clone());
                out.push(RemovableDevice {
                    label,
                    mountpoint: None,
                    dev_path: Some(dev_path),
                    kind_icon: "🔌",
                });
            }
        }
    }

    out
}

fn should_skip_search_dir(path: &Path, name: &str) -> bool {
    matches!(
        name,
        ".git" | "target" | "node_modules" | ".cache" | "__pycache__"
    ) || matches!(
        path.to_string_lossy().as_ref(),
        "/proc" | "/sys" | "/dev" | "/run"
    )
}

pub(super) fn collect_search_matches(
    dir: &Path,
    needle: &str,
    show_hidden: bool,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<PathBuf>,
    limit: usize,
) {
    if depth > max_depth || out.len() >= limit {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        if out.len() >= limit {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let p = entry.path();
        if p.is_dir() && should_skip_search_dir(&p, &name) {
            continue;
        }
        let name_match = name.to_lowercase().contains(needle);
        let tag_match = !name_match
            && read_file_tags(&p)
                .iter()
                .any(|t| t.to_lowercase().contains(needle));
        if name_match || tag_match {
            out.push(p.clone());
        }
        if p.is_dir() {
            collect_search_matches(&p, needle, show_hidden, depth + 1, max_depth, out, limit);
        }
    }
}