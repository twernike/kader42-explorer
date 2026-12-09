use super::*;
use fluent_bundle::FluentValue;
use std::process::Command;

/// Displays `add` as a standalone operating system window (with its own viewport): non-modal, not tied to the
/// main window, not clipped, and clicks within it never accidentally end up in the file list.
/// Returns `true` = window was closed (X / Close Window).
fn os_window(ctx: &egui::Context, id: &str, title: &str, size: [f32; 2], enabled: bool, mut add: impl FnMut(&mut egui::Ui)) -> bool {
    let mut closed = false;
    let builder = egui::ViewportBuilder::default()
        .with_title(title.to_string())
        .with_inner_size(size)
        .with_min_inner_size([360.0, 240.0])
        .with_app_id("k42-explorer");
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(id), builder, |vctx, class| {
        if class == egui::ViewportClass::Embedded {
            // Backend without multi-window support → floating window in the main window
            let mut open = true;
            egui::Window::new(title.to_string())
                .open(&mut open)
                .default_size(size)
                .resizable(true)
                .show(vctx, |ui| {
                    ui.add_enabled_ui(enabled, |ui| add(ui));
                });
            if !open {
                closed = true;
            }
        } else {
            egui::CentralPanel::default().show(vctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    // Modal dialog open in the main window (e.g., safe password) → Lock this window
                    ui.add_enabled_ui(enabled, |ui| add(ui));
                });
            });
            if vctx.input(|i| i.viewport().close_requested()) {
                closed = true;
            }
        }
    });
    closed
}

