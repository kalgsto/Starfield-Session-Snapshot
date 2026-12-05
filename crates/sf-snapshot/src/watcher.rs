use chrono::{DateTime, Local, Utc};
use fs2::FileExt;
use sf_snapshot_core::collector::{run_collection, CollectOutcome, CollectRequest};
use sf_snapshot_core::config::AppConfig;
use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use sysinfo::{ProcessesToUpdate, System};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatcherStatus {
    Idle,
    Paused,
    GameRunning { pid: u32, started_utc: DateTime<Utc> },
    Collecting,
    Error(String),
}

impl WatcherStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Idle => "Idle (Watching for Starfield)".to_string(),
            Self::Paused => "Paused".to_string(),
            Self::GameRunning { pid, .. } => format!("Starfield Running (PID {})", pid),
            Self::Collecting => "Collecting Snapshot...".to_string(),
            Self::Error(e) => format!("Error: {}", e),
        }
    }
}

#[derive(Debug, Clone)]
pub enum CollectPopupState {
    Hidden,
    Running,
    Finished {
        ok: bool,
        skipped: bool,
        headline: String,
        details: String,
        session_id: Option<String>,
        session_dir: Option<PathBuf>,
    },
}

pub struct SharedWatcherState {
    pub status: WatcherStatus,
    pub last_message: String,
    pub logs: VecDeque<String>,
    pub config: AppConfig,
    pub config_path: PathBuf,
    pub sessions_dirty: bool,
    pub collect_popup: CollectPopupState,
    pub pending_bundle_latest: bool,
}

