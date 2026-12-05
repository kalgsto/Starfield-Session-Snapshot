use crate::autostart::set_autostart;
use crate::tray::{TrayAction, TrayController};
use crate::watcher::{
    normalize_process_target, trigger_manual_collection, CollectPopupState, SharedWatcherState,
    WatcherStatus,
};
use eframe::egui;
use sf_snapshot_core::bundle::{
    create_shareable_zip_selected, list_session_media_files, SessionMediaItem,
};
use sf_snapshot_core::collector::CollectorState;
use sf_snapshot_core::config::{AppConfig, ModManagerKind};
use sf_snapshot_core::discovery::{discover_environment, DiscoveredEnvironment};
use sf_snapshot_core::media::attach_media_file;
use sf_snapshot_core::retention::{apply_retention, list_sessions, SessionRecord};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Starfield-inspired perceptual dark palette derived from the compass-star icon
const BG_CANVAS: egui::Color32 = egui::Color32::from_rgb(15, 22, 36);
const BG_PANEL: egui::Color32 = egui::Color32::from_rgb(19, 28, 46);
const BG_SURFACE: egui::Color32 = egui::Color32::from_rgb(26, 38, 60);
const BG_INPUT: egui::Color32 = egui::Color32::from_rgb(12, 18, 30);
const BG_HOVER: egui::Color32 = egui::Color32::from_rgb(35, 51, 80);
const BG_ACTIVE: egui::Color32 = egui::Color32::from_rgb(44, 66, 102);

const BORDER_SUBTLE: egui::Color32 = egui::Color32::from_rgb(44, 62, 94);
const BORDER_STRONG: egui::Color32 = egui::Color32::from_rgb(68, 98, 145);

const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(234, 240, 249);
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(156, 174, 200);

const ACCENT_CYAN: egui::Color32 = egui::Color32::from_rgb(92, 200, 255);
const ACCENT_CYAN_BG: egui::Color32 = egui::Color32::from_rgb(28, 96, 142);
const ACCENT_GOLD: egui::Color32 = egui::Color32::from_rgb(245, 194, 66);
const ACCENT_AMBER: egui::Color32 = egui::Color32::from_rgb(255, 198, 72);
const ACCENT_GREEN: egui::Color32 = egui::Color32::from_rgb(96, 224, 138);
const ACCENT_RED: egui::Color32 = egui::Color32::from_rgb(255, 118, 118);
const DANGER_BG: egui::Color32 = egui::Color32::from_rgb(128, 36, 44);
const DANGER_BORDER: egui::Color32 = egui::Color32::from_rgb(214, 84, 92);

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

fn apply_starfield_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();

    // Instrument-grade spacing & 350ms tooltip warm-up delay
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.window_margin = egui::Margin::same(14);
    style.spacing.indent = 16.0;
    style.spacing.interact_size.y = 26.0;
    style.interaction.tooltip_delay = 0.35;

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_PANEL;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = BG_SURFACE;
    visuals.code_bg_color = BG_INPUT;

    visuals.window_corner_radius = egui::CornerRadius::same(8);
    visuals.window_stroke = egui::Stroke::new(1.0, BORDER_STRONG);
    visuals.menu_corner_radius = egui::CornerRadius::same(6);

    visuals.selection.bg_fill = ACCENT_CYAN_BG;
    visuals.selection.stroke = egui::Stroke::new(1.5, ACCENT_CYAN);

    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, TEXT_MUTED);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT_CYAN);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.5, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.active.bg_fill = BG_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BG_ACTIVE;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5, ACCENT_CYAN);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.5, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

    visuals.widgets.open.bg_fill = BG_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_HOVER;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0, ACCENT_CYAN);
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(6);

    style.visuals = visuals;
    ctx.set_style(style);
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).strong().color(TEXT_PRIMARY))
            .fill(ACCENT_CYAN_BG)
            .stroke(egui::Stroke::new(1.0, ACCENT_CYAN)),
    )
}

fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(TEXT_PRIMARY))
            .fill(DANGER_BG)
            .stroke(egui::Stroke::new(1.0, DANGER_BORDER)),
    )
}

fn subtle_danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).color(ACCENT_RED))
            .fill(BG_SURFACE)
            .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE)),
    )
}

fn render_modal_scrim(ctx: &egui::Context, id: &str) {
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(150));
        });
}

#[derive(Debug, Clone)]
struct BundlePickerState {
    session_id: String,
    media_items: Vec<(SessionMediaItem, bool)>, // (item, selected - unchecked by default for safety!)
    scrub_usernames: bool,
}

#[derive(Debug, Clone)]
struct DeleteConfirmState {
    session_id: String,
    path: PathBuf,
    archived: bool,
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
    session_filter: String,
    zip_scrub_usernames: bool,
    new_watched_proc: String,
    new_redact_term: String,
    status_toast: String,
    bundle_picker: Option<BundlePickerState>,
    delete_confirm: Option<DeleteConfirmState>,
}

