use crate::autostart::set_autostart;
use crate::tray::{TrayAction, TrayController};
use crate::watcher::{normalize_process_target, trigger_manual_collection, CollectPopupState, SharedWatcherState};

#[cfg(windows)]
fn bring_window_to_front_native() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }

    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    let title: Vec<u16> = OsStr::new("Starfield Session Snapshot")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd != 0 {
            ShowWindow(hwnd, SW_SHOW);
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(not(windows))]
fn bring_window_to_front_native() {}

fn show_and_focus_window(ctx: &egui::Context) {
    bring_window_to_front_native();
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}
use eframe::egui;
use sf_snapshot_core::bundle::{create_shareable_zip_selected, list_session_media_files, SessionMediaItem};
use sf_snapshot_core::collector::CollectorState;
use sf_snapshot_core::config::{AppConfig, ModManagerKind};
use sf_snapshot_core::discovery::{discover_environment, DiscoveredEnvironment};
use sf_snapshot_core::media::attach_media_file;
use sf_snapshot_core::retention::{apply_retention, list_sessions, SessionRecord};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
struct BundlePickerState {
    session_id: String,
    media_items: Vec<(SessionMediaItem, bool)>, // (item, selected — unchecked by default for safety!)
    scrub_usernames: bool,
}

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
        tray: Option<TrayController>,
    tab: Tab,
    discovered: DiscoveredEnvironment,
    sessions: Vec<SessionRecord>,
    zip_include_media: bool,
    zip_scrub_usernames: bool,
    new_watched_proc: String,
    new_redact_term: String,
    status_toast: String,
    bundle_picker: Option<BundlePickerState>,
}

impl SnapshotApp {
    pub fn new(
        egui_ctx: egui::Context,
        shared: Arc<Mutex<SharedWatcherState>>,
        paused: Arc<AtomicBool>,
        shutdown: Arc<AtomicBool>,
            tray: Option<TrayController>,
    ) -> Self {
        if let Some(ref tc) = tray {
            let ids = tc.ids.clone();
            let shared_bg = Arc::clone(&shared);
            let paused_bg = Arc::clone(&paused);
            let shutdown_bg = Arc::clone(&shutdown);
            let ctx_bg = egui_ctx.clone();

            // Dedicated blocking menu-event thread: works even when window is hidden on Windows!
            std::thread::spawn(move || {
                let rx = TrayController::menu_receiver();
                while let Ok(ev) = rx.recv() {
                    if let Some(act) = ids.map_menu_event(&ev.id) {
                        match act {
                            TrayAction::Quit => {
                                shutdown_bg.store(true, Ordering::Relaxed);
                                ctx_bg.send_viewport_cmd(egui::ViewportCommand::Close);
                                ctx_bg.request_repaint();
                                // Guarantee immediate exit even if hidden window event loop is asleep
                                std::thread::sleep(Duration::from_millis(120));
                                std::process::exit(0);
                            }
                            TrayAction::OpenGui => {
                                show_and_focus_window(&ctx_bg);
                            }
                            TrayAction::OpenFolder => {
                                let out = {
                                    let st = shared_bg.lock().unwrap();
                                    st.config
                                        .paths
                                        .output_root
                                        .clone()
                                        .unwrap_or_else(AppConfig::default_output_root)
                                };
                                let _ = std::fs::create_dir_all(&out);
                                let _ = open::that(&out);
                            }
                            TrayAction::TogglePause => {
                                let prev = paused_bg.load(Ordering::Relaxed);
                                let next = !prev;
                                paused_bg.store(next, Ordering::Relaxed);
                                ctx_bg.request_repaint();
                            }
                            TrayAction::CollectNow => {
                                let show_pop = shared_bg.lock().unwrap().config.watcher.show_collect_popup;
                                if show_pop {
                                    shared_bg.lock().unwrap().collect_popup = CollectPopupState::Running;
                                    show_and_focus_window(&ctx_bg);
                                }
                                let s = Arc::clone(&shared_bg);
                                let c = ctx_bg.clone();
                                std::thread::spawn(move || {
                                    let _ = trigger_manual_collection(&s, true);
                                    c.request_repaint();
                                });
                            }
                            TrayAction::BundleLatest => {
                                shared_bg.lock().unwrap().pending_bundle_latest = true;
                                show_and_focus_window(&ctx_bg);
                            }
                        }
                    }
                }
            });

            // Double-click on tray icon restores the window even while hidden
            let ctx_icon = egui_ctx.clone();
            std::thread::spawn(move || {
                let rx = TrayController::icon_receiver();
                while let Ok(ev) = rx.recv() {
                    if matches!(ev, tray_icon::TrayIconEvent::DoubleClick { .. }) {
                        show_and_focus_window(&ctx_icon);
                    }
                }
            });
        }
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
            tray,
            tab: Tab::Sessions,
            discovered,
            sessions: Vec::new(),
            zip_include_media,
            zip_scrub_usernames,
            new_watched_proc: String::new(),
            new_redact_term: String::new(),
            status_toast: String::new(),
            bundle_picker: None,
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
        let media = list_session_media_files(&out, session_id);
        let media_items: Vec<(SessionMediaItem, bool)> = media
            .into_iter()
            .map(|m| (m, false)) // unchecked by default so nothing sensitive is ever bundled accidentally
            .collect();
        self.bundle_picker = Some(BundlePickerState {
            session_id: session_id.to_string(),
            media_items,
            scrub_usernames: self.zip_scrub_usernames,
        });
    }

