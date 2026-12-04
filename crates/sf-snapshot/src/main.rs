#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod gui;
mod tray;
mod watcher;

use clap::Parser;
use sf_snapshot_core::bundle::create_shareable_zip;
use sf_snapshot_core::collector::{run_collection, CollectRequest, CollectorState};
use sf_snapshot_core::config::AppConfig;
use sf_snapshot_core::discovery::discover_environment;
use sf_snapshot_core::retention::list_sessions;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use sysinfo::{ProcessesToUpdate, System};

#[derive(Parser, Debug)]
#[command(
    name = "sf-snapshot",
    version,
    about = "Starfield Session Snapshot — universal cross-platform runtime log & environment snapshot tool"
)]
struct Cli {
    /// Custom path to config.toml
    #[arg(long)]
    config: Option<PathBuf>,

    /// Start GUI minimized to the system tray
    #[arg(long)]
    minimized: bool,

    /// Run a one-shot snapshot collection headlessly and exit
    #[arg(long)]
    collect: bool,

    /// Force collection even if log fingerprints match the previous session
    #[arg(long)]
    force: bool,

    /// Create a shareable .zip of the latest session headlessly and exit
    #[arg(long)]
    zip_latest: bool,

    /// Optional output path for --zip-latest
    #[arg(long)]
    out: Option<PathBuf>,

    /// Exclude media files when running --zip-latest
    #[arg(long)]
    no_media: bool,

    /// Disable OS username path scrubbing when running --zip-latest (WARNING: may expose your OS username)
    #[arg(long)]
    no_scrub_usernames: bool,

    /// Auto-discover paths and write config.toml headlessly
    #[arg(long)]
    init: bool,

    /// Run background exit watcher headlessly (no GUI/tray)
    #[arg(long)]
    watch: bool,

    /// Install OS login autostart entry and exit
    #[arg(long)]
    install_autostart: bool,

    /// Remove OS login autostart entry and exit
    #[arg(long)]
    uninstall_autostart: bool,

    /// Launch-wrapper mode (e.g. Steam Launch Options: sf-snapshot --wrap -- %command%)
    #[arg(long)]
    wrap: bool,

    /// Command and arguments executed in --wrap mode
    #[arg(last = true)]
    wrap_cmd: Vec<String>,
}

