use crate::bundle::create_shareable_zip;
use crate::config::RetentionConfig;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: String,
    pub path: PathBuf,
    pub archived: bool,
    pub pinned: bool,
    pub bytes: u64,
    pub timestamp_utc: DateTime<Utc>,
    pub crash_count: usize,
    pub papyrus_errors: usize,
    pub env_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RetentionReport {
    pub archived_count: usize,
    pub deleted_count: usize,
    pub orphan_env_deleted: usize,
    pub reclaimed_bytes: u64,
}

fn dir_size_bytes(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    WalkDir::new(path)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

fn parse_session_timestamp(session_id: &str, fallback_path: &Path) -> DateTime<Utc> {
    if let Some(rest) = session_id.strip_prefix("session_") {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(rest, "%Y-%m-%d_%H%M%S") {
            return DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc);
        }
    }
    fs::metadata(fallback_path)
        .and_then(|m| m.modified())
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(|_| Utc::now())
}

pub fn list_sessions(output_root: &Path, pinned_ids: &BTreeSet<String>) -> Vec<SessionRecord> {
    let mut records = Vec::new();

    // Active sessions
    let sessions_dir = output_root.join("sessions");
    if let Ok(entries) = fs::read_dir(&sessions_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("session_") {
                continue;
            }
            let mut crash_count = 0;
            let mut papyrus_errors = 0;
            let mut env_fp = None;
            let manifest_path = p.join("MANIFEST.json");
            if let Ok(raw) = fs::read_to_string(&manifest_path) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    env_fp = v
                        .get("env_fingerprint")
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string());
                    crash_count = v.get("crash_count").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                    papyrus_errors = v
                        .get("papyrus_errors")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0) as usize;
                }
            }
            records.push(SessionRecord {
                session_id: name.to_string(),
                timestamp_utc: parse_session_timestamp(name, &p),
                bytes: dir_size_bytes(&p),
                archived: false,
                pinned: pinned_ids.contains(name) || p.join(".pinned").exists(),
                path: p,
                crash_count,
                papyrus_errors,
                env_fingerprint: env_fp,
            });
        }
    }

    // Archived sessions (.zip)
    let archive_dir = output_root.join("archive");
    if let Ok(entries) = fs::read_dir(&archive_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !fname.starts_with("session_") || !fname.ends_with(".zip") {
                continue;
            }
            let sid = fname.trim_end_matches(".zip").to_string();
            records.push(SessionRecord {
                timestamp_utc: parse_session_timestamp(&sid, &p),
                bytes: dir_size_bytes(&p),
                archived: true,
                pinned: pinned_ids.contains(&sid),
                session_id: sid,
                path: p,
                crash_count: 0,
                papyrus_errors: 0,
                env_fingerprint: None,
            });
        }
    }

    records.sort_by(|a, b| b.session_id.cmp(&a.session_id));
    records
}