    fn execute_bundle_export(&mut self, picker: &BundlePickerState) {
        let out = self.output_root();
        let dest = out.join("exports").join(format!("{}.zip", picker.session_id));
        let selected: std::collections::BTreeSet<String> = picker
            .media_items
            .iter()
            .filter(|(_, checked)| *checked)
            .map(|(item, _)| item.relative_path.clone())
            .collect();
        match create_shareable_zip_selected(
            &out,
            &picker.session_id,
            &dest,
            Some(&selected),
            false,
            picker.scrub_usernames,
        ) {
            Ok(p) => {
                self.status_toast = format!(
                    "Bundled {} ({} media file(s) included)",
                    p.display(),
                    selected.len()
                );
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

    fn handle_tray_events(&mut self, _ctx: &egui::Context) {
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
                    .hint_text("Process name or Browse for .exe (e.g., CompanionApp.exe)")
                    .desired_width(340.0),
            );
            if ui.button("Browse...").clicked() {
                let picked = if cfg!(windows) {
                    rfd::FileDialog::new()
                        .add_filter("Executables", &["exe"])
                        .pick_file()
                } else {
                    rfd::FileDialog::new().pick_file()
                };
                if let Some(path) = picked {
                    let norm = normalize_process_target(&path.to_string_lossy());
                    if !norm.is_empty()
                        && !cfg
                            .watcher
                            .watched_processes
                            .iter()
                            .any(|x| x.eq_ignore_ascii_case(&norm))
                    {
                        cfg.watcher.watched_processes.push(norm);
                        changed = true;
                    }
                }
            }
            if ui.button("Add Process").clicked() {
                let norm = normalize_process_target(&self.new_watched_proc);
                if !norm.is_empty()
                    && !cfg
                        .watcher
                        .watched_processes
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(&norm))
                {
                    cfg.watcher.watched_processes.push(norm);
                    self.new_watched_proc.clear();
                    changed = true;
                }
            }
        });

        ui.separator();
        changed |= ui
            .checkbox(
                &mut cfg.watcher.show_collect_popup,
                "Show progress & completion popup on manual 'Collect Snapshot Now'",
            )
            .changed();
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
                "Auto-detect Steam, ShareX, Xbox Game Bar, NVIDIA ShadowPlay, and AMD ReLive folders",
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut cfg.media.scan_subfolders,
                "Scan nested subfolders (supports ShareX YYYY-MM, OBS date folders, etc.)",
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut cfg.media.filter_shared_folders_by_game_name,
                "Only auto-collect files containing 'Starfield' in shared capture folders (Recommended — prevents capturing unrelated desktop screenshots)",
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

        ui.horizontal(|ui| {
            ui.label("Archive active sessions older than (days, 0 = off):");
            changed |= ui
                .add(egui::DragValue::new(&mut cfg.retention.archive_after_days).range(0..=365))
                .changed();
        });

        ui.horizontal(|ui| {
            ui.label("Max total sessions kept (active + archived, 0 = unlimited):");
            changed |= ui
                .add(egui::DragValue::new(&mut cfg.retention.max_total_sessions).range(0..=1000))
                .changed();
        });

        ui.horizontal(|ui| {
            ui.label("Auto-delete unpinned sessions older than (days, 0 = never):");
            changed |= ui
                .add(egui::DragValue::new(&mut cfg.retention.delete_after_days).range(0..=3650))
                .changed();
        });

