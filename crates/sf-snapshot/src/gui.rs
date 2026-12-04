use crate::autostart::set_autostart;
use crate::tray::{TrayAction, TrayController};
use crate::watcher::{trigger_manual_collection, SharedWatcherState};
use eframe::egui;
use sf_snapshot_core::bundle::create_shareable_zip;
use sf_snapshot_core::collector::CollectorState;
use sf_snapshot_core::config::{AppConfig, ModManagerKind};
use sf_snapshot_core::discovery::{discover_environment, DiscoveredEnvironment};
use sf_snapshot_core::media::attach_media_file;
use sf_snapshot_core::retention::{apply_retention, list_sessions, SessionRecord};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Sessions,
    Setup,
    Media,
    Retention,
}

pub struct SnapshotApp {
    shared: Arc<Mutex<SharedWatcherState>>,
    paused: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    tray: Option<TrayController>,
    tab: Tab,
    discovered: DiscoveredEnvironment,
    sessions: Vec<SessionRecord>,
    zip_include_media: bool,
    zip_scrub_usernames: bool,
    new_watched_proc: String,
    new_redact_term: String,
    quitting: bool,
    status_toast: String,
}

impl SnapshotApp {
    pub fn new(
        shared: Arc<Mutex<SharedWatcherState>>,
        paused: Arc<AtomicBool>,
        shutdown: Arc<AtomicBool>,
        tray: Option<TrayController>,
    ) -> Self {
        let (cfg, discovered) = {
            let st = shared.lock().unwrap();
            let d = discover_environment(&st.config);
            (st.config.clone(), d)
        };
        let zip_include_media = cfg.export.zip_include_media_default;
        let zip_scrub_usernames = cfg.export.zip_scrub_usernames_default;
        let mut app = Self {
            shared,
            paused,
            shutdown,
            tray,
            tab: Tab::Sessions,
            discovered,
            sessions: Vec::new(),
            zip_include_media,
            zip_scrub_usernames,
            new_watched_proc: String::new(),
            new_redact_term: String::new(),
            quitting: false,
            status_toast: String::new(),
        };
        app.refresh_sessions();
        app
    }

    fn output_root(&self) -> PathBuf {
        let st = self.shared.lock().unwrap();
        st.config
            .paths
            .output_root
            .clone()
            .unwrap_or_else(AppConfig::default_output_root)
    }

    fn refresh_sessions(&mut self) {
        let out = self.output_root();
        let state = CollectorState::load(&out);
        self.sessions = list_sessions(&out, &state.pinned_sessions);
        let mut st = self.shared.lock().unwrap();
        st.sessions_dirty = false;
    }

    fn save_config(&mut self) {
        let st = self.shared.lock().unwrap();
        match st.config.save(&st.config_path) {
            Ok(()) => {
                self.status_toast = format!("Saved settings to {}", st.config_path.display());
                self.discovered = discover_environment(&st.config);
            }
            Err(e) => {
                self.status_toast = format!("Failed to save config: {}", e);
            }
        }
    }

    fn bundle_session(&mut self, session_id: &str) {
        let out = self.output_root();
        let dest = out.join("exports").join(format!("{}.zip", session_id));
        match create_shareable_zip(
            &out,
            session_id,
            &dest,
            self.zip_include_media,
            self.zip_scrub_usernames,
        ) {
            Ok(p) => {
                self.status_toast = format!("Bundled shareable ZIP: {}", p.display());
                if let Some(parent) = p.parent() {
                    let _ = open::that(parent);
                }
            }
            Err(e) => {
                self.status_toast = format!("ZIP export failed: {}", e);
            }
        }
    }

    fn bundle_latest(&mut self) {
        self.refresh_sessions();
        if let Some(latest) = self.sessions.iter().find(|s| !s.archived).cloned() {
            self.bundle_session(&latest.session_id);
        } else {
            self.status_toast = "No active sessions available to bundle yet.".to_string();
        }
    }