pub fn apply_retention(
    output_root: &Path,
    cfg: &RetentionConfig,
    pinned_ids: &BTreeSet<String>,
) -> RetentionReport {
    let mut report = RetentionReport::default();
    let now = Utc::now();
    let archive_dir = output_root.join("archive");

    // Step 1: Auto-archive active sessions exceeding max_active_sessions or archive_after_days
    let all = list_sessions(output_root, pinned_ids);
    let active: Vec<&SessionRecord> = all.iter().filter(|s| !s.archived).collect();
    let mut unpinned_active_seen = 0usize;

    for rec in &active {
        if rec.pinned {
            continue;
        }
        unpinned_active_seen += 1;
        let over_count = cfg.max_active_sessions > 0 && unpinned_active_seen > cfg.max_active_sessions;
        let over_age = cfg.archive_after_days > 0
            && (now - rec.timestamp_utc > Duration::days(cfg.archive_after_days as i64));

        if over_count || over_age {
            if cfg.auto_archive_overflow {
                let dest_zip = archive_dir.join(format!("{}.zip", rec.session_id));
                if create_shareable_zip(output_root, &rec.session_id, &dest_zip, true, false).is_ok() {
                    let old_bytes = rec.bytes;
                    let new_bytes = dir_size_bytes(&dest_zip);
                    if fs::remove_dir_all(&rec.path).is_ok() {
                        report.archived_count += 1;
                        report.reclaimed_bytes += old_bytes.saturating_sub(new_bytes);
                    }
                }
            } else if fs::remove_dir_all(&rec.path).is_ok() {
                report.deleted_count += 1;
                report.reclaimed_bytes += rec.bytes;
            }
        }
    }

    // Step 2: Prune unpinned sessions exceeding delete_after_days, max_total_sessions, or max_disk_mb
    let mut remaining = list_sessions(output_root, pinned_ids);
    if cfg.delete_after_days > 0 {
        let days = cfg.delete_after_days;
        let cutoff = now - Duration::days(days as i64);
        remaining.retain(|rec| {
            if !rec.pinned && rec.timestamp_utc < cutoff {
                let removed = if rec.archived {
                    fs::remove_file(&rec.path).is_ok()
                } else {
                    fs::remove_dir_all(&rec.path).is_ok()
                };
                if removed {
                    report.deleted_count += 1;
                    report.reclaimed_bytes += rec.bytes;
                    return false;
                }
            }
            true
        });
    }

    // Enforce max_total_sessions (delete oldest unpinned first)
    if cfg.max_total_sessions > 0 {
        let max_total = cfg.max_total_sessions;
        while remaining.len() > max_total {
            if let Some(pos) = remaining.iter().rposition(|r| !r.pinned) {
                let rec = remaining.remove(pos);
                let removed = if rec.archived {
                    fs::remove_file(&rec.path).is_ok()
                } else {
                    fs::remove_dir_all(&rec.path).is_ok()
                };
                if removed {
                    report.deleted_count += 1;
                    report.reclaimed_bytes += rec.bytes;
                }
            } else {
                break;
            }
        }
    }

    // Enforce max_disk_mb (delete oldest unpinned first)
    if cfg.max_disk_mb > 0 {
        let max_mb = cfg.max_disk_mb;
        let max_bytes = max_mb * 1024 * 1024;
        let mut total_bytes: u64 = remaining.iter().map(|r| r.bytes).sum();
        while total_bytes > max_bytes {
            if let Some(pos) = remaining.iter().rposition(|r| !r.pinned) {
                let rec = remaining.remove(pos);
                let removed = if rec.archived {
                    fs::remove_file(&rec.path).is_ok()
                } else {
                    fs::remove_dir_all(&rec.path).is_ok()
                };
                if removed {
                    total_bytes = total_bytes.saturating_sub(rec.bytes);
                    report.deleted_count += 1;
                    report.reclaimed_bytes += rec.bytes;
                }
            } else {
                break;
            }
        }
    }

    // Step 3: Garbage-collect orphaned env_snapshots
    if cfg.gc_orphan_env_snapshots {
        let referenced: BTreeSet<String> = remaining
            .iter()
            .filter_map(|r| r.env_fingerprint.clone())
            .collect();
        let env_dir = output_root.join("env_snapshots");
        if let Ok(entries) = fs::read_dir(&env_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                    if let Some(fp) = fname
                        .strip_prefix("env_")
                        .and_then(|s| s.strip_suffix(".json"))
                    {
                        // Keep snapshots if any archived zip exists (archived zips are self-contained) or if referenced
                        if !referenced.contains(fp) && !remaining.iter().any(|r| r.archived) {
                            let sz = dir_size_bytes(&p);
                            if fs::remove_file(&p).is_ok() {
                                report.orphan_env_deleted += 1;
                                report.reclaimed_bytes += sz;
                            }
                        }
                    }
                }
            }
        }
    }

    report
}
