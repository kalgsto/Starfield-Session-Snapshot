use crate::bundle::create_shareable_zip;
use crate::config::AppConfig;
use crate::discovery::discover_environment;
use crate::env_snapshot::{build_environment_snapshot, compare_env_snapshots, EnvironmentSnapshot};
use crate::ini::parse_engine_fixes_crash_dir;
use crate::media::{collect_session_media, MediaAttachment};
use crate::mod_organizer::resolve_mod_layout;
use crate::papyrus::{build_papyrus_digest, render_papyrus_markdown};
use crate::redact::{redact_text, scrub_path_display};
use crate::retention::{apply_retention, RetentionReport};
use chrono::{DateTime, Duration, Local, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration as StdDuration;
use thiserror::Error;
use walkdir::WalkDir;

const LOG_TAIL_CAP_BYTES: u64 = 262_144;
const SFSE_TEXT_EXTS: &[&str] = &["log", "txt", "json", "jsonl", "md", "csv"];
const SFSE_DATA_PLUGIN_EXTS: &[&str] = &["log", "txt", "jsonl"];
const SFSE_DATA_PLUGIN_LOGS_SUBDIR_EXTS: &[&str] = &["log", "txt", "jsonl", "json", "md", "csv"];
const MOD_LOGS_EXTS: &[&str] = &["log", "txt", "json", "jsonl", "md"];

#[derive(Debug, Error)]
pub enum CollectError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectorState {
    pub last_session_id: Option<String>,
    pub last_run_utc: Option<String>,
    pub last_session_fingerprint: Option<String>,
    pub last_env_fingerprint: Option<String>,
    pub last_crash_count: usize,
    pub pinned_sessions: BTreeSet<String>,
}

impl CollectorState {
    pub fn load(output_root: &Path) -> Self {
        let p = output_root.join("_state.json");
        fs::read_to_string(&p)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, output_root: &Path) -> std::io::Result<()> {
        fs::create_dir_all(output_root)?;
        let raw = serde_json::to_string_pretty(self).unwrap_or_default();
        fs::write(output_root.join("_state.json"), raw)
    }
}

#[derive(Debug, Clone)]
pub struct CollectRequest {
    pub trigger_source: String,
    pub session_start_utc: Option<DateTime<Utc>>,
    pub watched_process_states: BTreeMap<String, bool>,
    pub force: bool,
}

impl Default for CollectRequest {
    fn default() -> Self {
        Self {
            trigger_source: "manual".to_string(),
            session_start_utc: None,
            watched_process_states: BTreeMap::new(),
            force: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CollectOutcome {
    pub skipped: bool,
    pub skip_reason: Option<String>,
    pub session_id: Option<String>,
    pub session_dir: Option<PathBuf>,
    pub env_fingerprint: Option<String>,
    pub crash_count: usize,
    pub papyrus_errors: usize,
    pub media_count: usize,
    pub auto_zip_path: Option<PathBuf>,
    pub retention: RetentionReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManifestFileEntry {
    relative_path: String,
    bytes: u64,
    redacted: bool,
    source_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SkippedStaleEntry {
    path: String,
    mtime_utc: String,
    reason: String,
}

fn read_tail_utf8(path: &Path, max_bytes: u64) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    if max_bytes > 0 && len > max_bytes {
        f.seek(SeekFrom::End(-(max_bytes as i64)))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        let body = String::from_utf8_lossy(&buf);
        Ok(format!(
            "[TRUNCATED: showing last {} bytes of {} bytes]\n{}",
            max_bytes, len, body
        ))
    } else {
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
}

fn wait_files_settled(paths: &[PathBuf], settle_secs: u64, max_wait_secs: u64) {
    if settle_secs > 0 {
        thread::sleep(StdDuration::from_secs(settle_secs));
    }
    let existing: Vec<&PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    if existing.is_empty() || max_wait_secs == 0 {
        return;
    }
    let deadline = std::time::Instant::now() + StdDuration::from_secs(max_wait_secs);
    let mut prev_sizes: Vec<u64> = existing
        .iter()
        .map(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .collect();

    while std::time::Instant::now() < deadline {
        thread::sleep(StdDuration::from_secs(2));
        let mut all_stable = true;
        for (idx, p) in existing.iter().enumerate() {
            let cur = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            if cur != prev_sizes[idx] {
                prev_sizes[idx] = cur;
                all_stable = false;
            }
        }
        if all_stable {
            break;
        }
    }
}

fn sha256_hex(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    hex::encode(h.finalize())
}

fn ensure_observations_file(output_root: &Path) -> std::io::Result<()> {
    let obs_path = output_root.join("observations.md");
    if obs_path.exists() {
        return Ok(());
    }
    let template = [
        "# Starfield Session Observations",
        "",
        "Use this scratchpad to track recurring patterns across snapshots before drawing conclusions:",
        "- Raw session digests in `sessions/` are unverified telemetry.",
        "- Crash stack mentions and single-session Papyrus warnings often include harmless bystanders.",
        "- Note recurrence count, environment fingerprint, and reproduction steps here before blaming a mod.",
        "",
        "## Active Notes",
        "",
        "(None logged yet.)",
        "",
    ]
    .join("\n");
    fs::write(obs_path, template)
}

fn mtime_utc(path: &Path) -> Option<DateTime<Utc>> {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(DateTime::<Utc>::from)
}

fn has_ext_in(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|allowed| e.eq_ignore_ascii_case(allowed)))
}

fn is_crash_filename(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("crash")
}

fn is_fresh(mt: Option<DateTime<Utc>>, anchor: Option<DateTime<Utc>>) -> bool {
    match (mt, anchor) {
        (Some(m), Some(a)) => m >= a,
        (None, Some(_)) => false,
        _ => true,
    }
}

fn is_in_logs_subdir(rel_path: &Path) -> bool {
    rel_path.parent().is_some_and(|parent| {
        parent.components().any(|c| {
            c.as_os_str()
                .to_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("logs"))
        })
    })
}

fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn extract_sfse_loader_errors(text: &str) -> Vec<String> {
    const PATTERNS: &[&str] = &[
        "couldn't load plugin",
        "not compatible",
        "reported as incompatible",
        "failed to load",
        "error",
    ];
    let mut errors = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if PATTERNS.iter().any(|pat| lower.contains(pat)) {
            errors.push(trimmed.to_string());
        }
    }
    errors
}

pub fn run_collection(cfg: &AppConfig, req: &CollectRequest) -> Result<CollectOutcome, CollectError> {
    let env = discover_environment(cfg);
    let layout = resolve_mod_layout(cfg, &env);

    let output_root = cfg
        .paths
        .output_root
        .clone()
        .unwrap_or_else(AppConfig::default_output_root);
    fs::create_dir_all(&output_root)?;
    ensure_observations_file(&output_root)?;

    let mut state = CollectorState::load(&output_root);

    // Resolve log paths (checking MO2 overwrite first if a fresher log exists there)
    let docs_root = env.docs_root.clone();
    let pick_freshest = |rel: &str| -> Option<PathBuf> {
        let mut cands = Vec::new();
        for extra in &layout.extra_log_roots {
            let p = extra.join(rel);
            if p.exists() {
                cands.push(p);
            }
        }
        if let Some(ref d) = docs_root {
            let p = d.join(rel);
            if p.exists() {
                cands.push(p);
            }
        }
        cands.sort_by_key(|p| mtime_utc(p));
        cands.pop().or_else(|| docs_root.as_ref().map(|d| d.join(rel)))
    };

    let pick_freshest_existing_any = |rels: &[&str]| -> Option<PathBuf> {
        let mut cands = Vec::new();
        for rel in rels {
            for extra in &layout.extra_log_roots {
                let p = extra.join(rel);
                if p.is_file() {
                    cands.push(p);
                }
            }
            if let Some(ref d) = docs_root {
                let p = d.join(rel);
                if p.is_file() {
                    cands.push(p);
                }
            }
        }
        cands.sort_by_key(|p| mtime_utc(p));
        cands.pop()
    };

    let papyrus_log_path = pick_freshest("Logs/Script/Papyrus.0.log");
    let sfse_logs_dir = pick_freshest("SFSE/Logs");
    let sfse_log_path = pick_freshest_existing_any(&[
        "SFSE/Logs/sfse.txt",
        "SFSE/sfse.txt",
        "SFSE/Logs/sfse.log",
        "SFSE/sfse.log",
    ]);
    let sfse_loader_log_path = pick_freshest_existing_any(&[
        "SFSE/Logs/sfse_loader.txt",
        "SFSE/sfse_loader.txt",
        "SFSE/Logs/sfse_loader.log",
        "SFSE/sfse_loader.log",
    ]);

    // Wait for game log handles to settle
    let mut wait_targets = Vec::new();
    if let Some(ref p) = papyrus_log_path {
        if p.exists() {
            wait_targets.push(p.clone());
        }
    }
    if let Some(ref p) = sfse_log_path {
        if p.exists() {
            wait_targets.push(p.clone());
        }
    }
    wait_files_settled(
        &wait_targets,
        cfg.watcher.settle_seconds,
        cfg.watcher.max_wait_seconds,
    );

    // Build environment snapshot (also locates StarfieldEngineFixes.ini across all layers)
    let env_info = build_environment_snapshot(env.game_root.as_deref(), &layout, &cfg.privacy);

    // Discover crash log search directories
    let mut crash_dirs: Vec<PathBuf> = Vec::new();
    if let Some(ref sef_ini) = env_info.engine_fixes_ini_path {
        if let Some(custom_dir) = parse_engine_fixes_crash_dir(sef_ini, env.game_root.as_deref()) {
            crash_dirs.push(custom_dir);
        }
    }
    for layer in &layout.data_layers {
        crash_dirs.push(layer.path.join("SFSE").join("Plugins"));
    }
    if let Some(ref d) = sfse_logs_dir {
        crash_dirs.push(d.clone());
    }
    if let Some(ref d) = docs_root {
        crash_dirs.push(d.join("Logs"));
        crash_dirs.push(d.join("CrashLogs"));
    }
    for extra in &cfg.paths.extra_crash_dirs {
        crash_dirs.push(extra.clone());
    }

    let now_utc = Utc::now();
    let now_local = Local::now();
    let session_cutoff_utc = req
        .session_start_utc
        .map(|s| s - Duration::minutes(1))
        .or_else(|| {
            state
                .last_run_utc
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc) - Duration::minutes(1))
        })
        .unwrap_or_else(|| now_utc - Duration::hours(6));

    let mut seen_dirs = BTreeSet::new();
    let mut recent_crash_logs: Vec<PathBuf> = Vec::new();
    for dir in crash_dirs {
        if !dir.exists() || !seen_dirs.insert(dir.clone()) {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let fname = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if fname.contains("crash") && (ext == "log" || ext == "txt") {
                    if let Some(mt) = mtime_utc(&p) {
                        if mt >= session_cutoff_utc {
                            recent_crash_logs.push(p);
                        }
                    }
                }
            }
        }
    }
    recent_crash_logs.sort();
    recent_crash_logs.dedup();
    if !recent_crash_logs.is_empty() {
        wait_files_settled(&recent_crash_logs, 0, 10);
    }

    // Session idempotency fingerprint
    let mut fp_parts = Vec::new();
    for p in [&papyrus_log_path, &sfse_log_path].into_iter().flatten() {
        if let Ok(meta) = fs::metadata(p) {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let mt = mtime_utc(p).map(|d| d.to_rfc3339()).unwrap_or_default();
            fp_parts.push(format!("{}|{}|{}", name, meta.len(), mt));
        }
    }
    for cl in &recent_crash_logs {
        if let Ok(meta) = fs::metadata(cl) {
            let name = cl.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let mt = mtime_utc(cl).map(|d| d.to_rfc3339()).unwrap_or_default();
            fp_parts.push(format!("CRASH|{}|{}|{}", name, meta.len(), mt));
        }
    }
    let session_fingerprint = sha256_hex(&fp_parts.join(";"));

    if !req.force && state.last_session_fingerprint.as_deref() == Some(&session_fingerprint) {
        return Ok(CollectOutcome {
            skipped: true,
            skip_reason: Some(format!(
                "No new Starfield log changes since {}",
                state.last_session_id.as_deref().unwrap_or("last session")
            )),
            session_id: None,
            session_dir: None,
            env_fingerprint: Some(env_info.fingerprint),
            crash_count: 0,
            papyrus_errors: 0,
            media_count: 0,
            auto_zip_path: None,
            retention: RetentionReport::default(),
        });
    }

    // Write deduplicated environment snapshot + compute diff
    let env_dir = output_root.join("env_snapshots");
    fs::create_dir_all(&env_dir)?;
    let env_file = env_dir.join(format!("env_{}.json", env_info.fingerprint));
    if !env_file.exists() {
        fs::write(&env_file, &env_info.pretty_json)?;
    }

    let env_diff_obj = state
        .last_env_fingerprint
        .as_deref()
        .filter(|prev_fp| *prev_fp != env_info.fingerprint)
        .and_then(|prev_fp| {
            let prev_path = env_dir.join(format!("env_{}.json", prev_fp));
            fs::read_to_string(prev_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<EnvironmentSnapshot>(&raw).ok())
                .map(|prev_snap| compare_env_snapshots(&prev_snap, &env_info.snapshot))
        });

    let session_id = format!("session_{}", now_local.format("%Y-%m-%d_%H%M%S"));
    let session_dir = output_root.join("sessions").join(&session_id);
    fs::create_dir_all(&session_dir)?;

    let mut manifest_files: Vec<ManifestFileEntry> = Vec::new();
    let mut skipped_stale: Vec<SkippedStaleEntry> = Vec::new();
    let mut missing_paths: Vec<String> = Vec::new();
    let mut redacted_count = usize::from(env_info.redacted_ini);

    let scrub = cfg.privacy.scrub_usernames;
    let record_file = |manifest_files: &mut Vec<ManifestFileEntry>,
                       redacted_count: &mut usize,
                       rel: &str,
                       src: &str,
                       redacted: bool| {
        let full = session_dir.join(rel);
        let bytes = fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
        if redacted {
            *redacted_count += 1;
        }
        manifest_files.push(ManifestFileEntry {
            relative_path: rel.replace('\\', "/"),
            bytes,
            redacted,
            source_path: scrub_path_display(src, scrub),
        });
    };

    // Save env_diff.json
    let env_diff_doc = serde_json::json!({
        "env_fingerprint": env_info.fingerprint,
        "env_snapshot_file": format!("../../env_snapshots/env_{}.json", env_info.fingerprint),
        "previous_env_fingerprint": state.last_env_fingerprint,
        "changed_since_last": env_diff_obj.is_some(),
        "diff": env_diff_obj,
    });
    fs::write(
        session_dir.join("env_diff.json"),
        serde_json::to_string_pretty(&env_diff_doc)?,
    )?;
    record_file(&mut manifest_files, &mut redacted_count, "env_diff.json", "computed", false);

    // Copy Plugins.txt
    if let Some(ref ptxt) = layout.plugins_txt {
        if ptxt.exists() {
            let raw = fs::read_to_string(ptxt)?;
            fs::write(session_dir.join("Plugins.txt"), raw)?;
            record_file(&mut manifest_files, &mut redacted_count, "Plugins.txt", &ptxt.to_string_lossy(), false);
        } else {
            missing_paths.push(scrub_path_display(&ptxt.to_string_lossy(), scrub));
        }
    }

    // Determine [Papyrus] bEnableLogging=1 state
    let papyrus_enable_val = env_info
        .snapshot
        .ini_custom_relevant
        .as_ref()
        .and_then(|s| s.get("Papyrus"))
        .and_then(|p| p.get("bEnableLogging"))
        .or_else(|| {
            env_info
                .snapshot
                .ini_prefs_relevant
                .as_ref()
                .and_then(|s| s.get("Papyrus"))
                .and_then(|p| p.get("bEnableLogging"))
        })
        .cloned();
    let papyrus_logging_enabled = papyrus_enable_val.as_deref() == Some("1");

    let sfse_mtime = sfse_log_path.as_deref().and_then(mtime_utc);
    let loader_mtime = sfse_loader_log_path.as_deref().and_then(mtime_utc);
    let freshness_anchor = req
        .session_start_utc
        .map(|s| s - Duration::minutes(1))
        .or_else(|| {
            sfse_mtime.map(|m| match loader_mtime {
                Some(lm) if lm <= m && (m - lm) <= Duration::hours(24) => {
                    lm - Duration::seconds(60)
                }
                _ => m - Duration::minutes(10),
            })
        });

    // Papyrus digest (guarded against disabled logging & stale logs)
    let mut papyrus_status = "missing".to_string();
        let mut papyrus_errors = 0usize;
    let mut papyrus_summary_line = "- Papyrus: Papyrus.0.log not found".to_string();

    if let Some(ref plog) = papyrus_log_path {
        if plog.exists() {
            let pap_mtime = mtime_utc(plog).unwrap_or(now_utc);
            if !papyrus_logging_enabled {
                papyrus_status = "skipped_disabled".to_string();
                let papyrus_skip_reason = format!(
                    "bEnableLogging is not 1 (value: {:?}); skipped stale Papyrus.0.log (mtime {})",
                    papyrus_enable_val,
                    pap_mtime.format("%Y-%m-%dT%H:%M:%SZ")
                );
                skipped_stale.push(SkippedStaleEntry {
                    path: scrub_path_display(&plog.to_string_lossy(), scrub),
                    mtime_utc: pap_mtime.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                    reason: "papyrus_logging_disabled".to_string(),
                });
                papyrus_summary_line = format!("- Papyrus ({}): {}", papyrus_status, papyrus_skip_reason);
            } else if freshness_anchor.is_some_and(|anc| pap_mtime < anc) {
                papyrus_status = "skipped_stale".to_string();
                let papyrus_skip_reason = format!(
                    "Papyrus.0.log mtime ({}) is older than session anchor; skipped to avoid env mismatch",
                    pap_mtime.format("%Y-%m-%dT%H:%M:%SZ")
                );
                skipped_stale.push(SkippedStaleEntry {
                    path: scrub_path_display(&plog.to_string_lossy(), scrub),
                    mtime_utc: pap_mtime.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                    reason: "older_than_session_anchor".to_string(),
                });
                papyrus_summary_line = format!("- Papyrus ({}): {}", papyrus_status, papyrus_skip_reason);
            } else {
                papyrus_status = "captured".to_string();
                let digest = build_papyrus_digest(plog, &cfg.privacy)?;
                papyrus_errors = digest.error_count;
                papyrus_summary_line = format!(
                    "- Papyrus: {} errors, {} warnings ({} unique), {} VM freezes, {} stack dumps",
                    digest.error_count,
                    digest.warning_count,
                    digest.unique_signatures,
                    digest.vm_freeze_count,
                    digest.stack_dump_count
                );
                fs::write(
                    session_dir.join("papyrus_digest.json"),
                    serde_json::to_string_pretty(&digest)?,
                )?;
                record_file(&mut manifest_files, &mut redacted_count, "papyrus_digest.json", &plog.to_string_lossy(), digest.redacted);

                let md = render_papyrus_markdown(&session_id, &digest);
                fs::write(session_dir.join("papyrus_digest.md"), md)?;
                record_file(&mut manifest_files, &mut redacted_count, "papyrus_digest.md", &plog.to_string_lossy(), digest.redacted);

                if !recent_crash_logs.is_empty() || digest.stack_dump_count > 0 {
                    let tail = read_tail_utf8(plog, 262_144)?;
                    let san = redact_text(&tail, &cfg.privacy);
                    fs::write(session_dir.join("papyrus_tail_excerpt.log"), &san.text)?;
                    record_file(&mut manifest_files, &mut redacted_count, "papyrus_tail_excerpt.log", &plog.to_string_lossy(), san.redacted);
                }
            }
        } else {
            missing_paths.push(scrub_path_display(&plog.to_string_lossy(), scrub));
        }
    }

    // Collect deduplicated log roots (MO2 overwrite / extra roots first, then docs_root)
    let mut log_roots: Vec<PathBuf> = Vec::new();
    let mut seen_log_roots: BTreeSet<PathBuf> = BTreeSet::new();
    for root in layout.extra_log_roots.iter().chain(docs_root.iter()) {
        if root.exists() && seen_log_roots.insert(canonical_or_self(root)) {
            log_roots.push(root.clone());
        }
    }

    let copy_redacted_log = |manifest_files: &mut Vec<ManifestFileEntry>,
                             redacted_count: &mut usize,
                             src: &Path,
                             rel_dest: &str|
     -> std::io::Result<String> {
        let raw = read_tail_utf8(src, LOG_TAIL_CAP_BYTES)?;
        let san = redact_text(&raw, &cfg.privacy);
        let dest = session_dir.join(rel_dest);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, &san.text)?;
        record_file(
            manifest_files,
            redacted_count,
            rel_dest,
            &src.to_string_lossy(),
            san.redacted,
        );
        Ok(san.text)
    };

    // 1 & 2. Copy fresh SFSE loader & plugin logs from SFSE/Logs/ (recursive) and top-level SFSE/
    let mut sfse_loader_summary: Option<(String, Vec<String>)> = None;
    let mut copied_sfse_rel: BTreeSet<String> = BTreeSet::new();

    if let Some(ref p) = sfse_log_path {
        if p.is_file() {
            let fname = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("sfse.log")
                .to_string();
            let rel = format!("sfse_logs/{}", fname);
            if let Ok(san_text) = copy_redacted_log(&mut manifest_files, &mut redacted_count, p, &rel) {
                copied_sfse_rel.insert(fname.to_ascii_lowercase());
                let errs = extract_sfse_loader_errors(&san_text);
                sfse_loader_summary = Some((fname, errs));
            }
        }
    }

    if let Some(ref p) = sfse_loader_log_path {
        if p.is_file() {
            let fname = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("sfse_loader.txt")
                .to_string();
            let key = fname.to_ascii_lowercase();
            if !copied_sfse_rel.contains(&key) {
                let mt = mtime_utc(p);
                if is_fresh(mt, freshness_anchor) {
                    let rel = format!("sfse_logs/{}", fname);
                    if copy_redacted_log(&mut manifest_files, &mut redacted_count, p, &rel).is_ok() {
                        copied_sfse_rel.insert(key);
                    }
                } else if let Some(m) = mt {
                    skipped_stale.push(SkippedStaleEntry {
                        path: scrub_path_display(&p.to_string_lossy(), scrub),
                        mtime_utc: m.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                        reason: "sfse_plugin_log_older_than_session_anchor".to_string(),
                    });
                }
            }
        }
    }

    // Scan SFSE/Logs/ recursively across log roots
    let mut seen_sfse_logs_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for root in &log_roots {
        let logs_dir = root.join("SFSE").join("Logs");
        if !logs_dir.is_dir() || !seen_sfse_logs_dirs.insert(canonical_or_self(&logs_dir)) {
            continue;
        }
        let mut files: Vec<PathBuf> = WalkDir::new(&logs_dir)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .collect();
        files.sort();
        for sf in files {
            if is_crash_filename(&sf) {
                continue;
            }
            let Ok(rel_sub) = sf.strip_prefix(&logs_dir) else {
                continue;
            };
            let rel_sub_str = rel_sub.to_string_lossy().replace('\\', "/");
            let rel_key = rel_sub_str.to_ascii_lowercase();
            if copied_sfse_rel.contains(&rel_key) {
                continue;
            }
            let mt = mtime_utc(&sf);
            if !has_ext_in(&sf, SFSE_TEXT_EXTS) {
                if let Some(m) = mt {
                    if is_fresh(Some(m), freshness_anchor) {
                        skipped_stale.push(SkippedStaleEntry {
                            path: scrub_path_display(&sf.to_string_lossy(), scrub),
                            mtime_utc: m.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                            reason: "unsupported_extension_fresh".to_string(),
                        });
                    }
                }
                continue;
            }
            if !is_fresh(mt, freshness_anchor) {
                if let Some(m) = mt {
                    skipped_stale.push(SkippedStaleEntry {
                        path: scrub_path_display(&sf.to_string_lossy(), scrub),
                        mtime_utc: m.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                        reason: "sfse_plugin_log_older_than_session_anchor".to_string(),
                    });
                }
                continue;
            }
            let rel = format!("sfse_logs/{}", rel_sub_str);
            if copy_redacted_log(&mut manifest_files, &mut redacted_count, &sf, &rel).is_ok() {
                copied_sfse_rel.insert(rel_key);
            }
        }
    }

    // Scan top-level files directly inside SFSE/ (without clobbering SFSE/Logs/<file>)
    let mut seen_sfse_parent_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for root in &log_roots {
        let sfse_dir = root.join("SFSE");
        if !sfse_dir.is_dir() || !seen_sfse_parent_dirs.insert(canonical_or_self(&sfse_dir)) {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&sfse_dir) {
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect();
            files.sort();
            for sf in files {
                if is_crash_filename(&sf) || !has_ext_in(&sf, SFSE_TEXT_EXTS) {
                    continue;
                }
                let Some(fname) = sf.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let rel_key = fname.to_ascii_lowercase();
                if copied_sfse_rel.contains(&rel_key) {
                    continue;
                }
                let mt = mtime_utc(&sf);
                if !is_fresh(mt, freshness_anchor) {
                    if let Some(m) = mt {
                        skipped_stale.push(SkippedStaleEntry {
                            path: scrub_path_display(&sf.to_string_lossy(), scrub),
                            mtime_utc: m.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                            reason: "sfse_plugin_log_older_than_session_anchor".to_string(),
                        });
                    }
                    continue;
                }
                let rel = format!("sfse_logs/{}", fname);
                if copy_redacted_log(&mut manifest_files, &mut redacted_count, &sf, &rel).is_ok() {
                    copied_sfse_rel.insert(rel_key);
                }
            }
        }
    }

    // 3. Capture fresh Data/SFSE/Plugins/ logs across game root & MO2 layers (highest priority first)
    let mut seen_data_plugin_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut copied_data_plugin_rel: BTreeSet<String> = BTreeSet::new();
    for layer in layout.data_layers.iter().rev() {
        let plugins_dir = layer.path.join("SFSE").join("Plugins");
        if !plugins_dir.is_dir() || !seen_data_plugin_dirs.insert(canonical_or_self(&plugins_dir)) {
            continue;
        }
        let mut files: Vec<PathBuf> = WalkDir::new(&plugins_dir)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .map(|e| e.into_path())
            .collect();
        files.sort();
        for sf in files {
            if is_crash_filename(&sf) {
                continue;
            }
            let Ok(rel_sub) = sf.strip_prefix(&plugins_dir) else {
                continue;
            };
            let allowed_exts = if is_in_logs_subdir(rel_sub) {
                SFSE_DATA_PLUGIN_LOGS_SUBDIR_EXTS
            } else {
                SFSE_DATA_PLUGIN_EXTS
            };
            if !has_ext_in(&sf, allowed_exts) {
                continue;
            }
            if !is_fresh(mtime_utc(&sf), freshness_anchor) {
                continue;
            }
            let rel_sub_str = rel_sub.to_string_lossy().replace('\\', "/");
            let rel_key = rel_sub_str.to_ascii_lowercase();
            if copied_data_plugin_rel.contains(&rel_key) {
                continue;
            }
            let rel = format!("sfse_data_logs/{}", rel_sub_str);
            if copy_redacted_log(&mut manifest_files, &mut redacted_count, &sf, &rel).is_ok() {
                copied_data_plugin_rel.insert(rel_key);
            }
        }
    }

    // 4a. Capture fresh game-root top-level *.log files (non-recursive)
    if let Some(ref gr) = env.game_root {
        if gr.is_dir() {
            if let Ok(entries) = fs::read_dir(gr) {
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && has_ext_in(p, &["log"]))
                    .collect();
                files.sort();
                for gf in files {
                    if !is_fresh(mtime_utc(&gf), freshness_anchor) {
                        continue;
                    }
                    let Some(fname) = gf.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let rel = format!("game_root_logs/{}", fname);
                    let _ = copy_redacted_log(&mut manifest_files, &mut redacted_count, &gf, &rel);
                }
            }
        }
    }

    // 4b. Capture fresh generic Data/<ModDir>/logs/ files across Data layers (highest priority first)
    let mut seen_data_layers: BTreeSet<PathBuf> = BTreeSet::new();
    let mut copied_mod_log_rel: BTreeSet<String> = BTreeSet::new();
    for layer in layout.data_layers.iter().rev() {
        if !layer.path.is_dir() || !seen_data_layers.insert(canonical_or_self(&layer.path)) {
            continue;
        }
        let Ok(mod_entries) = fs::read_dir(&layer.path) else {
            continue;
        };
        let mut mod_dirs: Vec<PathBuf> = mod_entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        mod_dirs.sort();
        for mod_dir in mod_dirs {
            let Some(mod_dir_name) = mod_dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Ok(sub_entries) = fs::read_dir(&mod_dir) else {
                continue;
            };
            let mut logs_subdirs: Vec<PathBuf> = sub_entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case("logs"))
                })
                .collect();
            logs_subdirs.sort();
            for logs_subdir in logs_subdirs {
                let mut files: Vec<PathBuf> = WalkDir::new(&logs_subdir)
                    .into_iter()
                    .flatten()
                    .filter(|e| e.file_type().is_file())
                    .map(|e| e.into_path())
                    .collect();
                files.sort();
                for lf in files {
                    if !has_ext_in(&lf, MOD_LOGS_EXTS) {
                        continue;
                    }
                    if !is_fresh(mtime_utc(&lf), freshness_anchor) {
                        continue;
                    }
                    let Ok(rel_sub) = lf.strip_prefix(&logs_subdir) else {
                        continue;
                    };
                    let rel_sub_str = rel_sub.to_string_lossy().replace('\\', "/");
                    let rel = format!("mod_logs/{}/{}", mod_dir_name, rel_sub_str);
                    let rel_key = rel.to_ascii_lowercase();
                    if copied_mod_log_rel.contains(&rel_key) {
                        continue;
                    }
                    if copy_redacted_log(&mut manifest_files, &mut redacted_count, &lf, &rel).is_ok() {
                        copied_mod_log_rel.insert(rel_key);
                    }
                }
            }
        }
    }

    // 5a. Capture current-session Papyrus User logs (*.0.log only)
    let mut seen_papyrus_user_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut copied_papyrus_user: BTreeSet<String> = BTreeSet::new();
    for root in &log_roots {
        let user_dir = root.join("Logs").join("Script").join("User");
        if !user_dir.is_dir() || !seen_papyrus_user_dirs.insert(canonical_or_self(&user_dir)) {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&user_dir) {
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".0.log"))
                })
                .collect();
            files.sort();
            for uf in files {
                if !is_fresh(mtime_utc(&uf), freshness_anchor) {
                    continue;
                }
                let Some(fname) = uf.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let key = fname.to_ascii_lowercase();
                if copied_papyrus_user.contains(&key) {
                    continue;
                }
                let rel = format!("papyrus_user_logs/{}", fname);
                if copy_redacted_log(&mut manifest_files, &mut redacted_count, &uf, &rel).is_ok() {
                    copied_papyrus_user.insert(key);
                }
            }
        }
    }

    // 5b. Capture fresh StarfieldConsoleHistory.log
    if let Some(ch_path) = pick_freshest_existing_any(&["StarfieldConsoleHistory.log"]) {
        if is_fresh(mtime_utc(&ch_path), freshness_anchor) {
            let _ = copy_redacted_log(
                &mut manifest_files,
                &mut redacted_count,
                &ch_path,
                "misc_logs/StarfieldConsoleHistory.log",
            );
        }
    }

    // Copy crash logs & filter benign CrashHandler-only _crash.log
    let mut real_crash_count = 0usize;
    let mut benign_crash_count = 0usize;
    if !recent_crash_logs.is_empty() {
        let crash_out = session_dir.join("crash_logs");
        fs::create_dir_all(&crash_out)?;
        for cl in &recent_crash_logs {
            if let Ok(raw) = read_tail_utf8(cl, 524_288) {
                let fname = cl.file_name().and_then(|n| n.to_str()).unwrap_or("crash.log");
                let non_empty: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
                let is_benign = fname.eq_ignore_ascii_case("_crash.log")
                    && !non_empty.is_empty()
                    && non_empty
                        .iter()
                        .all(|l| l.trim().starts_with("CrashHandler installed"));
                if is_benign {
                    benign_crash_count += 1;
                    continue;
                }
                real_crash_count += 1;
                let san = redact_text(&raw, &cfg.privacy);
                let rel = format!("crash_logs/{}", fname);
                fs::write(session_dir.join(&rel), &san.text)?;
                record_file(&mut manifest_files, &mut redacted_count, &rel, &cl.to_string_lossy(), san.redacted);
            }
        }
        if real_crash_count == 0 {
            let _ = fs::remove_dir(&crash_out);
        }
    }

    // Associate session media (tool-agnostic capture folder scan)
    let mut all_media_dirs = env.media_dirs.clone();
    for d in &cfg.media.watch_dirs {
        if !all_media_dirs.contains(d) {
            all_media_dirs.push(d.clone());
        }
    }
    let media_start = req.session_start_utc.unwrap_or_else(|| now_utc - Duration::minutes(30));
    let media_attachments: Vec<MediaAttachment> = collect_session_media(
        &session_dir,
        &all_media_dirs,
        media_start,
        now_utc,
        &cfg.media,
        scrub,
    );

    // Write SESSION_SUMMARY.md
    let mut summary_lines = vec![
        format!("# Starfield Session Summary - {}", session_id),
        format!(
            "- Collected (local 24h): {} | Trigger: {}",
            now_local.format("%Y-%m-%d %H:%M:%S"),
            req.trigger_source
        ),
        format!(
            "- Platform: {} | Mod Manager: {} {}",
            env.platform_tag,
            layout.mod_manager.label(),
            layout
                .active_profile
                .as_deref()
                .map(|p| format!("(profile: {})", p))
                .unwrap_or_default()
        ),
        format!(
            "- Starfield.exe version: {}",
            if env_info.snapshot.starfield_exe_version.is_empty() {
                "unknown"
            } else {
                &env_info.snapshot.starfield_exe_version
            }
        ),
        format!(
            "- Environment fingerprint: `{}` (changed since last session: {})",
            env_info.fingerprint,
            env_diff_obj.is_some()
        ),
        format!(
            "- Plugins.txt entries: {} | Data plugins: {} | SFSE DLLs: {} | Tracked loose files: {}",
            env_info.snapshot.plugins_txt_entries.len(),
            env_info.snapshot.data_plugin_files.len(),
            env_info.snapshot.sfse_dll_plugins.len(),
            env_info.snapshot.loose_tracked_files.len()
        ),
    ];

    if !req.watched_process_states.is_empty() {
        let proc_summary: Vec<String> = req
            .watched_process_states
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect();
        summary_lines.push(format!("- Watched processes: {}", proc_summary.join(", ")));
    }

    let benign_note = if benign_crash_count > 0 {
        format!(" ({} benign CrashHandler startup log ignored)", benign_crash_count)
    } else {
        String::new()
    };
    summary_lines.push(format!("- Crash logs captured: {}{}", real_crash_count, benign_note));
    if let Some((ref fname, ref err_lines)) = sfse_loader_summary {
        summary_lines.push(format!(
            "- SFSE loader ({}): {} plugin load errors",
            fname,
            err_lines.len()
        ));
        for line in err_lines.iter().take(10) {
            summary_lines.push(format!("  - {}", line));
        }
        if err_lines.len() > 10 {
            summary_lines.push(format!(
                "  - ... (+{} more in sfse_logs/{})",
                err_lines.len() - 10,
                fname
            ));
        }
    }
    summary_lines.push(papyrus_summary_line);
    summary_lines.push(format!("- Associated media items: {}", media_attachments.len()));
    if !skipped_stale.is_empty() {
        summary_lines.push(format!(
            "- Skipped stale/disabled logs: {} (see MANIFEST.json)",
            skipped_stale.len()
        ));
    }
    summary_lines.push(String::new());
    summary_lines.push("## Evidence Notice".to_string());
    summary_lines.push(
        "This snapshot is raw runtime telemetry. Crash stack mentions and single-session Papyrus warnings often include harmless bystanders; corroborate across sessions before blaming a specific mod."
            .to_string(),
    );

    fs::write(
        session_dir.join("SESSION_SUMMARY.md"),
        summary_lines.join("\n") + "\n",
    )?;
    record_file(&mut manifest_files, &mut redacted_count, "SESSION_SUMMARY.md", "computed", false);

    // Write ENVIRONMENT.md
    let env_md = [
        format!("# Collection Environment - {}", session_id),
        format!("- Timestamp (local 24h): {}", now_local.format("%Y-%m-%d %H:%M:%S")),
        format!("- OS: {} ({})", env.os_name, env.platform_tag),
        format!("- Mod Manager: {}", layout.mod_manager.label()),
        format!(
            "- Game root: {}",
            env.game_root
                .as_ref()
                .map(|p| scrub_path_display(&p.to_string_lossy(), scrub))
                .unwrap_or_else(|| "(not found)".to_string())
        ),
        format!(
            "- Docs root: {}",
            docs_root
                .as_ref()
                .map(|p| scrub_path_display(&p.to_string_lossy(), scrub))
                .unwrap_or_else(|| "(not found)".to_string())
        ),
        format!("- Files collected: {}", manifest_files.len()),
        format!("- Files redacted: {}", redacted_count),
    ]
    .join("\n")
        + "\n";
    fs::write(session_dir.join("ENVIRONMENT.md"), env_md)?;
    record_file(&mut manifest_files, &mut redacted_count, "ENVIRONMENT.md", "computed", false);

    // Write MANIFEST.json
    let manifest_doc = serde_json::json!({
        "session_id": session_id,
        "collected_utc": now_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "trigger_source": req.trigger_source,
        "env_fingerprint": env_info.fingerprint,
        "session_fingerprint": session_fingerprint,
        "crash_count": real_crash_count,
        "papyrus_errors": papyrus_errors,
        "papyrus_logging_enabled": papyrus_logging_enabled,
        "papyrus_status": papyrus_status,
        "watched_processes": req.watched_process_states,
        "media": media_attachments,
        "files": manifest_files,
        "skipped_stale_files": skipped_stale,
        "missing_paths": missing_paths,
    });
    fs::write(
        session_dir.join("MANIFEST.json"),
        serde_json::to_string_pretty(&manifest_doc)?,
    )?;

    // Optional auto-zip on exit
    let auto_zip_path = if cfg.export.auto_zip_on_exit {
        let dest = output_root.join("exports").join(format!("{}.zip", session_id));
        create_shareable_zip(
            &output_root,
            &session_id,
            &dest,
            cfg.export.zip_include_media_default,
            cfg.export.zip_scrub_usernames_default,
        )
        .ok()
    } else {
        None
    };

    // Update _state.json
    state.last_session_id = Some(session_id.clone());
    state.last_run_utc = Some(now_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string());
    state.last_session_fingerprint = Some(session_fingerprint);
    state.last_env_fingerprint = Some(env_info.fingerprint.clone());
    state.last_crash_count = real_crash_count;
    state.save(&output_root)?;

    // Apply 3-tier retention / auto-archive / auto-delete / orphan env_snapshot GC
    let retention = apply_retention(&output_root, &cfg.retention, &state.pinned_sessions);

    Ok(CollectOutcome {
        skipped: false,
        skip_reason: None,
        session_id: Some(session_id),
        session_dir: Some(session_dir),
        env_fingerprint: Some(env_info.fingerprint),
        crash_count: real_crash_count,
        papyrus_errors,
        media_count: media_attachments.len(),
        auto_zip_path,
        retention,
    })
}