        ui.horizontal(|ui| {
            ui.label("Max total disk usage (MB, 0 = unlimited):");
            changed |= ui
                .add(egui::DragValue::new(&mut cfg.retention.max_disk_mb).range(0..=50000))
                .changed();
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
                "Scrub local OS username paths (<USER>) in local saved snapshots",
            )
            .changed();
        if !cfg.privacy.scrub_usernames {
            ui.colored_label(
                egui::Color32::from_rgb(255, 196, 64),
                "⚠ Local snapshots keep your OS username in file paths. Exported .zip bundles use a separate privacy setting (scrubbing ON by default) on the Sessions tab.",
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
        if ctx.input(|i| i.viewport().close_requested()) && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        if self.shared.lock().unwrap().sessions_dirty {
            self.refresh_sessions();
        }
        let want_bundle = {
            let mut st = self.shared.lock().unwrap();
            let v = st.pending_bundle_latest;
            st.pending_bundle_latest = false;
            v
        };
        if want_bundle {
            self.bundle_latest();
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

        let popup_state = self.shared.lock().unwrap().collect_popup.clone();
        if !matches!(popup_state, CollectPopupState::Hidden) {
            let mut close_popup = false;
            let mut bundle_sid: Option<String> = None;
            let mut open_dir: Option<PathBuf> = None;
            let mut toggle_dont_show = false;

            let title = match &popup_state {
                CollectPopupState::Running => "Collecting Snapshot...",
                CollectPopupState::Finished { headline, .. } => headline.as_str(),
                CollectPopupState::Hidden => "",
            };

            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    match &popup_state {
                        CollectPopupState::Running => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Waiting for log handles to settle and building snapshot...");
                            });
                        }
                        CollectPopupState::Finished {
                            ok,
                            skipped,
                            details,
                            session_id,
                            session_dir,
                            ..
                        } => {
                            let color = if !*ok {
                                egui::Color32::LIGHT_RED
                            } else if *skipped {
                                egui::Color32::from_rgb(255, 196, 64)
                            } else {
                                egui::Color32::from_rgb(100, 220, 120)
                            };
                            ui.colored_label(color, details);
                            ui.add_space(8.0);

                            let mut dont_show = !self.shared.lock().unwrap().config.watcher.show_collect_popup;
                            if ui.checkbox(&mut dont_show, "Don't show this popup again").changed() {
                                toggle_dont_show = true;
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if let Some(ref sdir) = session_dir {
                                    if ui.button("Open Session Folder").clicked() {
                                        open_dir = Some(sdir.clone());
                                    }
                                }
                                if let Some(ref sid) = session_id {
                                    if ui.button("Bundle .zip").clicked() {
                                        bundle_sid = Some(sid.clone());
                                    }
                                }
                                if ui.button("Close").clicked() {
                                    close_popup = true;
                                }
                            });
                        }
                        CollectPopupState::Hidden => {}
                    }
                });

            if toggle_dont_show {
                {
                    let mut st = self.shared.lock().unwrap();
                    st.config.watcher.show_collect_popup = !st.config.watcher.show_collect_popup;
                }
                self.save_config();
            }
            if let Some(dir) = open_dir {
                let _ = open::that(&dir);
            }
            if let Some(sid) = bundle_sid {
                self.bundle_session(&sid);
            }
            if close_popup {
                self.shared.lock().unwrap().collect_popup = CollectPopupState::Hidden;
            }
        }
 
        if let Some(mut picker) = self.bundle_picker.take() {
            let mut do_export = false;
            let mut keep_open = true;

            egui::Window::new(format!("Export Shareable Bundle - {}", picker.session_id))
                .collapsible(false)
                .resizable(true)
                .default_width(500.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.checkbox(
                        &mut picker.scrub_usernames,
                        "Scrub OS username paths (<USER>) in exported ZIP (Recommended)",
                    );
                    if !picker.scrub_usernames {
                        ui.colored_label(
                            egui::Color32::from_rgb(255, 196, 64),
                            "⚠ Warning: Exported logs and paths may expose your local OS username.",
                        );
                    }
                    ui.separator();

                    if picker.media_items.is_empty() {
                        ui.label("No media files attached to this session (logs & environment snapshot only).");
                    } else {
                        ui.strong("Select media files to include (unchecked by default for privacy):");
                        ui.horizontal(|ui| {
                            if ui.button("Select All").clicked() {
                                for (_, checked) in &mut picker.media_items {
                                    *checked = true;
                                }
                            }
                            if ui.button("Select None").clicked() {
                                for (_, checked) in &mut picker.media_items {
                                    *checked = false;
                                }
                            }
                        });
                        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                            for (item, checked) in &mut picker.media_items {
                                ui.horizontal(|ui| {
                                    ui.checkbox(
                                        checked,
                                        format!(
                                            "{} ({:.2} MB)",
                                            item.relative_path,
                                            item.bytes as f64 / (1024.0 * 1024.0)
                                        ),
                                    );
                                    if ui.button("Preview").clicked() {
                                        let _ = open::that(&item.full_path);
                                    }
                                });
                            }
                        });
                    }

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Create Shareable .zip").clicked() {
                            do_export = true;
                            keep_open = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep_open = false;
                        }
                    });
                });

            if do_export {
                self.execute_bundle_export(&picker);
            }
            if keep_open {
                self.bundle_picker = Some(picker);
            }
        }
    }
}
