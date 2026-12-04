use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ModManagerKind {
    #[default]
    Auto,
    Direct,
    Vortex,
    Mo2,
}

impl ModManagerKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Auto => "Auto-Detect",
            Self::Direct => "Direct / Creations / Manual",
            Self::Vortex => "Vortex",
            Self::Mo2 => "Mod Organizer 2 (MO2)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PathsConfig {
    pub game_root: Option<PathBuf>,
    pub docs_root: Option<PathBuf>,
    pub plugins_txt: Option<PathBuf>,
    pub output_root: Option<PathBuf>,
    /// Optional Proton/Wine prefix path (for Linux/SteamOS/macOS overrides).
    pub wine_prefix: Option<PathBuf>,
    pub extra_crash_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ModManagerConfig {
    pub kind: ModManagerKind,
    pub mo2_instance_dir: Option<PathBuf>,
    pub mo2_profile: Option<String>,
    pub vortex_deployment_json: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WatcherConfig {
    pub poll_seconds: u64,
    pub min_session_seconds: u64,
    pub settle_seconds: u64,
    pub max_wait_seconds: u64,
    pub start_on_login: bool,
    pub start_minimized: bool,
    pub show_collect_popup: bool,
    /// Optional companion process names to record as running/not-running (e.g., ["CompanionApp"]).
    pub watched_processes: Vec<String>,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            poll_seconds: 5,
            min_session_seconds: 5,
            settle_seconds: 5,
            max_wait_seconds: 20,
            start_on_login: false,
            start_minimized: true,
            show_collect_popup: true,
            watched_processes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    /// Opt-in for local saved snapshots (default false; exported .zip bundles have their own default-on setting).
    pub scrub_usernames: bool,
    /// Optional additional strings to redact from collected text.
    pub extra_redact_terms: Vec<String>,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            scrub_usernames: false,
            extra_redact_terms: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportConfig {
    /// Opt-in: automatically create a shareable .zip alongside each new session.
    pub auto_zip_on_exit: bool,
    pub zip_include_media_default: bool,
    pub zip_scrub_usernames_default: bool,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            auto_zip_on_exit: false,
            zip_include_media_default: false,
            zip_scrub_usernames_default: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaConfig {
    pub enabled: bool,
    pub auto_detect_dirs: bool,
    /// Recursively scan nested subfolders up to depth 3 (e.g., ShareX YYYY-MM or OBS date folders).
    pub scan_subfolders: bool,
    /// Safety filter (default true): in shared capture folders (ShareX, Screenshots, Captures), only match files whose name contains a game keyword (e.g., 'starfield').
    pub filter_shared_folders_by_game_name: bool,
    pub filename_keywords: Vec<String>,
    pub watch_dirs: Vec<PathBuf>,
    /// Extra seconds after Starfield exits to still catch delayed Instant Replay saves.
    pub post_exit_grace_seconds: u64,
    pub copy_screenshots: bool,
    /// Videos smaller than this threshold (MB) are copied into session/media; larger ones are metadata-linked.
    pub copy_videos_under_mb: u64,
    /// Optional: if ffmpeg is installed, slice large videos into small segments for easy sharing.
    pub ffmpeg_slice_enabled: bool,
    pub ffmpeg_path: Option<PathBuf>,
    pub ffmpeg_target_mb: u64,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_detect_dirs: true,
            scan_subfolders: true,
            filter_shared_folders_by_game_name: true,
            filename_keywords: vec!["starfield".to_string()],
            watch_dirs: Vec::new(),
            post_exit_grace_seconds: 60,
            copy_screenshots: true,
            copy_videos_under_mb: 25,
            ffmpeg_slice_enabled: false,
            ffmpeg_path: None,
            ffmpeg_target_mb: 8,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RetentionConfig {
    /// Number of recent sessions kept uncompressed in sessions/.
    pub max_active_sessions: usize,
    /// Compress active sessions older than this many days into archive/ (0 = off).
    pub archive_after_days: u64,
    /// When active sessions exceed max_active_sessions, archive overflow instead of deleting immediately.
    pub auto_archive_overflow: bool,
    /// Hard cap on total sessions (active + archived, 0 = unlimited); oldest unpinned are deleted first.
    pub max_total_sessions: usize,
    /// Automatically delete unpinned sessions older than this many days (0 = never).
    pub delete_after_days: u64,
    /// Automatically prune oldest unpinned sessions when total storage exceeds this limit in MB (0 = unlimited).
    pub max_disk_mb: u64,
    /// Clean up env_snapshots/env_<hash>.json files no longer referenced by any session.
    pub gc_orphan_env_snapshots: bool,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            max_active_sessions: 15,
            archive_after_days: 14,
            auto_archive_overflow: true,
            max_total_sessions: 50,
            delete_after_days: 90,
            max_disk_mb: 1024,
            gc_orphan_env_snapshots: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub schema_version: u32,
    pub first_run_completed: bool,
    pub paths: PathsConfig,
    pub mod_manager: ModManagerConfig,
    pub watcher: WatcherConfig,
    pub privacy: PrivacyConfig,
    pub export: ExportConfig,
    pub media: MediaConfig,
    pub retention: RetentionConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            first_run_completed: false,
            paths: PathsConfig::default(),
            mod_manager: ModManagerConfig::default(),
            watcher: WatcherConfig::default(),
            privacy: PrivacyConfig::default(),
            export: ExportConfig::default(),
            media: MediaConfig::default(),
            retention: RetentionConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn default_config_path() -> PathBuf {
        let base = dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("StarfieldSessionSnapshot").join("config.toml")
    }

    pub fn default_output_root() -> PathBuf {
        dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Starfield Session Snapshots")
    }

    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        let cfg: Self = toml::from_str(&raw)?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialized = toml::to_string_pretty(self)?;
        fs::write(path, serialized)?;
        Ok(())
    }
}