    fn handle_tray_events(&mut self, ctx: &egui::Context) {
        let action = self.tray.as_ref().and_then(|t| t.poll_action());
        if let Some(act) = action {
            match act {
                TrayAction::BundleLatest => self.bundle_latest(),
                TrayAction::CollectNow => {
                    let shared = Arc::clone(&self.shared);
                    std::thread::spawn(move || {
                        let _ = trigger_manual_collection(&shared, true);
                    });
                    self.status_toast = "Collecting snapshot in background...".to_string();
                }
                TrayAction::OpenGui => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::OpenFolder => {
                    let out = self.output_root();
                    let _ = std::fs::create_dir_all(&out);
                    let _ = open::that(&out);
                }
                TrayAction::TogglePause => {
                    let prev = self.paused.load(Ordering::Relaxed);
                    self.paused.store(!prev, Ordering::Relaxed);
                }
                TrayAction::Quit => {
                    self.quitting = true;
                    self.shutdown.store(true, Ordering::Relaxed);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        if let Some(ref tray) = self.tray {
            let status_label = self.shared.lock().unwrap().status.label();
            tray.update_status(&status_label, self.paused.load(Ordering::Relaxed));
        }
    }

    fn ui_sessions_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.zip_scrub_usernames, "Scrub OS username paths in ZIP (Recommended)");
            ui.checkbox(&mut self.zip_include_media, "Include media in ZIP");
            if ui.button("Refresh").clicked() {
                self.refresh_sessions();
            }
        });
        if !self.zip_scrub_usernames {
            ui.colored_label(
                egui::Color32::from_rgb(255, 196, 64),
                "⚠ Warning: Username scrubbing is OFF for ZIP export. Exported logs and paths may expose your local OS username.",
            );
        }
        ui.separator();

        if self.sessions.is_empty() {
            ui.label("No snapshots collected yet. Play Starfield or click 'Collect Now' above.");
            return;
        }