impl SharedWatcherState {
    pub fn new(config: AppConfig, config_path: PathBuf) -> Self {
        Self {
            status: WatcherStatus::Idle,
            last_message: "Ready.".to_string(),
            logs: VecDeque::with_capacity(100),
            config,
            config_path,
            sessions_dirty: true,
            collect_popup: CollectPopupState::Hidden,
            pending_bundle_latest: false,
        }
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        let line = format!("[{}] {}", Local::now().format("%H:%M:%S"), m);
        self.last_message = m;
        if self.logs.len() >= 100 {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
    }
}

pub struct InstanceLock {
    _file: File,
}

pub fn acquire_single_instance_lock() -> Option<InstanceLock> {
    let lock_path = AppConfig::default_config_path()
        .parent()
        .map(|p| p.join("instance.lock"))
        .unwrap_or_else(|| PathBuf::from("sf-snapshot.lock"));
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .ok()?;
    file.try_lock_exclusive().ok()?;
    Some(InstanceLock { _file: file })
}

fn find_starfield_pid(sys: &System) -> Option<u32> {
    for (pid, proc_) in sys.processes() {
        let name = proc_.name().to_string_lossy().to_ascii_lowercase();
        if name == "starfield.exe" || name == "starfield" {
            return Some(pid.as_u32());
        }
        // Under Linux/Proton, Starfield.exe may appear in the command line of wine64-preloader
        if proc_
            .cmd()
            .iter()
            .any(|arg| arg.to_string_lossy().to_ascii_lowercase().contains("starfield.exe"))
        {
            return Some(pid.as_u32());
        }
    }
    None
}

pub fn normalize_process_target(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    // If the user pasted or browsed a full path (Windows or Unix), extract the executable filename
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim()
        .to_string()
}

pub fn snapshot_watched_processes(sys: &System, names: &[String]) -> BTreeMap<String, bool> {
    let mut states = BTreeMap::new();
    for target in names {
        let norm = normalize_process_target(target);
        let t_low = norm.to_ascii_lowercase();
        if t_low.is_empty() {
            continue;
        }
        let t_stem = t_low.trim_end_matches(".exe");
        let running = sys.processes().values().any(|p| {
            let n = p.name().to_string_lossy().to_ascii_lowercase();
            n == t_low || n.trim_end_matches(".exe") == t_stem
        });
        states.insert(norm, running);
    }
    states
}

pub fn trigger_manual_collection(
    shared: &Arc<Mutex<SharedWatcherState>>,
    force: bool,
) -> Result<CollectOutcome, String> {
    let cfg = {
        let mut st = shared.lock().unwrap();
        st.status = WatcherStatus::Collecting;
        if st.config.watcher.show_collect_popup {
            st.collect_popup = CollectPopupState::Running;
        }
        st.push_log("Starting manual snapshot collection...");
        st.config.clone()
    };

    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let watched = snapshot_watched_processes(&sys, &cfg.watcher.watched_processes);

    let req = CollectRequest {
        trigger_source: "manual".to_string(),
        session_start_utc: None,
        watched_process_states: watched,
        force,
    };

    let res = run_collection(&cfg, &req);
    let mut st = shared.lock().unwrap();
    match res {
        Ok(outcome) => {
            st.status = WatcherStatus::Idle;
            st.sessions_dirty = true;
            if outcome.skipped {
                let reason = outcome
                    .skip_reason
                    .clone()
                    .unwrap_or_else(|| "Skipped (no new log changes).".to_string());
                st.push_log(reason.clone());
                if st.config.watcher.show_collect_popup {
                    st.collect_popup = CollectPopupState::Finished {
                        ok: true,
                        skipped: true,
                        headline: "Snapshot Skipped".to_string(),
                        details: reason,
                        session_id: None,
                        session_dir: None,
                    };
                }
            } else {
                let sid = outcome.session_id.clone().unwrap_or_else(|| "session".to_string());
                let details = format!(
                    "Session: {}\nEnv Fingerprint: {}\nCrash Logs: {} | Papyrus Errors: {} | Media: {}",
                    sid,
                    outcome.env_fingerprint.as_deref().unwrap_or("unknown"),
                    outcome.crash_count,
                    outcome.papyrus_errors,
                    outcome.media_count
                );
                st.push_log(format!(
                    "Collected {} (crashes: {}, papyrus errors: {}, media: {})",
                    sid, outcome.crash_count, outcome.papyrus_errors, outcome.media_count
                ));
                if st.config.watcher.show_collect_popup {
                    st.collect_popup = CollectPopupState::Finished {
                        ok: true,
                        skipped: false,
                        headline: "Snapshot Verified & Saved".to_string(),
                        details,
                        session_id: outcome.session_id.clone(),
                        session_dir: outcome.session_dir.clone(),
                    };
                }
            }
            Ok(outcome)
        }
        Err(e) => {
            let msg = format!("Collection failed: {}", e);
            st.status = WatcherStatus::Error(msg.clone());
            st.push_log(msg.clone());
            if st.config.watcher.show_collect_popup {
                st.collect_popup = CollectPopupState::Finished {
                    ok: false,
                    skipped: false,
                    headline: "Snapshot Failed".to_string(),
                    details: msg.clone(),
                    session_id: None,
                    session_dir: None,
                };
            }
            Err(msg)
        }
    }
}

pub fn spawn_watcher_thread(
    shared: Arc<Mutex<SharedWatcherState>>,
    paused: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut sys = System::new();
        while !shutdown.load(Ordering::Relaxed) {
            let poll_secs = {
                let st = shared.lock().unwrap();
                st.config.watcher.poll_seconds.max(2)
            };

            if paused.load(Ordering::Relaxed) {
                {
                    let mut st = shared.lock().unwrap();
                    if st.status != WatcherStatus::Paused {
                        st.status = WatcherStatus::Paused;
                    }
                }
                thread::sleep(Duration::from_secs(1));
                continue;
            }

            sys.refresh_processes(ProcessesToUpdate::All, true);
            if let Some(pid) = find_starfield_pid(&sys) {
                let started_utc = Utc::now();
                let watched_names = {
                    let mut st = shared.lock().unwrap();
                    st.status = WatcherStatus::GameRunning { pid, started_utc };
                    st.push_log(format!("Detected Starfield (PID {}). Watching for exit...", pid));
                    st.config.watcher.watched_processes.clone()
                };
                let watched_states = snapshot_watched_processes(&sys, &watched_names);

                // Poll lightly until Starfield exits
                while !shutdown.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(2));
                    sys.refresh_processes(ProcessesToUpdate::All, true);
                    if find_starfield_pid(&sys).is_none() {
                        break;
                    }
                }

                if shutdown.load(Ordering::Relaxed) {
                    break;
                }

                let duration_sec = (Utc::now() - started_utc).num_seconds().max(0);
                let cfg = {
                    let mut st = shared.lock().unwrap();
                    st.status = WatcherStatus::Collecting;
                    st.push_log(format!(
                        "Starfield exited after {}s. Collecting session snapshot...",
                        duration_sec
                    ));
                    st.config.clone()
                };

                let req = CollectRequest {
                    trigger_source: "watcher_on_exit".to_string(),
                    session_start_utc: Some(started_utc),
                    watched_process_states: watched_states,
                    force: false,
                };

                match run_collection(&cfg, &req) {
                    Ok(outcome) => {
                        let mut st = shared.lock().unwrap();
                        st.status = WatcherStatus::Idle;
                        st.sessions_dirty = true;
                        if outcome.skipped {
                            st.push_log(
                                outcome
                                    .skip_reason
                                    .unwrap_or_else(|| "Skipped (no new log changes).".to_string()),
                            );
                        } else {
                            st.push_log(format!(
                                "Captured {} (crashes: {}, papyrus errors: {}, media: {})",
                                outcome.session_id.as_deref().unwrap_or("session"),
                                outcome.crash_count,
                                outcome.papyrus_errors,
                                outcome.media_count
                            ));
                        }
                    }
                    Err(e) => {
                        let mut st = shared.lock().unwrap();
                        let msg = format!("Collection failed: {}", e);
                        st.status = WatcherStatus::Error(msg.clone());
                        st.push_log(msg);
                    }
                }

                thread::sleep(Duration::from_secs(3));
            } else {
                {
                    let mut st = shared.lock().unwrap();
                    if matches!(st.status, WatcherStatus::Paused | WatcherStatus::GameRunning { .. }) {
                        st.status = WatcherStatus::Idle;
                    }
                }
                for _ in 0..poll_secs {
                    if shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::normalize_process_target;

    #[test]
    fn test_normalize_process_target_handles_full_paths_and_names() {
        assert_eq!(
            normalize_process_target(r"C:\Games\Steam\steamapps\common\Starfield\Data\Tool\Helper.exe"),
            "Helper.exe"
        );
        assert_eq!(normalize_process_target("/usr/bin/helper"), "helper");
        assert_eq!(normalize_process_target("CompanionApp"), "CompanionApp");
    }
}