fn main() {
    let cli = Cli::parse();
    let config_path = cli.config.unwrap_or_else(AppConfig::default_config_path);
    let mut cfg = AppConfig::load_or_default(&config_path).unwrap_or_else(|e| {
        eprintln!("Warning: failed to load config ({}), using defaults.", e);
        AppConfig::default()
    });

    if cli.install_autostart {
        match autostart::set_autostart(true) {
            Ok(msg) => println!("[OK] {}", msg),
            Err(e) => {
                eprintln!("[ERROR] {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    if cli.uninstall_autostart {
        match autostart::set_autostart(false) {
            Ok(msg) => println!("[OK] {}", msg),
            Err(e) => {
                eprintln!("[ERROR] {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    if cli.init {
        let env = discover_environment(&cfg);
        cfg.paths.game_root = cfg.paths.game_root.or(env.game_root);
        cfg.paths.docs_root = cfg.paths.docs_root.or(env.docs_root);
        cfg.paths.plugins_txt = cfg.paths.plugins_txt.or(env.plugins_txt);
        cfg.paths.output_root = cfg
            .paths
            .output_root
            .or_else(|| Some(AppConfig::default_output_root()));
        cfg.mod_manager.mo2_instance_dir = cfg.mod_manager.mo2_instance_dir.or(env.mo2_instance_dir);
        cfg.first_run_completed = true;
        if let Err(e) = cfg.save(&config_path) {
            eprintln!("[ERROR] Could not save config: {}", e);
            std::process::exit(1);
        }
        println!("[OK] Saved discovered config to {}", config_path.display());
        return;
    }

    if cli.collect {
        let mut sys = System::new();
        sys.refresh_processes(ProcessesToUpdate::All, true);
        let watched = watcher::snapshot_watched_processes(&sys, &cfg.watcher.watched_processes);
        let req = CollectRequest {
            trigger_source: "cli".to_string(),
            session_start_utc: None,
            watched_process_states: watched,
            force: cli.force,
        };
        match run_collection(&cfg, &req) {
            Ok(out) if out.skipped => {
                println!(
                    "[SKIP] {}",
                    out.skip_reason.unwrap_or_else(|| "No new changes.".to_string())
                );
            }
            Ok(out) => {
                println!(
                    "[OK] Collected {} (env={}, crashes={}, papyrus_errors={}, media={})",
                    out.session_id.unwrap_or_default(),
                    out.env_fingerprint.unwrap_or_default(),
                    out.crash_count,
                    out.papyrus_errors,
                    out.media_count
                );
            }
            Err(e) => {
                eprintln!("[ERROR] {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    if cli.zip_latest {
        let out_root = cfg
            .paths
            .output_root
            .clone()
            .unwrap_or_else(AppConfig::default_output_root);
        let state = CollectorState::load(&out_root);
        let sessions = list_sessions(&out_root, &state.pinned_sessions);
        let Some(latest) = sessions.into_iter().find(|s| !s.archived) else {
            eprintln!("[ERROR] No active sessions found in {}", out_root.display());
            std::process::exit(1);
        };
        let dest = cli
            .out
            .unwrap_or_else(|| out_root.join("exports").join(format!("{}.zip", latest.session_id)));
        let scrub = if cli.no_scrub_usernames {
            eprintln!("[WARNING] Username path scrubbing disabled (--no-scrub-usernames). Exported files may contain your local OS username.");
            false
        } else {
            cfg.export.zip_scrub_usernames_default
        };
        match create_shareable_zip(&out_root, &latest.session_id, &dest, !cli.no_media, scrub) {
            Ok(p) => println!("[OK] Created shareable bundle: {}", p.display()),
            Err(e) => {
                eprintln!("[ERROR] {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    if cli.wrap {
        if cli.wrap_cmd.is_empty() {
            eprintln!("[ERROR] --wrap requires a command after `--` (e.g., sf-snapshot --wrap -- %command%)");
            std::process::exit(2);
        }
        let started_utc = chrono::Utc::now();
        let mut sys = System::new();
        sys.refresh_processes(ProcessesToUpdate::All, true);
        let watched = watcher::snapshot_watched_processes(&sys, &cfg.watcher.watched_processes);

        let status = Command::new(&cli.wrap_cmd[0])
            .args(&cli.wrap_cmd[1..])
            .status();
        if let Err(e) = status {
            eprintln!("[ERROR] Failed to launch wrapped command: {}", e);
            std::process::exit(1);
        }

        let req = CollectRequest {
            trigger_source: "launch_wrapper".to_string(),
            session_start_utc: Some(started_utc),
            watched_process_states: watched,
            force: cli.force,
        };
        let _ = run_collection(&cfg, &req);
        return;
    }

    // Single-instance guard for watcher / GUI modes
    let _instance_lock = match watcher::acquire_single_instance_lock() {
        Some(lock) => lock,
        None => {
            eprintln!("[INFO] Starfield Session Snapshot is already running.");
            return;
        }
    };

    let shared = Arc::new(Mutex::new(watcher::SharedWatcherState::new(
        cfg.clone(),
        config_path,
    )));
    let paused = Arc::new(AtomicBool::new(false));
    let shutdown = Arc::new(AtomicBool::new(false));

    let handle = watcher::spawn_watcher_thread(
        Arc::clone(&shared),
        Arc::clone(&paused),
        Arc::clone(&shutdown),
    );

    if cli.watch {
        println!("[OK] Starfield Session Snapshot watcher running headlessly. Press Ctrl+C to stop.");
        let _ = handle.join();
        return;
    }

    // Launch lightweight egui GUI + persistent system tray
    let tray = tray::TrayController::try_new().ok();
    let start_visible = !cli.minimized;
    let app_icon = std::sync::Arc::new(eframe::egui::IconData {
        rgba: tray::render_vector_icon_rgba(256),
        width: 256,
        height: 256,
    });
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([800.0, 580.0])
            .with_min_inner_size([640.0, 440.0])
            .with_icon(app_icon)
            .with_visible(start_visible),
        ..Default::default()
    };

    let app_shared = Arc::clone(&shared);
    let app_paused = Arc::clone(&paused);
    let app_shutdown = Arc::clone(&shutdown);

    let _ = eframe::run_native(
        "Starfield Session Snapshot",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(gui::SnapshotApp::new(
                cc.egui_ctx.clone(),
                app_shared,
                app_paused,
                app_shutdown,
                tray,
            )))
        }),
    );

    shutdown.store(true, Ordering::Relaxed);
    let _ = handle.join();
}