        let out = self.output_root();
        let mut action_pin: Option<(String, bool)> = None;
        let mut action_zip: Option<String> = None;
        let mut action_attach: Option<PathBuf> = None;
        let mut action_delete: Option<(PathBuf, bool)> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for rec in &self.sessions {
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        let badge = if rec.archived { "[ZIP]" } else { "[ACTIVE]" };
                        ui.strong(format!("{} {}", badge, rec.session_id));
                        if rec.pinned {
                            ui.colored_label(egui::Color32::GOLD, "★ Pinned");
                        }
                        if rec.crash_count > 0 {
                            ui.colored_label(
                                egui::Color32::LIGHT_RED,
                                format!("Crashes: {}", rec.crash_count),
                            );
                        }
                        if rec.papyrus_errors > 0 {
                            ui.label(format!("Papyrus err: {}", rec.papyrus_errors));
                        }
                        ui.label(format!("{:.2} MB", rec.bytes as f64 / (1024.0 * 1024.0)));
                    });
                    ui.horizontal(|ui| {
                        if ui
                            .button(if rec.pinned { "Unpin" } else { "Pin" })
                            .clicked()
                        {
                            action_pin = Some((rec.session_id.clone(), !rec.pinned));
                        }
                        if !rec.archived && ui.button("Export .zip").clicked() {
                            action_zip = Some(rec.session_id.clone());
                        }
                        if !rec.archived && ui.button("Attach Media...").clicked() {
                            action_attach = Some(rec.path.clone());
                        }
                        if ui.button("Open").clicked() {
                            let target = if rec.archived {
                                rec.path.parent().unwrap_or(&out)
                            } else {
                                &rec.path
                            };
                            let _ = open::that(target);
                        }
                        if ui.button("Delete").clicked() {
                            action_delete = Some((rec.path.clone(), rec.archived));
                        }
                    });
                });
            }
        });

        if let Some((sid, pin)) = action_pin {
            let mut state = CollectorState::load(&out);
            if pin {
                state.pinned_sessions.insert(sid);
            } else {
                state.pinned_sessions.remove(&sid);
            }
            let _ = state.save(&out);
            self.refresh_sessions();
        }
        if let Some(sid) = action_zip {
            self.bundle_session(&sid);
        }
        if let Some(sdir) = action_attach {
            if let Some(file) = rfd::FileDialog::new()
                .add_filter("Media", &["png", "jpg", "jpeg", "webp", "mp4", "mkv", "webm", "mov"])
                .pick_file()
            {
                match attach_media_file(&sdir, &file) {
                    Ok(p) => self.status_toast = format!("Attached media: {}", p.display()),
                    Err(e) => self.status_toast = format!("Attach failed: {}", e),
                }
                self.refresh_sessions();
            }
        }
        if let Some((path, archived)) = action_delete {
            let res = if archived {
                std::fs::remove_file(&path)
            } else {
                std::fs::remove_dir_all(&path)
            };
            if let Err(e) = res {
                self.status_toast = format!("Delete failed: {}", e);
            } else {
                self.status_toast = "Deleted session.".to_string();
            }
            self.refresh_sessions();
        }
    }

    fn ui_setup_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();

        ui.label(format!(
            "Detected OS / Platform: {} ({})",
            self.discovered.os_name, self.discovered.platform_tag
        ));
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.label("Mod Manager:");
            egui::ComboBox::from_id_salt("mm_combo")
                .selected_text(cfg.mod_manager.kind.label())
                .show_ui(ui, |ui| {
                    for kind in [
                        ModManagerKind::Auto,
                        ModManagerKind::Direct,
                        ModManagerKind::Vortex,
                        ModManagerKind::Mo2,
                    ] {
                        if ui
                            .selectable_value(&mut cfg.mod_manager.kind, kind, kind.label())
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
        });

        let path_row = |ui: &mut egui::Ui, label: &str, slot: &mut Option<PathBuf>, fallback: Option<&PathBuf>, pick_file: bool| -> bool {
            let mut local_changed = false;
            ui.horizontal(|ui| {
                ui.label(label);
                let mut text = slot
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let hint = fallback
                    .map(|p| format!("Auto: {}", p.display()))
                    .unwrap_or_else(|| "(auto-detect)".to_string());
                if ui
                    .add(egui::TextEdit::singleline(&mut text).hint_text(hint).desired_width(360.0))
                    .changed()
                {
                    *slot = if text.trim().is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(text.trim()))
                    };
                    local_changed = true;
                }
                if ui.button("Browse...").clicked() {
                    let picked = if pick_file {
                        rfd::FileDialog::new().pick_file()
                    } else {
                        rfd::FileDialog::new().pick_folder()
                    };
                    if let Some(p) = picked {
                        *slot = Some(p);
                        local_changed = true;
                    }
                }
            });
            local_changed
        };

        changed |= path_row(ui, "Game Root:", &mut cfg.paths.game_root, self.discovered.game_root.as_ref(), false);
        changed |= path_row(ui, "My Games / Docs:", &mut cfg.paths.docs_root, self.discovered.docs_root.as_ref(), false);
        changed |= path_row(ui, "Plugins.txt:", &mut cfg.paths.plugins_txt, self.discovered.plugins_txt.as_ref(), true);
        let default_out = AppConfig::default_output_root();
        changed |= path_row(ui, "Snapshots Output:", &mut cfg.paths.output_root, Some(&default_out), false);

        if matches!(cfg.mod_manager.kind, ModManagerKind::Mo2 | ModManagerKind::Auto) {
            changed |= path_row(
                ui,
                "MO2 Instance Dir:",
                &mut cfg.mod_manager.mo2_instance_dir,
                self.discovered.mo2_instance_dir.as_ref(),
                false,
            );
            ui.horizontal(|ui| {
                ui.label("MO2 Profile (optional):");
                let mut prof = cfg.mod_manager.mo2_profile.clone().unwrap_or_default();
                if ui
                    .add(egui::TextEdit::singleline(&mut prof).hint_text("Auto from ModOrganizer.ini"))
                    .changed()
                {
                    cfg.mod_manager.mo2_profile = if prof.trim().is_empty() {
                        None
                    } else {
                        Some(prof.trim().to_string())
                    };
                    changed = true;
                }
            });
        }

        if !cfg!(windows) {
            changed |= path_row(
                ui,
                "Proton / Wine Prefix:",
                &mut cfg.paths.wine_prefix,
                self.discovered.wine_prefix.as_ref(),
                false,
            );
        }

        ui.separator();
        ui.strong("Optional Companion Processes (recorded as running/not running)");
        let mut remove_idx = None;
        for (i, p) in cfg.watcher.watched_processes.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(p);
                if ui.button("Remove").clicked() {
                    remove_idx = Some(i);
                }
            });
        }
        if let Some(i) = remove_idx {
            cfg.watcher.watched_processes.remove(i);
            changed = true;
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_watched_proc)
                    .hint_text("e.g., AISS_Backend"),
            );
            if ui.button("Add Process").clicked() && !self.new_watched_proc.trim().is_empty() {
                cfg.watcher
                    .watched_processes
                    .push(self.new_watched_proc.trim().to_string());
                self.new_watched_proc.clear();
                changed = true;
            }
        });

        ui.separator();
        if ui
            .checkbox(&mut cfg.watcher.start_on_login, "Start automatically on OS login (minimized to tray)")
            .changed()
        {
            match set_autostart(cfg.watcher.start_on_login) {
                Ok(msg) => self.status_toast = msg,
                Err(e) => self.status_toast = e,
            }
            changed = true;
        }

        if changed {
            cfg.first_run_completed = true;
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
    }

    fn ui_media_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();

        changed |= ui
            .checkbox(&mut cfg.media.enabled, "Associate screenshots & clips captured during each session")
            .changed();
        changed |= ui
            .checkbox(
                &mut cfg.media.auto_detect_dirs,
                "Auto-detect Steam, Xbox Game Bar, NVIDIA ShadowPlay, and AMD ReLive folders",
            )
            .changed();
        changed |= ui
            .checkbox(&mut cfg.media.copy_screenshots, "Copy session screenshots into snapshot folder")
            .changed();

        ui.horizontal(|ui| {
            ui.label("Copy videos smaller than (MB):");
            changed |= ui
                .add(egui::DragValue::new(&mut cfg.media.copy_videos_under_mb).range(0..=500))
                .changed();
            ui.label("(larger videos are linked by metadata)");
        });
        ui.horizontal(|ui| {
            ui.label("Post-exit grace window (seconds):");
            changed |= ui
                .add(egui::DragValue::new(&mut cfg.media.post_exit_grace_seconds).range(0..=300))
                .changed();
        });

        ui.separator();
        ui.strong("Optional FFmpeg Clip Slicer (zero install required — only used if enabled)");
        changed |= ui
            .checkbox(
                &mut cfg.media.ffmpeg_slice_enabled,
                "Slice large videos into compact 720p clips when ffmpeg is installed",
            )
            .changed();
        if cfg.media.ffmpeg_slice_enabled {
            ui.horizontal(|ui| {
                ui.label("Target clip size (MB):");
                changed |= ui
                    .add(egui::DragValue::new(&mut cfg.media.ffmpeg_target_mb).range(4..=50))
                    .changed();
            });
        }

        ui.separator();
        ui.strong("Custom Media Watch Folders");
        let mut remove_idx = None;
        for (i, dir) in cfg.media.watch_dirs.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(dir.display().to_string());
                if ui.button("Remove").clicked() {
                    remove_idx = Some(i);
                }
            });
        }
        if let Some(i) = remove_idx {
            cfg.media.watch_dirs.remove(i);
            changed = true;
        }
        if ui.button("Add Capture Folder...").clicked() {
            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                cfg.media.watch_dirs.push(folder);
                changed = true;
            }
        }

        if changed {
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
    }

    fn ui_retention_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();

        ui.strong("Automatic Session Archiving & Cleanup");
        ui.horizontal(|ui| {
            ui.label("Keep latest active (uncompressed) sessions:");
            changed |= ui
                .add(egui::DragValue::new(&mut cfg.retention.max_active_sessions).range(1..=200))
                .changed();
        });
        changed |= ui
            .checkbox(
                &mut cfg.retention.auto_archive_overflow,
                "Auto-archive older sessions to archive/*.zip instead of deleting immediately",
            )
            .changed();

        let mut arch_days = cfg.retention.archive_after_days.unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label("Archive active sessions older than (days, 0 = off):");
            if ui.add(egui::DragValue::new(&mut arch_days).range(0..=365)).changed() {
                cfg.retention.archive_after_days = if arch_days == 0 { None } else { Some(arch_days) };
                changed = true;
            }
        });

        let mut max_total = cfg.retention.max_total_sessions.unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label("Max total sessions kept (active + archived, 0 = unlimited):");
            if ui.add(egui::DragValue::new(&mut max_total).range(0..=1000)).changed() {
                cfg.retention.max_total_sessions = if max_total == 0 { None } else { Some(max_total) };
                changed = true;
            }
        });

        let mut del_days = cfg.retention.delete_after_days.unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label("Auto-delete unpinned sessions older than (days, 0 = never):");
            if ui.add(egui::DragValue::new(&mut del_days).range(0..=3650)).changed() {
                cfg.retention.delete_after_days = if del_days == 0 { None } else { Some(del_days) };
                changed = true;
            }
        });

        let mut max_mb = cfg.retention.max_disk_mb.unwrap_or(0);
        ui.horizontal(|ui| {
            ui.label("Max total disk usage (MB, 0 = unlimited):");
            if ui.add(egui::DragValue::new(&mut max_mb).range(0..=50000)).changed() {
                cfg.retention.max_disk_mb = if max_mb == 0 { None } else { Some(max_mb) };
                changed = true;
            }
        });

        changed |= ui
            .checkbox(
                &mut cfg.retention.gc_orphan_env_snapshots,
                "Garbage-collect orphaned env_snapshots automatically",
            )
            .changed();

        if ui.button("Run Cleanup Now").clicked() {
            let out = self.output_root();
            let state = CollectorState::load(&out);
            let rep = apply_retention(&out, &cfg.retention, &state.pinned_sessions);
            self.status_toast = format!(
                "Cleanup complete: {} archived, {} deleted, {} orphan snapshots removed ({:.2} MB reclaimed).",
                rep.archived_count,
                rep.deleted_count,
                rep.orphan_env_deleted,
                rep.reclaimed_bytes as f64 / (1024.0 * 1024.0)
            );
            self.refresh_sessions();
        }

        ui.separator();
        ui.strong("Privacy & Export Defaults");
        changed |= ui
            .checkbox(
                &mut cfg.privacy.scrub_usernames,
                "Scrub local OS username paths (<USER>) in all saved sessions (Recommended)",
            )
            .changed();
        if !cfg.privacy.scrub_usernames {
            ui.colored_label(
                egui::Color32::from_rgb(255, 196, 64),
                "⚠ Warning: Username scrubbing is disabled. Saved logs, manifests, and paths may expose your local OS account name if shared publicly.",
            );
        }
        changed |= ui
            .checkbox(
                &mut cfg.export.auto_zip_on_exit,
                "Automatically create a shareable .zip in exports/ on every game exit",
            )
            .changed();

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_redact_term)
                    .hint_text("Extra custom text to redact..."),
            );
            if ui.button("Add Redact Term").clicked() && !self.new_redact_term.trim().is_empty() {
                cfg.privacy
                    .extra_redact_terms
                    .push(self.new_redact_term.trim().to_string());
                self.new_redact_term.clear();
                changed = true;
            }
        });

        if changed {
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
    }
}