impl ExplorerApp {
    // ───────────── Settings ─────────────
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }

        let mut open = true;
        let mut save_clicked = false;
        let mut cancel_clicked = false;
        let mut open_net_manager = false;
        // Keystrokes appear in their own window, not in the main window → read them from the window's contents
        let mut enter = false;
        let mut esc = false;

        let system_code = I18n::detect_system_code();
        let langs = self.i18n.available_languages();

        let lang_label = |code: &str| -> String {
            match code.to_lowercase().as_str() {
                "de" => "Deutsch".to_string(),
                "en" => "English".to_string(),
                _ => langs
                .iter()
                .find(|(c, _)| c.eq_ignore_ascii_case(code))
                .map(|(_, name)| name.clone())
                .filter(|n| !n.eq_ignore_ascii_case(code))
                .unwrap_or_else(|| code.to_uppercase()),
            }
        };

        let title = self.i18n.t("settings-title");
        let modal_now = self.dialog.is_some();
        let closed = os_window(ctx, "k42-settings", &title, [460.0, 360.0], !modal_now, |ui| {
            let (e, x) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
            enter |= e;
            esc |= x;
            egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label(self.i18n.t("settings-language"));

                let selected_label = match &self.draft_lang_override {
                    None => format!(
                        "{} ({})",
                                    self.i18n.t("lang-system"),
                                    lang_label(&system_code)
                    ),
                    Some(code) => lang_label(code),
                };

                egui::ComboBox::from_id_salt("settings_lang_combo")
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    let sys_label = format!(
                        "{} ({})",
                                            self.i18n.t("lang-system"),
                                            lang_label(&system_code)
                    );
                    if ui
                        .selectable_label(self.draft_lang_override.is_none(), sys_label)
                        .clicked()
                        {
                            self.draft_lang_override = None;
                        }
                        for (code, _) in &langs {
                            let is_sel = self
                            .draft_lang_override
                            .as_deref()
                            .map_or(false, |d| d.eq_ignore_ascii_case(code));
                            if ui
                                .selectable_label(is_sel, lang_label(code))
                                .clicked()
                                {
                                    self.draft_lang_override = Some(code.clone());
                                }
                        }
                });
                ui.end_row();
            });

            ui.add_space(6.0);
            ui.label(
                RichText::new(self.i18n.t("settings-fallback-hint"))
                .small()
                .weak(),
            );

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.label(RichText::new(self.i18n.t("nav-net-cloud")).strong());
            ui.add_space(4.0);
            if ui.button(self.i18n.t("conn-manage-all")).clicked() {
                open_net_manager = true;
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button(self.i18n.t("btn-save")).clicked() {
                    save_clicked = true;
                }
                if ui.button(self.i18n.t("btn-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        });
        if closed {
            open = false;
        }

        if enter {
            save_clicked = true;
        }
        if esc || !open {
            cancel_clicked = true;
        }

        if open_net_manager {
            self.settings_open = false;
            self.draft_lang_override = None;
            self.open_manager(None, None);
            return;
        }

        if save_clicked {
            self.lang_override = self.draft_lang_override.clone();
            match &self.lang_override {
                Some(code) => self.i18n.set_lang(code),
                None => self.i18n.set_lang(&I18n::detect_system_code()),
            }
            self.save_settings();
            self.settings_open = false;
            self.draft_lang_override = None;
        } else if cancel_clicked {
            self.settings_open = false;
            self.draft_lang_override = None;
        }
    }

    // ───────────── Modal Dialogs ─────────────

    /// Locks the main window while a modal dialog is open: a darkened area covering all
    /// controls intercepts clicks, drags, and hover events (the dialogs themselves are displayed on top of this area).
    pub(super) fn modal_block(&self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        // Order::Background: above the panels, but below the dialog boxes (Order::Middle) –
        // Therefore, clicking on the area can never move it in front of the dialog.
        egui::Area::new(egui::Id::new("k42_modal_block"))
            .order(egui::Order::Background)
            .fixed_pos(screen.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                ui.painter().rect_filled(rect, 0.0, egui::Color32::from_black_alpha(110));
            });
    }

    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        let mut keep = true;
        let (enter, esc) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));

        egui::Window::new(self.dialog_title(&d))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| match &mut d {
            Dialog::Transfer { mv, from, items } => {
                let to = 1 - *from;
                let dst_dir = self.t(to).cwd.clone();
                let verb = if *mv {
                    self.i18n.t("dlg-move-verb")
                } else {
                    self.i18n.t("dlg-copy-verb")
                };
                ui.label(self.i18n.tf(
                    "dlg-transfer-msg",
                    &[
                        ("verb", FluentValue::from(verb.as_str())),
                                      ("count", FluentValue::from(items.len())),
                                      ("dst", FluentValue::from(dst_dir.display().to_string().as_str())),
                    ],
                ));
                ui.add_space(8.0);
                let mut go = false;
                ui.horizontal(|ui| {
                    if ui.button(verb.as_str()).clicked() {
                        go = true;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if go || enter {
                    let (mv_v, from_v, items_v) = (*mv, *from, items.clone());
                    self.start_transfer(from_v, mv_v, items_v);
                    keep = false;
                }
                if esc {
                    keep = false;
                }
            }
            Dialog::Delete { g, items, permanent } => {
                let msg_key = if *permanent {
                    "dlg-delete-perm-msg"
                } else {
                    "dlg-delete-msg"
                };
                ui.label(self.i18n.tf(msg_key, &[("count", FluentValue::from(items.len()))]));
                ui.add_space(8.0);
                let mut go = false;
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("action-delete")).clicked() {
                        go = true;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if go || enter {
                    let (g_v, items_v, perm_v) = (*g, items.clone(), *permanent);
                    self.start_delete(g_v, items_v, perm_v);
                    keep = false;
                }
                if esc {
                    keep = false;
                }
            }
            Dialog::Name { kind, g, old, text, focus } => {
                let r = ui.add(egui::TextEdit::singleline(text).desired_width(280.0));
                if *focus {
                    r.request_focus();
                    *focus = false;
                }
                self.text_focus_next |= r.has_focus();
                ui.add_space(8.0);
                let mut go = false;
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("btn-ok")).clicked() {
                        go = true;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if go || enter {
                    let (k_v, g_v, old_v, txt_v) = (*kind, *g, old.clone(), text.clone());
                    self.do_name(k_v, g_v, old_v, &txt_v);
                    keep = false;
                }
                if esc {
                    keep = false;
                }
            }
            Dialog::Password { conn, g, text, focus } => {
                ui.label(self.i18n.tf("dlg-password-msg", &[("name", FluentValue::from(conn.name.as_str()))]));
                let r = ui.add(egui::TextEdit::singleline(text).password(true).desired_width(260.0));
                if *focus {
                    r.request_focus();
                    *focus = false;
                }
                self.text_focus_next |= r.has_focus();
                ui.add_space(8.0);
                let mut go = false;
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("conn-connect")).clicked() {
                        go = true;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if go || enter {
                    let mut c = conn.clone();
                    c.password = text.clone();
                    let g_v = *g;
                    self.connect_with(g_v, c);
                    keep = false;
                }
                if esc {
                    keep = false;
                }
            }
            Dialog::Vault { mode, purpose, text, text2, msg, focus } => {
                let is_create = *mode == VaultMode::Create;
                ui.label(if is_create {
                    self.i18n.t("dlg-vault-create-msg")
                } else {
                    self.i18n.t("dlg-vault-unlock-msg")
                });
                let r1 = ui.add(egui::TextEdit::singleline(text).password(true).desired_width(260.0));
                if *focus {
                    r1.request_focus();
                    *focus = false;
                }
                self.text_focus_next |= r1.has_focus();
                if is_create {
                    ui.label(self.i18n.t("dlg-vault-repeat"));
                    let r2 = ui.add(egui::TextEdit::singleline(text2).password(true).desired_width(260.0));
                    self.text_focus_next |= r2.has_focus();
                }
                if !msg.is_empty() {
                    ui.colored_label(Color32::from_rgb(231, 76, 60), msg.as_str());
                }
                ui.add_space(8.0);
                let mut go = false;
                ui.horizontal(|ui| {
                    let btn_lbl = if is_create {
                        self.i18n.t("dlg-vault-create-btn")
                    } else {
                        self.i18n.t("dlg-vault-unlock-btn")
                    };
                    if ui.button(btn_lbl).clicked() {
                        go = true;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if go || enter {
                    let ok = if is_create {
                        if text.len() < 4 {
                            *msg = self.i18n.t("err-vault-min-len");
                            false
                        } else if text != text2 {
                            *msg = self.i18n.t("err-vault-mismatch");
                            false
                        } else {
                            match self.vault.create(text) {
                                Ok(()) => true,
              Err(e) => {
                  *msg = e;
                  false
              }
                            }
                        }
                    } else {
                        match self.vault.unlock(text) {
                            Ok(()) => true,
              Err(e) => {
                  *msg = e;
                  false
              }
                        }
                    };
                    if ok {
                        let purp = *purpose;
                        keep = false;
                        match purp {
                            VaultFor::Connect(i) => self.connect_saved(i),
                            VaultFor::SaveMgr => self.mgr_save_current(),
                            VaultFor::Pick => self.fill_manager_password(),
                        }
                    }
                }
                if esc {
                    keep = false;
                }
            }
            Dialog::Run { path } => {
                ui.label(self.i18n.tf("dlg-run-msg", &[("name", FluentValue::from(file_name(path).as_str()))]));
                ui.add_space(8.0);
                let p_v = path.clone();
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("ctx-run")).clicked() {
                        self.run_file(&p_v, false);
                        keep = false;
                    }
                    if ui.button(self.i18n.t("ctx-run-terminal")).clicked() {
                        self.run_file(&p_v, true);
                        keep = false;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if esc {
                    keep = false;
                }
            }
            Dialog::ExtractTo { archive, dest, subfolder, focus } => {
                ui.label(self.i18n.tf("dlg-extract-msg", &[("name", FluentValue::from(file_name(archive).as_str()))]));
                let r = ui.add(egui::TextEdit::singleline(dest).desired_width(300.0));
                if *focus {
                    r.request_focus();
                    *focus = false;
                }
                self.text_focus_next |= r.has_focus();
                ui.checkbox(subfolder, self.i18n.t("dlg-extract-subfolder"));
                ui.add_space(8.0);
                let mut go = false;
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("ctx-extract-here")).clicked() {
                        go = true;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if go || enter {
                    let (a_v, d_v, sub_v) = (archive.clone(), PathBuf::from(dest.trim()), *subfolder);
                    self.start_extract(a_v, d_v, sub_v);
                    keep = false;
                }
                if esc {
                    keep = false;
                }
            }
            Dialog::Zip { g, items, name, focus } => {
                ui.label(self.i18n.tf("dlg-zip-msg", &[("count", FluentValue::from(items.len()))]));
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(280.0));
                if *focus {
                    r.request_focus();
                    *focus = false;
                }
                self.text_focus_next |= r.has_focus();
                ui.add_space(8.0);
                let mut go = false;
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("ctx-zip-create")).clicked() {
                        go = true;
                    }
                    if ui.button(self.i18n.t("btn-cancel")).clicked() {
                        keep = false;
                    }
                });
                if go || enter {
                    let g_v = *g;
                    let mut out_name = name.trim().to_string();
                    if !out_name.to_lowercase().ends_with(".zip") {
                        out_name.push_str(".zip");
                    }
                    let out_path = self.t(g_v).cwd.join(&out_name);
                    let srcs = items.clone();
                    let title = self.i18n.tf("job-zipping", &[("name", FluentValue::from(out_name.as_str()))]);
                    self.start_job(title, move |p| {
                        archive::create_zip(&srcs, &out_path, p)?;
                        Ok(JobOut::Done)
                    });
                    keep = false;
                }
                if esc {
                    keep = false;
                }
            }
        });

        if keep {
            self.dialog = Some(d);
        }
    }

    fn dialog_title(&self, d: &Dialog) -> String {
        match d {
            Dialog::Transfer { mv, .. } => {
                if *mv {
                    self.i18n.t("dlg-move-title")
                } else {
                    self.i18n.t("dlg-copy-title")
                }
            }
            Dialog::Delete { permanent, .. } => {
                if *permanent {
                    self.i18n.t("dlg-delete-perm-title")
                } else {
                    self.i18n.t("dlg-delete-title")
                }
            }
            Dialog::Name { kind, .. } => match kind {
                NameKind::Folder => self.i18n.t("dlg-new-folder-title"),
                NameKind::File => self.i18n.t("dlg-new-file-title"),
                NameKind::Rename => self.i18n.t("dlg-rename-title"),
            },
            Dialog::Password { .. } => self.i18n.t("dlg-password-title"),
            Dialog::Vault { mode, .. } => {
                if *mode == VaultMode::Create {
                    self.i18n.t("dlg-vault-create-title")
                } else {
                    self.i18n.t("dlg-vault-unlock-title")
                }
            }
            Dialog::Run { .. } => self.i18n.t("dlg-run-title"),
            Dialog::ExtractTo { .. } => self.i18n.t("dlg-extract-title"),
            Dialog::Zip { .. } => self.i18n.t("ctx-zip-create"),
        }
    }

    // ───────────── Connection Manager ─────────────

    pub(super) fn manager_window(&mut self, ctx: &egui::Context) {
        let Some(mut m) = self.mgr.take() else { return };
        let mut act: Option<MgrAct> = None;
        let mut pick: Option<usize> = None;
        let mut close = false;
        let vault_unlocked = self.vault.unlocked();
        let vault_exists = self.vault.exists();
        let i18n = &self.i18n;

        let title = i18n.t("mgr-title");
        let modal_now = self.dialog.is_some();
        let closed = os_window(ctx, "k42-manager", &title, [860.0, 580.0], !modal_now, |ui| {
            ui.columns(2, |cols| {
                let left = &mut cols[0];
                left.set_min_width(210.0);
                left.label(RichText::new(i18n.t("mgr-saved")).strong());
                left.separator();
                let tr = |k: &str, fb: &str| -> String {
                    let t = i18n.t(k);
                    if t == k { fb.to_string() } else { t }
                };
                if self.connections.is_empty() {
                    left.add_space(4.0);
                    left.label(RichText::new(tr("mgr-empty", "Keine gespeicherten Verbindungen.")).weak());
                }
                egui::ScrollArea::vertical().id_salt("mgr_list").max_height(360.0).auto_shrink([false, true]).show(left, |ui| {
                    let del_id = egui::Id::new("k42_mgr_del_confirm");
                    let pending: Option<usize> = ui.data(|d| d.get_temp::<Option<usize>>(del_id)).flatten();
                    for (i, c) in self.connections.iter().enumerate() {
                        let selected = m.sel == Some(i);
                        let detail = if c.path.is_empty() { c.host.clone() } else { format!("{} · {}", c.host, c.path) };
                        let text = format!("{}  ·  {}\n{}", c.name, c.kind.label(), detail);
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let armed = pending == Some(i);
                                let del_btn = if armed {
                                    egui::Button::new(RichText::new("🗑 ?").color(Color32::from_rgb(231, 76, 60)))
                                } else {
                                    egui::Button::new("🗑")
                                };
                                let tip = if armed { tr("mgr-delete-confirm", "Zum Löschen erneut klicken") } else { tr("action-delete", "Löschen") };
                                if ui.add(del_btn).on_hover_text(tip).clicked() {
                                    if armed {
                                        ui.data_mut(|d| d.insert_temp::<Option<usize>>(del_id, None));
                                        act = Some(MgrAct::DeleteAt(i));
                                    } else {
                                        ui.data_mut(|d| d.insert_temp::<Option<usize>>(del_id, Some(i)));
                                    }
                                }
                                if ui.button("📝").on_hover_text(tr("mgr-edit", "Bearbeiten")).clicked() {
                                    pick = Some(i);
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    if ui.selectable_label(selected, text).clicked() {
                                        pick = Some(i);
                                    }
                                });
                            });
                        });
                    }
                });
                left.separator();
                left.horizontal_wrapped(|ui| {
                    if ui.button(i18n.t("mgr-new-ftp")).clicked() {
                        act = Some(MgrAct::New(Kind::Ftp));
                    }
                    if ui.button(i18n.t("mgr-new-smb")).clicked() {
                        act = Some(MgrAct::New(Kind::Smb));
                    }
                    if ui.button(i18n.t("mgr-new-nfs")).clicked() {
                        act = Some(MgrAct::New(Kind::Nfs));
                    }
                    if ui.button(i18n.t("mgr-new-cloud")).clicked() {
                        act = Some(MgrAct::New(Kind::Cloud));
                    }
                });
                left.add_space(6.0);
                let v_status = if vault_unlocked {
                    i18n.t("mgr-vault-unlocked")
                } else if vault_exists {
                    i18n.t("mgr-vault-locked")
                } else {
                    i18n.t("mgr-vault-uninit")
                };
                left.label(RichText::new(v_status).small().weak());
                if let Some(dir) = crate::util::config_dir() {
                    left.label(RichText::new(format!("{}: {}", tr("mgr-config-dir", "Konfiguration"), dir.display())).small().weak());
                }

                let right = &mut cols[1];
                right.label(RichText::new(i18n.t("mgr-profile")).strong());
                right.separator();
                egui::Grid::new("mgr_grid").num_columns(2).spacing([8.0, 6.0]).show(right, |ui| {
                    ui.label(i18n.t("mgr-kind"));
                    egui::ComboBox::from_id_salt("mgr_kind")
                    .selected_text(m.edit.kind.label())
                    .show_ui(ui, |ui| {
                        for k in [Kind::Ftp, Kind::Smb, Kind::Nfs, Kind::Cloud] {
                            if ui.selectable_label(m.edit.kind == k, k.label()).clicked() {
                                let keep_name = m.edit.name.clone();
                                m.edit = Connection::new(k);
                                m.edit.name = keep_name;
                                m.shares.clear();
                                if k == Kind::Cloud {
                                    m.remotes = cloud::list_remotes().unwrap_or_default();
                                }
                            }
                        }
                    });
                    ui.end_row();

                    ui.label(i18n.t("mgr-name"));
                    let r = ui.add(egui::TextEdit::singleline(&mut m.edit.name).desired_width(240.0));
                    self.text_focus_next |= r.has_focus();
                    ui.end_row();

                    if m.edit.kind == Kind::Cloud {
                        ui.label(i18n.t("mgr-rclone-remote"));
                        let shown = if m.edit.host.is_empty() {
                            i18n.t("mgr-select-placeholder")
                        } else {
                            m.edit.host.clone()
                        };
                        egui::ComboBox::from_id_salt("mgr_remote").selected_text(shown).show_ui(ui, |ui| {
                            for rem in &m.remotes {
                                if ui.selectable_label(m.edit.host == *rem, rem).clicked() {
                                    m.edit.host = rem.clone();
                                }
                            }
                        });
                        ui.end_row();

                        ui.label(i18n.t("mgr-remote-path"));
                        let r = ui.add(egui::TextEdit::singleline(&mut m.edit.path).desired_width(240.0));
                        self.text_focus_next |= r.has_focus();
                        ui.end_row();
                    } else {
                        ui.label(i18n.t("mgr-host"));
                        let r = ui.add(egui::TextEdit::singleline(&mut m.edit.host).desired_width(240.0));
                        self.text_focus_next |= r.has_focus();
                        ui.end_row();

                        if m.edit.kind == Kind::Ftp {
                            ui.label(i18n.t("mgr-port"));
                            let mut p_str = m.edit.port.to_string();
                            let r = ui.add(egui::TextEdit::singleline(&mut p_str).desired_width(80.0));
                            self.text_focus_next |= r.has_focus();
                            if let Ok(v) = p_str.trim().parse::<u16>() {
                                m.edit.port = v;
                            }
                            ui.end_row();
                        }

                        ui.label(if m.edit.kind == Kind::Ftp {
                            i18n.t("mgr-start-dir")
                        } else {
                            i18n.t("mgr-share-export")
                        });
                        let r = ui.add(egui::TextEdit::singleline(&mut m.edit.path).desired_width(240.0));
                        self.text_focus_next |= r.has_focus();
                        ui.end_row();

                        if m.edit.kind != Kind::Nfs {
                            ui.label(i18n.t("mgr-user"));
                            let r = ui.add(egui::TextEdit::singleline(&mut m.edit.user).desired_width(240.0));
                            self.text_focus_next |= r.has_focus();
                            ui.end_row();

                            ui.label(i18n.t("mgr-password"));
                            let r = ui.add(egui::TextEdit::singleline(&mut m.edit.password).password(true).desired_width(240.0));
                            self.text_focus_next |= r.has_focus();
                            ui.end_row();

                            ui.label(String::new());
                            ui.checkbox(&mut m.edit.save_password, i18n.t("mgr-save-vault"));
                            ui.end_row();
                        }
                    }

                    if m.edit.kind != Kind::Ftp {
                        ui.label(i18n.t("mgr-mountpoint"));
                        let r = ui.add(egui::TextEdit::singleline(&mut m.edit.mountpoint).desired_width(240.0));
                        self.text_focus_next |= r.has_focus();
                        ui.end_row();
                    }

                    if m.edit.kind == Kind::Smb {
                        ui.label(i18n.t("mgr-domain-workgroup"));
                        let r = ui.add(egui::TextEdit::singleline(&mut m.edit.domain).desired_width(240.0));
                        self.text_focus_next |= r.has_focus();
                        ui.end_row();
                    }

                    if m.edit.kind != Kind::Ftp {
                        ui.label(i18n.t("mgr-options"));
                        let r = ui.add(egui::TextEdit::singleline(&mut m.edit.options).desired_width(240.0));
                        self.text_focus_next |= r.has_focus();
                        ui.end_row();
                    }
                });

                right.add_space(6.0);
                right.horizontal_wrapped(|ui| {
                    if m.edit.kind == Kind::Smb || m.edit.kind == Kind::Nfs {
                        if ui.button(i18n.t("mgr-discover")).clicked() {
                            act = Some(MgrAct::Discover);
                        }
                    }
                    if m.edit.kind == Kind::Cloud {
                        if ui.button(i18n.t("mgr-refresh-remotes")).clicked() {
                            act = Some(MgrAct::RefreshRemotes);
                        }
                        if ui.button(i18n.t("mgr-rclone-config")).clicked() {
                            act = Some(MgrAct::CloudSetup);
                        }
                    }
                });

                if !m.shares.is_empty() {
                    right.add_space(4.0);
                    egui::ScrollArea::vertical().id_salt("mgr_shares").max_height(90.0).show(right, |ui| {
                        for sh in &m.shares {
                            if ui.selectable_label(m.edit.path == *sh, sh).clicked() {
                                m.edit.path = sh.clone();
                            }
                        }
                    });
                }

                right.add_space(8.0);
                right.separator();
                right.horizontal_wrapped(|ui| {
                    if ui.button(i18n.t("conn-connect")).clicked() {
                        act = Some(MgrAct::Connect);
                    }
                    if ui.button(i18n.t("mgr-save-btn")).clicked() {
                        act = Some(MgrAct::Save);
                    }
                    if ui.button(i18n.t("mgr-duplicate")).clicked() {
                        act = Some(MgrAct::Duplicate);
                    }
                    if ui.button(i18n.t("action-delete")).clicked() {
                        act = Some(MgrAct::Delete);
                    }
                    if m.edit.kind != Kind::Ftp {
                        if ui.button(i18n.t("media-persist")).clicked() {
                            act = Some(MgrAct::Persist);
                        }
                        if ui.button(i18n.t("media-unmount")).clicked() {
                            act = Some(MgrAct::Unmount);
                        }
                        if ui.button(i18n.t("media-remove-persist")).clicked() {
                            act = Some(MgrAct::RemovePersist);
                        }
                    }
                    if ui.button(i18n.t("btn-close")).clicked() {
                        close = true;
                    }
                });
                if m.edit.is_persistent() {
                    right.add_space(4.0);
                    right.label(RichText::new(i18n.t("permanent_installed")).small());
                }
                if m.edit.kind == Kind::Cloud && !cloud::available() {
                    right.add_space(4.0);
                    let notInstalled = i18n.t("rclone_missing");
                    right.colored_label(
                        Color32::from_rgb(231, 76, 60),
                                        notInstalled,
                    );
                }
                if m.edit.kind == Kind::Smb {
                    right.add_space(4.0);
                    right.label(RichText::new(i18n.t("mgr-smb-note")).small().weak());
                }
                if !m.msg.is_empty() {
                    right.add_space(4.0);
                    right.label(RichText::new(m.msg.as_str()).small());
                }
            });
        });
        if closed {
            close = true;
        }

        if let Some(i) = pick {
            if let Some(c) = self.connections.get(i).cloned() {
                m.sel = Some(i);
                m.edit = c;
                m.shares.clear();
                m.msg.clear();
                if m.edit.kind == Kind::Cloud {
                    m.remotes = cloud::list_remotes().unwrap_or_default();
                }
            }
            let need_pw = m.edit.save_password;
            self.mgr = Some(m);
            if need_pw {
                self.fill_manager_password();
            }
            return;
        }
        if let Some(a) = act {
            self.mgr_action(&mut m, a);
        }
        if !close {
            self.mgr = Some(m);
        }
    }

    // ───────────── Progress ─────────────

    pub(super) fn job_window(&mut self, ctx: &egui::Context) {
        let Some(j) = &self.job else { return };
        let title = j.title.clone();
        let bytes = j.prog.bytes.load(std::sync::atomic::Ordering::Relaxed);
        let text = j.prog.text();
        let mut cancel = false;
        egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_min_width(340.0);
            let frac = if bytes == 0 {
                0.0
            } else {
                ((bytes % (10 * 1024 * 1024)) as f32) / (10.0 * 1024.0 * 1024.0)
            };
            ui.add(egui::ProgressBar::new(frac));
            if !text.is_empty() {
                ui.label(text.as_str());
            }
            ui.add_space(6.0);
            if ui.button(self.i18n.t("btn-cancel")).clicked() {
                cancel = true;
            }
        });
        if cancel {
            j.prog.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(80));
    }

    // ───────────── Preview ─────────────

    pub(super) fn viewer_window(&mut self, ctx: &egui::Context) {
        let Some(mut v) = self.viewer.take() else { return };
        let mut open = true;
        let mut step: Option<i32> = None;
        let title = self.i18n.tf("viewer-title", &[("name", FluentValue::from(file_name(&v.path).as_str()))]);

        // Standalone, non-modal operating system window (separate viewport).
        let id = egui::ViewportId::from_hash_of("k42-viewer");
        let builder = egui::ViewportBuilder::default()
            .with_title(title.clone())
            .with_inner_size([900.0, 650.0])
            .with_min_inner_size([360.0, 240.0])
            .with_app_id("k42-explorer");

        ctx.show_viewport_immediate(id, builder, |vctx, class| {
            let mut draw = |ui: &mut egui::Ui| match &mut v.kind {
                ViewerKind::Text(txt) => {
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(txt)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(26),
                        );
                    });
                }
                ViewerKind::Image => {
                    let mut fit_toggle = false;
                    ui.horizontal(|ui| {
                        if ui.button(self.i18n.t("viewer-prev")).clicked() {
                            step = Some(-1);
                        }
                        if ui.button(self.i18n.t("viewer-next")).clicked() {
                            step = Some(1);
                        }
                        ui.separator();
                        if ui.selectable_label(v.fit, self.i18n.t("viewer-fit")).clicked() {
                            fit_toggle = true;
                        }
                    });
                    if fit_toggle {
                        v.fit = !v.fit;
                    }
                    ui.separator();
                    let uri = format!("file://{}", v.path.display());
                    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                        let img = egui::Image::new(uri);
                        if v.fit {
                            ui.add(img.max_size(ui.available_size()));
                        } else {
                            ui.add(img);
                        }
                    });
                }
                ViewerKind::Binary => {
                    ui.label(self.i18n.t("viewer-binary"));
                }
            };

            if class == egui::ViewportClass::Embedded {
                // Backend without multi-window support → Window-within-a-window as before.
                egui::Window::new(title.clone())
                    .open(&mut open)
                    .default_size([760.0, 540.0])
                    .resizable(true)
                    .show(vctx, |ui| draw(ui));
            } else {
                egui::CentralPanel::default().show(vctx, |ui| draw(ui));
                if vctx.input(|i| i.viewport().close_requested()) {
                    open = false;
                }
                let (esc, left, right) = vctx.input(|i| {
                    (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight))
                });
                if esc {
                    open = false;
                } else if left {
                    step = Some(-1);
                } else if right {
                    step = Some(1);
                }
            }
        });

        if !open {
            if matches!(v.kind, ViewerKind::Image) {
                self.ctx.forget_image(&format!("file://{}", v.path.display()));
            }
            return;
        }
        let is_image = matches!(v.kind, ViewerKind::Image);
        self.viewer = Some(v);
        if let (Some(d), true) = (step, is_image) {
            self.viewer_step(d);
        }
    }

    // ───────────── Properties ─────────────

    pub(super) fn props_window(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.props.take() else { return };

        let mut open = true;
        let mut ok_clicked = false;
        let mut apply_clicked = false;
        let mut cancel_clicked = false;
        let mut hash_req: Option<HashAlgo> = None;

        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));

        let perm_options = [
            (0u32, self.i18n.t("perm-none")),
            (4u32, self.i18n.t("perm-read")),
            (6u32, self.i18n.t("perm-read-write")),
        ];
        let saved_msg = self.i18n.t("props-saved");

        let apply_changes = |p: &mut Props| -> bool {
            let mut ok = true;

            if (p.edit_mode & 0o7777) != (p.mode & 0o7777) {
                let mut perms = match fs::metadata(&p.path) {
                    Ok(m) => m.permissions(),
                    Err(e) => {
                        p.status_msg = e.to_string();
                        return false;
                    }
                };
                perms.set_mode(p.edit_mode & 0o7777);
                match fs::set_permissions(&p.path, perms) {
                    Ok(()) => {
                        p.mode = p.edit_mode & 0o7777;
                    }
                    Err(e) if elevate::is_perm(&e) => {
                        let oct = format!("{:04o}", p.edit_mode & 0o7777);
                        let res = Command::new("pkexec")
                        .args(["chmod", &oct])
                        .arg(&p.path)
                        .output();
                        match res {
                            Ok(o) if o.status.success() => {
                                p.mode = p.edit_mode & 0o7777;
                            }
                            Ok(o) => {
                                p.status_msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                                ok = false;
                            }
                            Err(err) => {
                                p.status_msg = err.to_string();
                                ok = false;
                            }
                        }
                    }
                    Err(e) => {
                        p.status_msg = e.to_string();
                        ok = false;
                    }
                }
            }

            let tags_joined = p.tags.join(", ");
            if let Err(e) = write_xattr_value(&p.path, "user.xdg.tags", &tags_joined) {
                p.status_msg = e;
                ok = false;
            }
            if let Err(e) = write_xattr_value(&p.path, "user.xdg.comment", &p.comment) {
                p.status_msg = e;
                ok = false;
            }

            let new_name = p.edit_name.trim().to_string();
            if !new_name.is_empty() && new_name != p.name && !new_name.contains('/') {
                if let Some(parent) = p.path.parent() {
                    let target = parent.join(&new_name);
                    match ops::rename_any(&p.path, &target) {
                        Ok(()) => {
                            p.path = target;
                            p.name = new_name;
                        }
                        Err(e) => {
                            p.status_msg = e;
                            ok = false;
                        }
                    }
                }
            }

            if ok {
                p.status_msg = saved_msg.clone();
            }
            ok
        };

        let title = self.i18n.tf("props-title", &[("name", FluentValue::from(p.name.as_str()))]);

        egui::Window::new(title)
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(500.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut p.tab, PropsTab::General, self.i18n.t("props-tab-general"));
                ui.selectable_value(&mut p.tab, PropsTab::Permissions, self.i18n.t("props-tab-perms"));
                ui.selectable_value(&mut p.tab, PropsTab::Checksums, self.i18n.t("props-tab-checksums"));
                ui.selectable_value(&mut p.tab, PropsTab::Details, self.i18n.t("props-tab-details"));
            });
            ui.separator();
            ui.add_space(6.0);

            match p.tab {
                PropsTab::General => {
                    ui.horizontal(|ui| {
                        ui.label(if p.is_dir { "📁" } else { "📄" });
                        let r = ui.add(egui::TextEdit::singleline(&mut p.edit_name).desired_width(f32::INFINITY));
                        self.text_focus_next |= r.has_focus();
                    });
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    let kind_txt = if p.is_dir {
                        self.i18n.t("kind-folder")
                    } else {
                        let ext = ext_lower(&p.name);
                        if ext.is_empty() {
                            self.i18n.t("kind-file")
                        } else {
                            let up = ext.to_uppercase();
                            self.i18n.tf("kind-ext", &[("ext", FluentValue::from(up.as_str()))])
                        }
                    };

                    egui::Grid::new("props_general_grid")
                    .num_columns(2)
                    .spacing([14.0, 7.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new(self.i18n.t("props-kind")).strong());
                        ui.label(kind_txt);
                        ui.end_row();

                        ui.label(RichText::new(self.i18n.t("props-location")).strong());
                        let loc = p
                        .path
                        .parent()
                        .map(|par| par.display().to_string())
                        .unwrap_or_else(|| "/".to_string());
                        ui.label(loc);
                        ui.end_row();

                        ui.label(RichText::new(self.i18n.t("props-size")).strong());
                        let sz_txt = if let Some(cnt) = p.items {
                            format!(
                                "{} ({} Bytes, {} Elemente)",
                                    fmt_size(p.size),
                                    fmt_grouped(p.size),
                                    fmt_grouped(cnt as u64)
                            )
                        } else {
                            format!("{} ({} Bytes)", fmt_size(p.size), fmt_grouped(p.size))
                        };
                        ui.label(sz_txt);
                        ui.end_row();

                        ui.label(RichText::new(self.i18n.t("props-disk-size")).strong());
                        ui.label(format!("{} ({} Bytes)", fmt_size(p.disk_size), fmt_grouped(p.disk_size)));
                        ui.end_row();

                        ui.label(RichText::new(self.i18n.t("props-created")).strong());
                        ui.label(fmt_time(p.created));
                        ui.end_row();

                        ui.label(RichText::new(self.i18n.t("props-modified")).strong());
                        ui.label(fmt_time(p.modified));
                        ui.end_row();

                        ui.label(RichText::new(self.i18n.t("props-accessed")).strong());
                        ui.label(fmt_time(p.accessed));
                        ui.end_row();
                    });
                }

                PropsTab::Permissions => {
                    ui.label(RichText::new(self.i18n.t("props-perms-heading")).strong());
                    ui.add_space(6.0);

                    let mut u_rw = (p.edit_mode >> 6) & 0b110;
                    let mut g_rw = (p.edit_mode >> 3) & 0b110;
                    let mut o_rw = p.edit_mode & 0b110;
                    let mut exec = (p.edit_mode & 0o111) != 0;

                    let rw_label = |bits: u32| -> String {
                        perm_options
                        .iter()
                        .find(|(b, _)| *b == bits)
                        .map(|(_, l)| l.clone())
                        .unwrap_or_else(|| format!("{bits}"))
                    };

                    egui::Grid::new("props_perms_grid")
                    .num_columns(2)
                    .spacing([14.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(self.i18n.t("props-owner"));
                        egui::ComboBox::from_id_salt("perm_owner")
                        .selected_text(rw_label(u_rw))
                        .show_ui(ui, |ui| {
                            for (bits, lbl) in &perm_options {
                                if ui.selectable_label(u_rw == *bits, lbl).clicked() {
                                    u_rw = *bits;
                                }
                            }
                        });
                        ui.end_row();

                        ui.label(self.i18n.t("props-group"));
                        egui::ComboBox::from_id_salt("perm_group")
                        .selected_text(rw_label(g_rw))
                        .show_ui(ui, |ui| {
                            for (bits, lbl) in &perm_options {
                                if ui.selectable_label(g_rw == *bits, lbl).clicked() {
                                    g_rw = *bits;
                                }
                            }
                        });
                        ui.end_row();

                        ui.label(self.i18n.t("props-others"));
                        egui::ComboBox::from_id_salt("perm_others")
                        .selected_text(rw_label(o_rw))
                        .show_ui(ui, |ui| {
                            for (bits, lbl) in &perm_options {
                                if ui.selectable_label(o_rw == *bits, lbl).clicked() {
                                    o_rw = *bits;
                                }
                            }
                        });
                        ui.end_row();

                        ui.label(self.i18n.t("props-exec-label"));
                        ui.checkbox(&mut exec, self.i18n.t("props-exec-check"));
                        ui.end_row();
                    });

                    let special = p.edit_mode & 0o7000;
                    let exec_bits = if exec { 0o111 } else { 0 };
                    let computed = special | (u_rw << 6) | (g_rw << 3) | o_rw | exec_bits;
                    if computed != p.edit_mode {
                        p.edit_mode = computed;
                        p.octal_input = format!("{:04o}", p.edit_mode);
                    }

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(self.i18n.t("props-octal"));
                        let r = ui.add(egui::TextEdit::singleline(&mut p.octal_input).desired_width(70.0));
                        self.text_focus_next |= r.has_focus();
                        if r.changed() {
                            if let Ok(val) = u32::from_str_radix(p.octal_input.trim(), 8) {
                                p.edit_mode = val & 0o7777;
                            }
                        }
                        ui.monospace(mode_string(p.edit_mode));
                    });

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(RichText::new(self.i18n.t("props-ownership-heading")).strong());
                    ui.add_space(4.0);
                    egui::Grid::new("props_owner_grid")
                    .num_columns(2)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(self.i18n.t("props-user"));
                        ui.label(&p.owner_name);
                        ui.end_row();
                        ui.label(self.i18n.t("props-group"));
                        ui.label(&p.group_name);
                        ui.end_row();
                    });
                }

                PropsTab::Checksums => {
                    if p.is_dir {
                        ui.label(RichText::new(self.i18n.t("props-checksum-dir")).weak());
                    } else {
                        ui.label(self.i18n.t("props-checksum-hint"));
                        ui.add_space(6.0);
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut p.expected_hash)
                            .hint_text(self.i18n.t("props-checksum-placeholder"))
                            .desired_width(f32::INFINITY),
                        );
                        self.text_focus_next |= r.has_focus();

                        let exp = p.expected_hash.trim().to_lowercase();
                        if !exp.is_empty() {
                            let all_hashes = [
                                p.md5.as_deref(),
              p.sha1.as_deref(),
              p.sha256.as_deref(),
              p.sha512.as_deref(),
                            ];
                            if all_hashes.into_iter().flatten().any(|h| h.eq_ignore_ascii_case(&exp)) {
                                ui.colored_label(Color32::from_rgb(46, 204, 113), self.i18n.t("props-checksum-match"));
                            } else if all_hashes.into_iter().any(|h| h.is_some()) {
                                ui.colored_label(Color32::from_rgb(231, 76, 60), self.i18n.t("props-checksum-mismatch"));
                            }
                        }

                        ui.add_space(8.0);
                        egui::Grid::new("props_hash_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            for (label, algo, val) in [
                                ("MD5:", HashAlgo::Md5, &p.md5),
                              ("SHA1:", HashAlgo::Sha1, &p.sha1),
                              ("SHA256:", HashAlgo::Sha256, &p.sha256),
                              ("SHA512:", HashAlgo::Sha512, &p.sha512),
                            ] {
                                ui.label(RichText::new(label).strong());
                                if let Some(h) = val {
                                    ui.horizontal(|ui| {
                                        ui.monospace(h);
                                        if ui.small_button("📋").clicked() {
                                            ui.output_mut(|o| o.copied_text = h.clone());
                                        }
                                    });
                                } else if p.hash_busy == Some(algo) {
                                    ui.spinner();
                                } else if ui
                                    .add_enabled(p.hash_busy.is_none(), egui::Button::new(self.i18n.t("props-checksum-calc")))
                                    .clicked()
                                    {
                                        hash_req = Some(algo);
                                    }
                                    ui.end_row();
                            }
                        });
                    }
                }

                PropsTab::Details => {
                    ui.label(RichText::new(self.i18n.t("props-tags-heading")).strong());
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let mut remove_idx: Option<usize> = None;
                        for (idx, tag) in p.tags.iter().enumerate() {
                            if ui.small_button(format!("🏷 {tag}  ×")).clicked() {
                                remove_idx = Some(idx);
                            }
                        }
                        if let Some(idx) = remove_idx {
                            p.tags.remove(idx);
                        }
                    });
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut p.new_tag)
                            .hint_text(self.i18n.t("props-tag-placeholder"))
                            .desired_width(220.0),
                        );
                        self.text_focus_next |= r.has_focus();
                        let add_now = ui.button(self.i18n.t("props-tag-add")).clicked()
                        || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if add_now {
                            let clean = p.new_tag.trim().replace(',', " ");
                            if !clean.is_empty() && !p.tags.iter().any(|t| t.eq_ignore_ascii_case(&clean)) {
                                p.tags.push(clean);
                            }
                            p.new_tag.clear();
                        }
                    });

                    ui.add_space(10.0);
                    ui.label(RichText::new(self.i18n.t("props-comment-heading")).strong());
                    let r_com = ui.add(
                        egui::TextEdit::multiline(&mut p.comment)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                    );
                    self.text_focus_next |= r_com.has_focus();
                }
            }

            if !p.status_msg.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&p.status_msg).small().weak());
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(self.i18n.t("btn-ok")).clicked() {
                    ok_clicked = true;
                }
                if ui.button(self.i18n.t("btn-apply")).clicked() {
                    apply_clicked = true;
                }
                if ui.button(self.i18n.t("btn-cancel")).clicked() {
                    cancel_clicked = true;
                }
            });
        });

        if let Some(algo) = hash_req {
            p.hash_busy = Some(algo);
            let target = p.path.clone();
            self.compute_hash(target, algo);
        }

        if ok_clicked {
            if apply_changes(&mut p) {
                self.reload_all();
                return;
            }
        } else if apply_clicked {
            if apply_changes(&mut p) {
                self.reload_all();
            }
        } else if esc || !open || cancel_clicked {
            return;
        }

        self.props = Some(p);
    }
}