impl SnapshotApp {
    pub fn new(
        egui_ctx: egui::Context,
        shared: Arc<Mutex<SharedWatcherState>>,
        paused: Arc<AtomicBool>,
        shutdown: Arc<AtomicBool>,
        tray: Option<TrayController>,
    ) -> Self {
        apply_starfield_theme(&egui_ctx);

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
                                let already_collecting = matches!(
                                    shared_bg.lock().unwrap().status,
                                    WatcherStatus::Collecting
                                );
                                if !already_collecting {
                                    let show_pop =
                                        shared_bg.lock().unwrap().config.watcher.show_collect_popup;
                                    if show_pop {
                                        shared_bg.lock().unwrap().collect_popup =
                                            CollectPopupState::Running;
                                        show_and_focus_window(&ctx_bg);
                                    }
                                    let s = Arc::clone(&shared_bg);
                                    let c = ctx_bg.clone();
                                    std::thread::spawn(move || {
                                        let _ = trigger_manual_collection(&s, true);
                                        c.request_repaint();
                                    });
                                }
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
        let zip_scrub_usernames = cfg.export.zip_scrub_usernames_default;
        let mut app = Self {
            shared,
            paused,
            tray,
            tab: Tab::Sessions,
            discovered,
            sessions: Vec::new(),
            session_filter: String::new(),
            zip_scrub_usernames,
            new_watched_proc: String::new(),
            new_redact_term: String::new(),
            status_toast: String::new(),
            bundle_picker: None,
            delete_confirm: None,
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

    fn is_collecting(&self) -> bool {
        matches!(self.shared.lock().unwrap().status, WatcherStatus::Collecting)
    }

    fn has_active_sessions(&self) -> bool {
        self.sessions.iter().any(|s| !s.archived)
    }

    fn trigger_collect_from_gui(&mut self, ctx: &egui::Context) {
        if self.is_collecting() {
            return;
        }
        {
            let mut st = self.shared.lock().unwrap();
            if st.config.watcher.show_collect_popup {
                st.collect_popup = CollectPopupState::Running;
            }
        }
        let shared = Arc::clone(&self.shared);
        let ctx_clone = ctx.clone();
        std::thread::spawn(move || {
            let _ = trigger_manual_collection(&shared, true);
            ctx_clone.request_repaint();
        });
        self.status_toast = "Collecting snapshot...".to_string();
    }

    fn open_snapshots_folder(&mut self) {
        let out = self.output_root();
        let _ = std::fs::create_dir_all(&out);
        match open::that(&out) {
            Ok(()) => self.status_toast = format!("Opened {}", out.display()),
            Err(e) => self.status_toast = format!("Could not open folder: {}", e),
        }
    }

    fn toggle_pause(&mut self) {
        let prev = self.paused.load(Ordering::Relaxed);
        let next = !prev;
        self.paused.store(next, Ordering::Relaxed);
        self.status_toast = if next {
            "Watcher paused. Automatic capture on Starfield exit is suspended.".to_string()
        } else {
            "Watcher resumed. Watching for Starfield.".to_string()
        };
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

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        let modal_open = self.delete_confirm.is_some()
            || self.bundle_picker.is_some()
            || !matches!(
                self.shared.lock().unwrap().collect_popup,
                CollectPopupState::Hidden
            );

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.delete_confirm.is_some() {
                self.delete_confirm = None;
                return;
            }
            if self.bundle_picker.is_some() {
                self.bundle_picker = None;
                return;
            }
            let mut st = self.shared.lock().unwrap();
            if matches!(st.collect_popup, CollectPopupState::Finished { .. }) {
                st.collect_popup = CollectPopupState::Hidden;
                return;
            }
        }

        if modal_open || ctx.wants_keyboard_input() {
            return;
        }

        let (ctrl_1, ctrl_2, ctrl_3, ctrl_4, refresh, collect, bundle, open_dir, pause) =
            ctx.input(|i| {
                let cmd = i.modifiers.command;
                let shift = i.modifiers.shift;
                (
                    cmd && i.key_pressed(egui::Key::Num1),
                    cmd && i.key_pressed(egui::Key::Num2),
                    cmd && i.key_pressed(egui::Key::Num3),
                    cmd && i.key_pressed(egui::Key::Num4),
                    i.key_pressed(egui::Key::F5) || (cmd && i.key_pressed(egui::Key::R)),
                    cmd && shift && i.key_pressed(egui::Key::C),
                    cmd && i.key_pressed(egui::Key::E),
                    cmd && i.key_pressed(egui::Key::O),
                    cmd && i.key_pressed(egui::Key::P),
                )
            });

        if ctrl_1 {
            self.tab = Tab::Sessions;
        } else if ctrl_2 {
            self.tab = Tab::Setup;
        } else if ctrl_3 {
            self.tab = Tab::Media;
        } else if ctrl_4 {
            self.tab = Tab::Retention;
        } else if refresh {
            self.refresh_sessions();
            self.status_toast = format!("Refreshed {} session(s).", self.sessions.len());
        } else if collect {
            self.trigger_collect_from_gui(ctx);
        } else if bundle && self.has_active_sessions() {
            self.bundle_latest();
        } else if open_dir {
            self.open_snapshots_folder();
        } else if pause {
            self.toggle_pause();
        }
    }

    fn ui_sessions_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal_wrapped(|ui| {
            let scrub_resp = ui
                .checkbox(
                    &mut self.zip_scrub_usernames,
                    "Scrub OS username paths in ZIP (Recommended)",
                )
                .on_hover_text(
                    "Default privacy setting when exporting a shareable .zip bundle. Replaces your local OS username in file paths with <USER>.",
                );
            if scrub_resp.changed() {
                {
                    let mut st = self.shared.lock().unwrap();
                    st.config.export.zip_scrub_usernames_default = self.zip_scrub_usernames;
                }
                self.save_config();
            }

            ui.separator();

            ui.add(
                egui::TextEdit::singleline(&mut self.session_filter)
                    .hint_text("Filter sessions...")
                    .desired_width(165.0),
            )
            .on_hover_text("Filter by session ID, 'crash', 'pinned', or 'zip'.");

            if !self.session_filter.is_empty()
                && ui
                    .button("Clear")
                    .on_hover_text("Clear session filter")
                    .clicked()
            {
                self.session_filter.clear();
            }

            if ui
                .button("Refresh")
                .on_hover_text("Rescan the Snapshots Output folder for new or archived sessions (Ctrl+R / F5)")
                .clicked()
            {
                self.refresh_sessions();
                self.status_toast = format!("Refreshed {} session(s).", self.sessions.len());
            }
        });

        if !self.zip_scrub_usernames {
            ui.add_space(4.0);
            ui.colored_label(
                ACCENT_AMBER,
                "Warning: Username scrubbing is OFF for ZIP export. Exported logs and paths may expose your local OS username.",
            );
        }
        ui.separator();

        if self.sessions.is_empty() {
            let out = self.output_root();
            let collecting = self.is_collecting();
            ui.add_space(36.0);
            ui.vertical_centered(|ui| {
                egui::Frame::group(ui.style())
                    .fill(BG_PANEL)
                    .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::same(22))
                    .show(ui, |ui| {
                        ui.set_max_width(480.0);
                        ui.heading("No Session Snapshots Yet");
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(
                                "Snapshots are captured automatically whenever you exit Starfield, or you can capture one manually right now.",
                            )
                            .color(TEXT_MUTED),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!("Output folder: {}", out.display()))
                                .monospace()
                                .small()
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            let collect_btn = ui
                                .add_enabled_ui(!collecting, |ui| {
                                    primary_button(ui, "Collect First Snapshot")
                                })
                                .inner
                                .on_hover_text(
                                    "Capture your current load order, SFSE plugins, and logs now (Ctrl+Shift+C)",
                                )
                                .on_disabled_hover_text("A snapshot collection is already in progress.");
                            if collect_btn.clicked() {
                                self.trigger_collect_from_gui(ctx);
                            }
                            if ui
                                .button("Review Setup & Paths")
                                .on_hover_text("Verify auto-detected Starfield and mod manager paths (Ctrl+2)")
                                .clicked()
                            {
                                self.tab = Tab::Setup;
                            }
                        });
                    });
            });
            return;
        }

        let out = self.output_root();
        let filter_low = self.session_filter.trim().to_ascii_lowercase();
        let mut action_pin: Option<(String, bool)> = None;
        let mut action_zip: Option<String> = None;
        let mut action_attach: Option<PathBuf> = None;
        let mut action_delete: Option<DeleteConfirmState> = None;
        let mut matched_count = 0usize;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for rec in &self.sessions {
                if !filter_low.is_empty() {
                    let id_match = rec.session_id.to_ascii_lowercase().contains(&filter_low);
                    let crash_match = filter_low == "crash" && rec.crash_count > 0;
                    let pin_match = filter_low == "pinned" && rec.pinned;
                    let zip_match = filter_low == "zip" && rec.archived;
                    if !(id_match || crash_match || pin_match || zip_match) {
                        continue;
                    }
                }
                matched_count += 1;

                egui::Frame::group(ui.style())
                    .fill(BG_PANEL)
                    .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let (badge, badge_color) = if rec.archived {
                                ("[ZIP]", TEXT_MUTED)
                            } else {
                                ("[ACTIVE]", ACCENT_CYAN)
                            };
                            ui.label(egui::RichText::new(badge).monospace().strong().color(badge_color))
                                .on_hover_text(if rec.archived {
                                    "Archived compressed session stored in archive/*.zip"
                                } else {
                                    "Active uncompressed session folder ready for inspection or bundling"
                                });

                            ui.label(egui::RichText::new(&rec.session_id).monospace().strong())
                                .on_hover_text(format!("Full path: {}", rec.path.display()));

                            if rec.pinned {
                                ui.label(egui::RichText::new("★ Pinned").strong().color(ACCENT_GOLD))
                                    .on_hover_text("Protected from automatic archiving and retention cleanup");
                            }
                            if rec.crash_count > 0 {
                                ui.label(
                                    egui::RichText::new(format!("Crashes: {}", rec.crash_count))
                                        .monospace()
                                        .strong()
                                        .color(ACCENT_RED),
                                )
                                .on_hover_text("Crash logs captured in this session");
                            }
                            if rec.papyrus_errors > 0 {
                                ui.label(
                                    egui::RichText::new(format!("Papyrus err: {}", rec.papyrus_errors))
                                        .monospace()
                                        .color(ACCENT_AMBER),
                                )
                                .on_hover_text("Deduplicated Papyrus script errors recorded in this session");
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{:.2} MB",
                                        rec.bytes as f64 / (1024.0 * 1024.0)
                                    ))
                                    .monospace()
                                    .color(TEXT_MUTED),
                                )
                                .on_hover_text(format!("{} bytes on disk", rec.bytes));
                            });
                        });

                        ui.add_space(4.0);

                        ui.horizontal_wrapped(|ui| {
                            let pin_label = if rec.pinned { "Unpin" } else { "Pin" };
                            let pin_tip = if rec.pinned {
                                "Allow automatic retention rules to archive or delete this session"
                            } else {
                                "Protect this session from automatic archiving and deletion"
                            };
                            if ui.button(pin_label).on_hover_text(pin_tip).clicked() {
                                action_pin = Some((rec.session_id.clone(), !rec.pinned));
                            }

                            if !rec.archived {
                                if ui
                                    .button("Export .zip")
                                    .on_hover_text(
                                        "Open the privacy-checked export picker to choose media files and create a shareable .zip",
                                    )
                                    .clicked()
                                {
                                    action_zip = Some(rec.session_id.clone());
                                }
                                if ui
                                    .button("Attach Media...")
                                    .on_hover_text(
                                        "Manually copy a screenshot or video clip into this session's media folder",
                                    )
                                    .clicked()
                                {
                                    action_attach = Some(rec.path.clone());
                                }
                            }

                            if ui
                                .button("Open")
                                .on_hover_text(format!(
                                    "Open {} in your OS file manager",
                                    rec.path.display()
                                ))
                                .clicked()
                            {
                                let target = if rec.archived {
                                    rec.path.parent().unwrap_or(&out)
                                } else {
                                    &rec.path
                                };
                                let _ = open::that(target);
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if subtle_danger_button(ui, "Delete")
                                    .on_hover_text("Permanently remove this session from disk (asks for confirmation)")
                                    .clicked()
                                {
                                    action_delete = Some(DeleteConfirmState {
                                        session_id: rec.session_id.clone(),
                                        path: rec.path.clone(),
                                        archived: rec.archived,
                                    });
                                }
                            });
                        });
                    });
                ui.add_space(4.0);
            }

            if matched_count == 0 {
                ui.add_space(16.0);
                ui.label(
                    egui::RichText::new(format!(
                        "No sessions match \"{}\". Clear the filter to view all {} session(s).",
                        self.session_filter.trim(),
                        self.sessions.len()
                    ))
                    .color(TEXT_MUTED),
                );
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
                .add_filter(
                    "Media",
                    &["png", "jpg", "jpeg", "webp", "mp4", "mkv", "webm", "mov"],
                )
                .pick_file()
            {
                match attach_media_file(&sdir, &file) {
                    Ok(p) => self.status_toast = format!("Attached media: {}", p.display()),
                    Err(e) => self.status_toast = format!("Attach failed: {}", e),
                }
                self.refresh_sessions();
            }
        }
        if let Some(confirm) = action_delete {
            self.delete_confirm = Some(confirm);
        }
    }

    fn ui_setup_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();

        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Detected OS / Platform:").color(TEXT_MUTED));
                ui.label(
                    egui::RichText::new(format!(
                        "{} ({})",
                        self.discovered.os_name, self.discovered.platform_tag
                    ))
                    .monospace(),
                );
            });
            ui.add_space(8.0);

            egui::Grid::new("setup_paths_grid")
                .num_columns(4)
                .spacing([10.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Mod Manager:")
                        .on_hover_text(
                            "Choose how Starfield mods are managed, or leave on Auto-Detect to check MO2, Vortex, and Direct installs.",
                        );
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
                    ui.label("");
                    ui.label("");
                    ui.end_row();

                    let path_row = |ui: &mut egui::Ui,
                                    label: &str,
                                    tip: &str,
                                    slot: &mut Option<PathBuf>,
                                    fallback: Option<&PathBuf>,
                                    pick_file: bool|
                     -> bool {
                        let mut row_changed = false;
                        ui.label(label).on_hover_text(tip);
                        let mut text = slot
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let hint = fallback
                            .map(|p| format!("Auto: {}", p.display()))
                            .unwrap_or_else(|| "(auto-detect)".to_string());
                        let full_tip = slot
                            .as_ref()
                            .map(|p| format!("Custom path: {}", p.display()))
                            .or_else(|| fallback.map(|p| format!("Auto-detected: {}", p.display())))
                            .unwrap_or_else(|| tip.to_string());

                        let edit = ui
                            .add(
                                egui::TextEdit::singleline(&mut text)
                                    .hint_text(hint)
                                    .desired_width(370.0),
                            )
                            .on_hover_text(full_tip);
                        if edit.changed() {
                            *slot = if text.trim().is_empty() {
                                None
                            } else {
                                Some(PathBuf::from(text.trim()))
                            };
                            row_changed = true;
                        }

                        if ui
                            .button("Browse...")
                            .on_hover_text(if pick_file {
                                format!("Select a file for {}", label.trim_end_matches(':'))
                            } else {
                                format!("Select a folder for {}", label.trim_end_matches(':'))
                            })
                            .clicked()
                        {
                            let picked = if pick_file {
                                rfd::FileDialog::new().pick_file()
                            } else {
                                rfd::FileDialog::new().pick_folder()
                            };
                            if let Some(p) = picked {
                                *slot = Some(p);
                                row_changed = true;
                            }
                        }

                        if slot.is_some() {
                            if ui
                                .button("×")
                                .on_hover_text("Clear custom override and return to auto-detect")
                                .clicked()
                            {
                                *slot = None;
                                row_changed = true;
                            }
                        } else {
                            ui.label("");
                        }
                        ui.end_row();
                        row_changed
                    };

                    changed |= path_row(
                        ui,
                        "Game Root:",
                        "Folder containing Starfield.exe and the Data directory.",
                        &mut cfg.paths.game_root,
                        self.discovered.game_root.as_ref(),
                        false,
                    );
                    changed |= path_row(
                        ui,
                        "My Games / Docs:",
                        "Folder containing StarfieldCustom.ini, Logs\\Script, and SFSE logs.",
                        &mut cfg.paths.docs_root,
                        self.discovered.docs_root.as_ref(),
                        false,
                    );
                    changed |= path_row(
                        ui,
                        "Plugins.txt:",
                        "Active load order file used by Starfield and Creations.",
                        &mut cfg.paths.plugins_txt,
                        self.discovered.plugins_txt.as_ref(),
                        true,
                    );
                    let default_out = AppConfig::default_output_root();
                    changed |= path_row(
                        ui,
                        "Snapshots Output:",
                        "Destination directory where session folders, env_snapshots, archive/, and exports/ are saved.",
                        &mut cfg.paths.output_root,
                        Some(&default_out),
                        false,
                    );

                    if matches!(
                        cfg.mod_manager.kind,
                        ModManagerKind::Mo2 | ModManagerKind::Auto
                    ) {
                        changed |= path_row(
                            ui,
                            "MO2 Instance Dir:",
                            "Mod Organizer 2 instance root containing ModOrganizer.ini, mods/, and profiles/.",
                            &mut cfg.mod_manager.mo2_instance_dir,
                            self.discovered.mo2_instance_dir.as_ref(),
                            false,
                        );
                        ui.label("MO2 Profile (optional):").on_hover_text(
                            "Leave blank to read the currently selected profile directly from ModOrganizer.ini.",
                        );
                        let mut prof = cfg.mod_manager.mo2_profile.clone().unwrap_or_default();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut prof)
                                    .hint_text("Auto from ModOrganizer.ini")
                                    .desired_width(370.0),
                            )
                            .on_hover_text("Optional override for the MO2 profile name.")
                            .changed()
                        {
                            cfg.mod_manager.mo2_profile = if prof.trim().is_empty() {
                                None
                            } else {
                                Some(prof.trim().to_string())
                            };
                            changed = true;
                        }
                        ui.label("");
                        ui.label("");
                        ui.end_row();
                    }

                    if !cfg!(windows) {
                        changed |= path_row(
                            ui,
                            "Proton / Wine Prefix:",
                            "Steam Proton compatdata or Wine prefix containing Starfield's virtual C: drive.",
                            &mut cfg.paths.wine_prefix,
                            self.discovered.wine_prefix.as_ref(),
                            false,
                        );
                    }
                });

            ui.add_space(6.0);
            ui.separator();
            ui.strong("Optional Companion Processes (recorded as running/not running)")
                .on_hover_text(
                    "External tools (e.g., overlay helpers, audio bridges, or mod backends) whose running status is logged in each session snapshot.",
                );

            let mut remove_idx = None;
            for (i, p) in cfg.watcher.watched_processes.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(p).monospace());
                    if subtle_danger_button(ui, "Remove")
                        .on_hover_text(format!("Stop tracking {}", p))
                        .clicked()
                    {
                        remove_idx = Some(i);
                    }
                });
            }
            if let Some(i) = remove_idx {
                cfg.watcher.watched_processes.remove(i);
                changed = true;
            }

            ui.horizontal(|ui| {
                let proc_edit = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.new_watched_proc)
                            .hint_text("Process name or Browse for .exe (e.g., CompanionApp.exe)")
                            .desired_width(350.0),
                    )
                    .on_hover_text(
                        "Type an executable name or paste a full path (auto-normalized to filename), then press Enter or click Add Process.",
                    );
                let submit_enter =
                    proc_edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                if ui
                    .button("Browse...")
                    .on_hover_text("Pick an executable via File Explorer and add its process name automatically")
                    .clicked()
                {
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

                let can_add = !self.new_watched_proc.trim().is_empty();
                let add_clicked = ui
                    .add_enabled(can_add, egui::Button::new("Add Process"))
                    .on_hover_text("Add this executable to the companion process checklist")
                    .on_disabled_hover_text("Enter a process name or use Browse... first.")
                    .clicked();

                if (add_clicked || submit_enter) && can_add {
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

            ui.add_space(6.0);
            ui.separator();
            changed |= ui
                .checkbox(
                    &mut cfg.watcher.show_collect_popup,
                    "Show progress & completion popup on manual 'Collect Snapshot Now'",
                )
                .on_hover_text(
                    "Display a progress spinner and verified summary modal whenever you trigger a manual snapshot.",
                )
                .changed();

            if ui
                .checkbox(
                    &mut cfg.watcher.start_on_login,
                    "Start automatically on OS login (minimized to tray)",
                )
                .on_hover_text(
                    "Register Starfield Session Snapshot to launch quietly in your system tray when you sign in.",
                )
                .changed()
            {
                match set_autostart(cfg.watcher.start_on_login) {
                    Ok(msg) => self.status_toast = msg,
                    Err(e) => self.status_toast = e,
                }
                changed = true;
            }
        });

        if changed {
            cfg.first_run_completed = true;
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
    }

    fn ui_media_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();

        egui::ScrollArea::vertical().show(ui, |ui| {
            changed |= ui
                .checkbox(
                    &mut cfg.media.enabled,
                    "Associate screenshots & clips captured during each session",
                )
                .on_hover_text(
                    "Match screenshots and video clips created during your play window to each session snapshot.",
                )
                .changed();

            ui.add_enabled_ui(cfg.media.enabled, |ui| {
                changed |= ui
                    .checkbox(
                        &mut cfg.media.auto_detect_dirs,
                        "Auto-detect Steam, ShareX, Xbox Game Bar, NVIDIA ShadowPlay, and AMD ReLive folders",
                    )
                    .on_hover_text(
                        "Automatically scan standard capture folders for media saved while Starfield was running.",
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut cfg.media.scan_subfolders,
                        "Scan nested subfolders (supports ShareX YYYY-MM, OBS date folders, etc.)",
                    )
                    .on_hover_text(
                        "Recursively inspect date-organized subfolders inside capture directories.",
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut cfg.media.filter_shared_folders_by_game_name,
                        "Only auto-collect files containing 'Starfield' in shared capture folders (Recommended)",
                    )
                    .on_hover_text(
                        "Prevents unrelated desktop screenshots (browser, Discord, etc.) in shared folders like ShareX or Pictures\\Screenshots from being swept into a session.",
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut cfg.media.copy_screenshots,
                        "Copy session screenshots into snapshot folder",
                    )
                    .on_hover_text(
                        "Copies matched screenshots into the session's media/ folder so they stay preserved even if you clean up your capture directory.",
                    )
                    .changed();

                ui.add_space(6.0);
                egui::Grid::new("media_numeric_grid")
                    .num_columns(3)
                    .spacing([10.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Copy videos smaller than (MB):").on_hover_text(
                            "Videos under this size are copied into the snapshot; larger videos are linked by file path metadata only.",
                        );
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut cfg.media.copy_videos_under_mb)
                                    .range(0..=500),
                            )
                            .on_hover_text("Drag or type a limit between 0 and 500 MB (0 = metadata link only).")
                            .changed();
                        ui.label(
                            egui::RichText::new("(larger videos are linked by metadata)")
                                .color(TEXT_MUTED),
                        );
                        ui.end_row();

                        ui.label("Post-exit grace window (seconds):").on_hover_text(
                            "Includes clips saved shortly after Starfield exits (useful for ShadowPlay / Game Bar instant-replay dumps).",
                        );
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut cfg.media.post_exit_grace_seconds)
                                    .range(0..=300),
                            )
                            .on_hover_text("Seconds after Starfield closes to still match newly written media (0-300s).")
                            .changed();
                        ui.label(
                            egui::RichText::new("(catches instant-replay saves after exit)")
                                .color(TEXT_MUTED),
                        );
                        ui.end_row();
                    });
            });

            ui.add_space(6.0);
            ui.separator();
            ui.strong("Optional FFmpeg Clip Slicer (zero install required; only used if enabled)");
            changed |= ui
                .checkbox(
                    &mut cfg.media.ffmpeg_slice_enabled,
                    "Slice large videos into compact 720p clips when ffmpeg is installed",
                )
                .on_hover_text(
                    "If ffmpeg is available on PATH, trims and compresses the end of large recordings into Discord-friendly 720p clips.",
                )
                .changed();
            if cfg.media.ffmpeg_slice_enabled {
                egui::Grid::new("ffmpeg_grid")
                    .num_columns(2)
                    .spacing([10.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Target clip size (MB):").on_hover_text(
                            "Approximate target file size for generated 720p troubleshooting clips (e.g., 8 MB for free Discord uploads).",
                        );
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut cfg.media.ffmpeg_target_mb).range(4..=50),
                            )
                            .on_hover_text("Target clip size in megabytes (4-50 MB).")
                            .changed();
                        ui.end_row();
                    });
            }

            ui.add_space(6.0);
            ui.separator();
            ui.strong("Custom Media Watch Folders").on_hover_text(
                "Additional capture folders (e.g., OBS or ShareX custom roots) to scan for session screenshots and clips.",
            );
            let mut remove_idx = None;
            for (i, dir) in cfg.media.watch_dirs.iter().enumerate() {
                ui.horizontal(|ui| {
                    let path_str = dir.display().to_string();
                    ui.label(egui::RichText::new(&path_str).monospace())
                        .on_hover_text(&path_str);
                    if subtle_danger_button(ui, "Remove")
                        .on_hover_text(format!("Stop watching {}", path_str))
                        .clicked()
                    {
                        remove_idx = Some(i);
                    }
                });
            }
            if let Some(i) = remove_idx {
                cfg.media.watch_dirs.remove(i);
                changed = true;
            }
            if ui
                .button("Add Capture Folder...")
                .on_hover_text("Pick an extra folder to scan for Starfield screenshots and clips")
                .clicked()
            {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    if !cfg.media.watch_dirs.contains(&folder) {
                        cfg.media.watch_dirs.push(folder);
                        changed = true;
                    }
                }
            }
        });

        if changed {
            self.shared.lock().unwrap().config = cfg;
            self.save_config();
        }
    }

    fn ui_retention_tab(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut cfg = self.shared.lock().unwrap().config.clone();

        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.strong("Automatic Session Archiving & Cleanup");
            ui.add_space(4.0);

            egui::Grid::new("retention_grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Keep latest active (uncompressed) sessions:").on_hover_text(
                        "Unpinned active sessions beyond this count are archived to archive/*.zip (or deleted if archiving is off).",
                    );
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut cfg.retention.max_active_sessions)
                                .range(1..=200),
                        )
                        .on_hover_text("Maximum uncompressed active sessions to keep (1-200).")
                        .changed();
                    ui.end_row();

                    ui.label("Archive active sessions older than (days, 0 = off):").on_hover_text(
                        "Compress unpinned active sessions older than this many days into archive/*.zip. Set to 0 to disable age-based archiving.",
                    );
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut cfg.retention.archive_after_days)
                                .range(0..=365),
                        )
                        .on_hover_text("0 disables age-based archiving.")
                        .changed();
                    ui.end_row();

                    ui.label("Max total sessions kept (active + archived, 0 = unlimited):")
                        .on_hover_text(
                            "Deletes the oldest unpinned sessions once active + archived count exceeds this cap. 0 = unlimited.",
                        );
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut cfg.retention.max_total_sessions)
                                .range(0..=1000),
                        )
                        .on_hover_text("0 = unlimited total sessions.")
                        .changed();
                    ui.end_row();

                    ui.label("Auto-delete unpinned sessions older than (days, 0 = never):")
                        .on_hover_text(
                            "Permanently removes unpinned sessions older than this many days. Pinned sessions are never auto-deleted.",
                        );
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut cfg.retention.delete_after_days)
                                .range(0..=3650),
                        )
                        .on_hover_text("0 = never auto-delete by age.")
                        .changed();
                    ui.end_row();

                    ui.label("Max total disk usage (MB, 0 = unlimited):").on_hover_text(
                        "Automatically removes the oldest unpinned sessions if total snapshot storage exceeds this cap. 0 = unlimited.",
                    );
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut cfg.retention.max_disk_mb).range(0..=50000),
                        )
                        .on_hover_text("0 = no disk usage cap.")
                        .changed();
                    ui.end_row();
                });

            ui.add_space(6.0);
            changed |= ui
                .checkbox(
                    &mut cfg.retention.auto_archive_overflow,
                    "Auto-archive older sessions to archive/*.zip instead of deleting immediately",
                )
                .on_hover_text(
                    "When active sessions exceed your keep limit, compress them to archive/*.zip rather than deleting them outright.",
                )
                .changed();

            changed |= ui
                .checkbox(
                    &mut cfg.retention.gc_orphan_env_snapshots,
                    "Garbage-collect orphaned env_snapshots automatically",
                )
                .on_hover_text(
                    "Removes deduplicated environment snapshot folders that are no longer referenced by any remaining session.",
                )
                .changed();

            ui.add_space(4.0);
            if ui
                .button("Run Cleanup Now")
                .on_hover_text(
                    "Apply the archiving, retention, and orphan cleanup rules above immediately (pinned sessions stay safe)",
                )
                .clicked()
            {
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

            ui.add_space(6.0);
            ui.separator();
            ui.strong("Privacy & Export Defaults");
            changed |= ui
                .checkbox(
                    &mut cfg.privacy.scrub_usernames,
                    "Scrub local OS username paths (<USER>) in local saved snapshots",
                )
                .on_hover_text(
                    "Replaces your OS username with <USER> inside local session folders on disk. Exported .zip bundles already scrub by default.",
                )
                .changed();
            if !cfg.privacy.scrub_usernames {
                ui.colored_label(
                    ACCENT_AMBER,
                    "Note: Local snapshots keep your OS username in file paths. Exported .zip bundles use a separate privacy setting (scrubbing ON by default) on the Sessions tab.",
                );
            }
            changed |= ui
                .checkbox(
                    &mut cfg.export.auto_zip_on_exit,
                    "Automatically create a shareable .zip in exports/ on every game exit",
                )
                .on_hover_text(
                    "Creates a logs-and-environment-only .zip (no unreviewed media) in exports/ automatically whenever Starfield exits.",
                )
                .changed();

            ui.add_space(6.0);
            ui.label(egui::RichText::new("Extra Custom Redaction Terms").strong())
                .on_hover_text(
                    "Any literal string listed below is replaced with [REDACTED] across captured logs and exported bundles.",
                );

            let mut remove_term_idx = None;
            for (i, term) in cfg.privacy.extra_redact_terms.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(term).monospace());
                    if subtle_danger_button(ui, "Remove")
                        .on_hover_text("Remove this custom redaction term")
                        .clicked()
                    {
                        remove_term_idx = Some(i);
                    }
                });
            }
            if let Some(i) = remove_term_idx {
                cfg.privacy.extra_redact_terms.remove(i);
                changed = true;
            }

            ui.horizontal(|ui| {
                let term_edit = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.new_redact_term)
                            .hint_text("Extra custom text to redact...")
                            .desired_width(280.0),
                    )
                    .on_hover_text(
                        "Enter a custom name, machine hostname, or token to scrub from snapshots, then press Enter or click Add Redact Term.",
                    );
                let submit_enter =
                    term_edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let can_add = !self.new_redact_term.trim().is_empty();
                let add_clicked = ui
                    .add_enabled(can_add, egui::Button::new("Add Redact Term"))
                    .on_hover_text("Add this string to your custom redaction list")
                    .on_disabled_hover_text("Type a custom term to redact first.")
                    .clicked();

                if (add_clicked || submit_enter) && can_add {
                    let term = self.new_redact_term.trim().to_string();
                    if !cfg
                        .privacy
                        .extra_redact_terms
                        .iter()
                        .any(|t| t.eq_ignore_ascii_case(&term))
                    {
                        cfg.privacy.extra_redact_terms.push(term);
                        changed = true;
                    }
                    self.new_redact_term.clear();
                }
            });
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

        self.handle_keyboard_shortcuts(ctx);

        let collecting = self.is_collecting();
        let repaint_ms = if collecting { 100 } else { 500 };
        ctx.request_repaint_after(Duration::from_millis(repaint_ms));

        egui::TopBottomPanel::top("top_bar")
            .frame(
                egui::Frame::side_top_panel(ctx.style().as_ref())
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Starfield Session Snapshot");
                    ui.separator();

                    let status = self.shared.lock().unwrap().status.clone();
                    let (dot_color, status_tip) = match &status {
                        WatcherStatus::Idle => (
                            ACCENT_GREEN,
                            "Background watcher is active and will automatically capture a snapshot when Starfield exits.",
                        ),
                        WatcherStatus::Paused => (
                            ACCENT_AMBER,
                            "Automatic capture on game exit is paused. Click Resume or press Ctrl+P to re-enable.",
                        ),
                        WatcherStatus::GameRunning { .. } => (
                            ACCENT_CYAN,
                            "Starfield is currently running. A snapshot will be captured automatically when you exit.",
                        ),
                        WatcherStatus::Collecting => (
                            ACCENT_CYAN,
                            "Snapshot collection is currently in progress.",
                        ),
                        WatcherStatus::Error(_) => (
                            ACCENT_RED,
                            "The last collection hit an error. Check Setup & Paths or the status bar below.",
                        ),
                    };

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(egui::RichText::new("●").color(dot_color));
                        ui.label(egui::RichText::new(status.label()).color(TEXT_MUTED));
                    })
                    .response
                    .on_hover_text(status_tip);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let has_active = self.has_active_sessions();
                        let bundle_btn = ui
                            .add_enabled(has_active, egui::Button::new("Bundle Latest (.zip)"))
                            .on_hover_text(
                                "Open the privacy-checked export picker for your latest active session (Ctrl+E)",
                            )
                            .on_disabled_hover_text(
                                "No active sessions yet. Play Starfield or click Collect Now first.",
                            );
                        if bundle_btn.clicked() {
                            self.bundle_latest();
                        }

                        let collect_label = if collecting {
                            "Collecting..."
                        } else {
                            "Collect Now"
                        };
                        let collect_btn = ui
                            .add_enabled_ui(!collecting, |ui| primary_button(ui, collect_label))
                            .inner
                            .on_hover_text(
                                "Capture a troubleshooting snapshot right now without waiting for Starfield to exit (Ctrl+Shift+C)",
                            )
                            .on_disabled_hover_text("A snapshot collection is already in progress.");
                        if collect_btn.clicked() {
                            self.trigger_collect_from_gui(ctx);
                        }

                        let is_paused = self.paused.load(Ordering::Relaxed);
                        let pause_label = if is_paused { "Resume" } else { "Pause" };
                        if ui
                            .button(pause_label)
                            .on_hover_text(if is_paused {
                                "Resume automatic exit watching for Starfield (Ctrl+P)"
                            } else {
                                "Temporarily pause automatic capture on Starfield exit (Ctrl+P)"
                            })
                            .clicked()
                        {
                            self.toggle_pause();
                        }

                        let out_dir = self.output_root();
                        if ui
                            .button("Open Folder")
                            .on_hover_text(format!(
                                "Open Snapshots Output folder in file manager (Ctrl+O)\n{}",
                                out_dir.display()
                            ))
                            .clicked()
                        {
                            self.open_snapshots_folder();
                        }
                    });
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Sessions, "Sessions")
                        .on_hover_text("Browse, pin, attach media to, or bundle captured sessions (Ctrl+1)");
                    ui.selectable_value(&mut self.tab, Tab::Setup, "Setup & Paths")
                        .on_hover_text("Configure game folders, mod manager, companion processes, and autostart (Ctrl+2)");
                    ui.selectable_value(&mut self.tab, Tab::Media, "Media Helper")
                        .on_hover_text("Configure screenshot/clip matching, privacy filtering, and FFmpeg slicing (Ctrl+3)");
                    ui.selectable_value(&mut self.tab, Tab::Retention, "Storage & Privacy")
                        .on_hover_text("Configure auto-archiving, cleanup limits, username scrubbing, and custom redaction (Ctrl+4)");
                });
            });

        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::side_top_panel(ctx.style().as_ref())
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ctx, |ui| {
                let last_msg = self.shared.lock().unwrap().last_message.clone();
                let display = if !self.status_toast.is_empty() {
                    &self.status_toast
                } else {
                    &last_msg
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(display).small().color(TEXT_MUTED))
                        .on_hover_text(display);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                .monospace()
                                .small()
                                .color(TEXT_MUTED),
                        )
                        .on_hover_text("Shortcuts: Ctrl+1..4 Tabs | Ctrl+Shift+C Collect | Ctrl+E Bundle | Ctrl+O Folder | Ctrl+P Pause | Ctrl+R Refresh");
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(ctx.style().as_ref())
                    .fill(BG_CANVAS)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| match self.tab {
                Tab::Sessions => self.ui_sessions_tab(ui, ctx),
                Tab::Setup => self.ui_setup_tab(ui),
                Tab::Media => self.ui_media_tab(ui),
                Tab::Retention => self.ui_retention_tab(ui),
            });

        // 1. Collect Progress & Verified Completion Modal
        let popup_state = self.shared.lock().unwrap().collect_popup.clone();
        if !matches!(popup_state, CollectPopupState::Hidden) {
            render_modal_scrim(ctx, "collect_scrim");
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
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| match &popup_state {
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
                            ACCENT_RED
                        } else if *skipped {
                            ACCENT_AMBER
                        } else {
                            ACCENT_GREEN
                        };
                        ui.label(egui::RichText::new(details).monospace().color(color));
                        ui.add_space(10.0);

                        let mut dont_show =
                            !self.shared.lock().unwrap().config.watcher.show_collect_popup;
                        if ui
                            .checkbox(&mut dont_show, "Don't show this popup again")
                            .on_hover_text(
                                "You can re-enable this popup anytime in Setup & Paths.",
                            )
                            .changed()
                        {
                            toggle_dont_show = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if let Some(ref sdir) = session_dir {
                                if ui
                                    .button("Open Session Folder")
                                    .on_hover_text(format!("Open {}", sdir.display()))
                                    .clicked()
                                {
                                    open_dir = Some(sdir.clone());
                                }
                            }
                            if let Some(ref sid) = session_id {
                                if primary_button(ui, "Bundle .zip")
                                    .on_hover_text("Open the privacy-checked export picker for this session")
                                    .clicked()
                                {
                                    bundle_sid = Some(sid.clone());
                                    close_popup = true;
                                }
                            }
                            if ui
                                .button("Close")
                                .on_hover_text("Dismiss this summary (Esc)")
                                .clicked()
                            {
                                close_popup = true;
                            }
                        });
                    }
                    CollectPopupState::Hidden => {}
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

        // 2. Privacy-Checked Export Shareable Bundle Modal
        if let Some(mut picker) = self.bundle_picker.take() {
            render_modal_scrim(ctx, "bundle_scrim");
            let mut do_export = false;
            let mut keep_open = true;

            egui::Window::new(format!("Export Shareable Bundle - {}", picker.session_id))
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(true)
                .default_width(520.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.checkbox(
                        &mut picker.scrub_usernames,
                        "Scrub OS username paths (<USER>) in exported ZIP (Recommended)",
                    )
                    .on_hover_text(
                        "Replaces your local OS account name with <USER> inside exported logs and manifests.",
                    );
                    if !picker.scrub_usernames {
                        ui.colored_label(
                            ACCENT_AMBER,
                            "Warning: Exported logs and paths may expose your local OS username.",
                        );
                    }
                    ui.separator();

                    if picker.media_items.is_empty() {
                        ui.label(
                            egui::RichText::new(
                                "No media files attached to this session (logs & environment snapshot only).",
                            )
                            .color(TEXT_MUTED),
                        );
                    } else {
                        ui.strong("Select media files to include (unchecked by default for privacy):");
                        ui.horizontal(|ui| {
                            if ui
                                .button("Select All")
                                .on_hover_text("Check every media file in this session for inclusion")
                                .clicked()
                            {
                                for (_, checked) in &mut picker.media_items {
                                    *checked = true;
                                }
                            }
                            if ui
                                .button("Select None")
                                .on_hover_text("Uncheck all media files (export logs and environment only)")
                                .clicked()
                            {
                                for (_, checked) in &mut picker.media_items {
                                    *checked = false;
                                }
                            }
                        });
                        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                            for (item, checked) in &mut picker.media_items {
                                ui.horizontal(|ui| {
                                    ui.checkbox(
                                        checked,
                                        egui::RichText::new(format!(
                                            "{} ({:.2} MB)",
                                            item.relative_path,
                                            item.bytes as f64 / (1024.0 * 1024.0)
                                        ))
                                        .monospace(),
                                    )
                                    .on_hover_text(format!("{}", item.full_path.display()));
                                    if ui
                                        .button("Preview")
                                        .on_hover_text(format!(
                                            "Open {} to inspect it before sharing",
                                            item.full_path.display()
                                        ))
                                        .clicked()
                                    {
                                        let _ = open::that(&item.full_path);
                                    }
                                });
                            }
                        });
                    }

                    let selected_count = picker.media_items.iter().filter(|(_, c)| *c).count();
                    let cta_label = if selected_count == 0 {
                        "Create Shareable .zip (Logs Only)".to_string()
                    } else {
                        format!("Create Shareable .zip ({} Media)", selected_count)
                    };

                    ui.separator();
                    ui.horizontal(|ui| {
                        if primary_button(ui, &cta_label)
                            .on_hover_text("Build the shareable .zip in exports/ and open the folder")
                            .clicked()
                        {
                            do_export = true;
                            keep_open = false;
                        }
                        if ui
                            .button("Cancel")
                            .on_hover_text("Close without creating a bundle (Esc)")
                            .clicked()
                        {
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

        // 3. Destructive Delete Confirmation Modal
        if let Some(confirm) = self.delete_confirm.clone() {
            render_modal_scrim(ctx, "delete_scrim");
            let mut confirmed = false;
            let mut cancelled = false;

            egui::Window::new("Delete Session Permanently?")
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .default_width(420.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    let kind = if confirm.archived {
                        "archived ZIP"
                    } else {
                        "active session folder"
                    };
                    ui.label(format!(
                        "This will permanently delete the {} for:",
                        kind
                    ));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(&confirm.session_id).monospace().strong());
                    ui.label(
                        egui::RichText::new(confirm.path.display().to_string())
                            .monospace()
                            .small()
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(8.0);
                    ui.colored_label(ACCENT_AMBER, "This action cannot be undone.");
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button("Cancel")
                            .on_hover_text("Keep this session (Esc)")
                            .clicked()
                        {
                            cancelled = true;
                        }
                        if danger_button(ui, "Delete Permanently")
                            .on_hover_text("Remove this session from disk immediately")
                            .clicked()
                        {
                            confirmed = true;
                        }
                    });
                });

            if confirmed {
                let res = if confirm.archived {
                    std::fs::remove_file(&confirm.path)
                } else {
                    std::fs::remove_dir_all(&confirm.path)
                };
                match res {
                    Ok(()) => {
                        self.status_toast = format!("Deleted session {}.", confirm.session_id);
                    }
                    Err(e) => {
                        self.status_toast = format!("Delete failed: {}", e);
                    }
                }
                self.delete_confirm = None;
                self.refresh_sessions();
            } else if cancelled {
                self.delete_confirm = None;
            }
        }
    }
}