impl eframe::App for SnapshotApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray_events(ctx);

        // Hide to tray instead of exiting when user clicks window X
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        if self.shared.lock().unwrap().sessions_dirty {
            self.refresh_sessions();
        }

        // Keep polling tray events gently even while idle
        ctx.request_repaint_after(Duration::from_millis(250));

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Starfield Session Snapshot");
                ui.separator();
                let status_label = self.shared.lock().unwrap().status.label();
                ui.label(status_label);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Bundle Latest (.zip)").clicked() {
                        self.bundle_latest();
                    }
                    if ui.button("Collect Now").clicked() {
                        let shared = Arc::clone(&self.shared);
                        std::thread::spawn(move || {
                            let _ = trigger_manual_collection(&shared, true);
                        });
                        self.status_toast = "Collecting snapshot...".to_string();
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Sessions, "Sessions");
                ui.selectable_value(&mut self.tab, Tab::Setup, "Setup & Paths");
                ui.selectable_value(&mut self.tab, Tab::Media, "Media Helper");
                ui.selectable_value(&mut self.tab, Tab::Retention, "Storage & Privacy");
            });
        });

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            let last_msg = self.shared.lock().unwrap().last_message.clone();
            let display = if !self.status_toast.is_empty() {
                &self.status_toast
            } else {
                &last_msg
            };
            ui.label(display);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            match self.tab {
                Tab::Sessions => self.ui_sessions_tab(ui),
                Tab::Setup => self.ui_setup_tab(ui),
                Tab::Media => self.ui_media_tab(ui),
                Tab::Retention => self.ui_retention_tab(ui),
            }
        });
    }
}
