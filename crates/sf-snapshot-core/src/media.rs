use crate::config::MediaConfig;
use crate::redact::scrub_path_display;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use walkdir::WalkDir;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaAttachment {
    pub kind: String, // "screenshot" | "video" | "video_clip"
    pub file_name: String,
    pub stored_relative_path: Option<String>,
    pub source_path: String,
    pub bytes: u64,
    pub mtime_utc: String,
    pub mode: String, // "copied" | "linked" | "sliced"
}

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp"];
const VIDEO_EXTS: &[&str] = &["mp4", "mkv", "webm", "mov", "avi"];

fn is_starfield_dedicated_dir(dir: &Path) -> bool {
    let low = dir.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
    low.contains("/1716740/")
        || low.ends_with("/1716740")
        || low.contains("/starfield/")
        || low.ends_with("/starfield")
}

fn matches_filename_keywords(file_name: &str, keywords: &[String]) -> bool {
    if keywords.is_empty() {
        return true;
    }
    let low = file_name.to_ascii_lowercase();
    keywords
        .iter()
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .any(|k| low.contains(&k))
}

fn classify_ext(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if IMAGE_EXTS.contains(&ext.as_str()) {
        Some("screenshot")
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        Some("video")
    } else {
        None
    }
}

fn resolve_ffmpeg(cfg: &MediaConfig) -> Option<PathBuf> {
    if let Some(ref p) = cfg.ffmpeg_path {
        if p.exists() {
            return Some(p.clone());
        }
    }
    let bin = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if Command::new(bin).arg("-version").output().is_ok() {
        return Some(PathBuf::from(bin));
    }
    None
}

fn try_slice_video_ffmpeg(
    ffmpeg: &Path,
    src_video: &Path,
    clips_dir: &Path,
    target_mb: u64,
) -> Vec<PathBuf> {
    if fs::create_dir_all(clips_dir).is_err() {
        return Vec::new();
    }
    let stem = src_video
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let seg_pattern = clips_dir.join(format!("{}_part_%03d.mp4", stem));
    // 720p 30fps ~1.6 Mbps + 96k AAC -> ~35s segments stay cleanly under 8 MB
    let seg_secs = ((target_mb.max(4) * 8) / 2).clamp(15, 60).to_string();

    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(src_video)
        .args([
            "-vf",
            "scale=-2:min(720\\,ih)",
            "-r",
            "30",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-b:v",
            "1400k",
            "-maxrate",
            "1600k",
            "-bufsize",
            "3200k",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-f",
            "segment",
            "-segment_time",
            &seg_secs,
            "-reset_timestamps",
            "1",
        ])
        .arg(&seg_pattern)
        .status();

    if !matches!(status, Ok(s) if s.success()) {
        return Vec::new();
    }

    let mut parts: Vec<PathBuf> = fs::read_dir(clips_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&format!("{}_part_", stem)) && n.ends_with(".mp4"))
        })
        .collect();
    parts.sort();
    parts
}

pub fn collect_session_media(
    session_dir: &Path,
    watch_dirs: &[PathBuf],
    session_start_utc: DateTime<Utc>,
    session_end_utc: DateTime<Utc>,
    cfg: &MediaConfig,
    scrub_usernames: bool,
) -> Vec<MediaAttachment> {
    if !cfg.enabled || watch_dirs.is_empty() {
        return Vec::new();
    }

    let window_start = session_start_utc - Duration::seconds(5);
    let window_end = session_end_utc + Duration::seconds(cfg.post_exit_grace_seconds as i64);
    let max_copy_bytes = cfg.copy_videos_under_mb * 1024 * 1024;
    let ffmpeg = if cfg.ffmpeg_slice_enabled {
        resolve_ffmpeg(cfg)
    } else {
        None
    };

    let mut attachments = Vec::new();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    let media_out = session_dir.join("media");
    let max_depth = if cfg.scan_subfolders { 3 } else { 1 };
    let target_slice_bytes = cfg.ffmpeg_target_mb.max(4) * 1024 * 1024;

    for dir in watch_dirs {
        if !dir.exists() {
            continue;
        }
        let needs_name_filter =
            cfg.filter_shared_folders_by_game_name && !is_starfield_dedicated_dir(dir);
        for entry in WalkDir::new(dir).max_depth(max_depth).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path().to_path_buf();
            if needs_name_filter {
                let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !matches_filename_keywords(fname, &cfg.filename_keywords) {
                    continue;
                }
            }
            let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if !seen_files.insert(canon) {
                continue;
            }
            let Some(kind) = classify_ext(&p) else {
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            let mtime_dt: DateTime<Utc> = modified.into();
            if mtime_dt < window_start || mtime_dt > window_end {
                continue;
            }

            let file_name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("media")
                .to_string();
            let bytes = meta.len();
            let src_display = scrub_path_display(&p.to_string_lossy(), scrub_usernames);
            let mtime_str = mtime_dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();

            if kind == "screenshot" && cfg.copy_screenshots {
                if fs::create_dir_all(&media_out).is_ok() {
                    let dest = media_out.join(&file_name);
                    if fs::copy(&p, &dest).is_ok() {
                        attachments.push(MediaAttachment {
                            kind: kind.to_string(),
                            file_name: file_name.clone(),
                            stored_relative_path: Some(format!("media/{}", file_name)),
                            source_path: src_display,
                            bytes,
                            mtime_utc: mtime_str,
                            mode: "copied".to_string(),
                        });
                        continue;
                    }
                }
            }

            if kind == "video" {
                // If user enabled FFmpeg slicing and video exceeds target clip size, slice first
                if bytes > target_slice_bytes {
                    if let Some(ref ff) = ffmpeg {
                        let clips_dir = media_out.join("clips");
                        let parts = try_slice_video_ffmpeg(ff, &p, &clips_dir, cfg.ffmpeg_target_mb);
                        if !parts.is_empty() {
                            for part in parts {
                                if let (Some(pname), Ok(pmeta)) =
                                    (part.file_name().and_then(|n| n.to_str()), fs::metadata(&part))
                                {
                                    attachments.push(MediaAttachment {
                                        kind: "video_clip".to_string(),
                                        file_name: pname.to_string(),
                                        stored_relative_path: Some(format!("media/clips/{}", pname)),
                                        source_path: src_display.clone(),
                                        bytes: pmeta.len(),
                                        mtime_utc: mtime_str.clone(),
                                        mode: "sliced".to_string(),
                                    });
                                }
                            }
                            continue;
                        }
                    }
                }
                if bytes <= max_copy_bytes {
                    if fs::create_dir_all(&media_out).is_ok() {
                        let dest = media_out.join(&file_name);
                        if fs::copy(&p, &dest).is_ok() {
                            attachments.push(MediaAttachment {
                                kind: kind.to_string(),
                                file_name: file_name.clone(),
                                stored_relative_path: Some(format!("media/{}", file_name)),
                                source_path: src_display,
                                bytes,
                                mtime_utc: mtime_str,
                                mode: "copied".to_string(),
                            });
                            continue;
                        }
                    }
                }
            }

            // Default fallback: metadata link without duplicating large files
            attachments.push(MediaAttachment {
                kind: kind.to_string(),
                file_name,
                stored_relative_path: None,
                source_path: src_display,
                bytes,
                mtime_utc: mtime_str,
                mode: "linked".to_string(),
            });
        }
    }

    attachments.sort_by(|a, b| a.mtime_utc.cmp(&b.mtime_utc).then_with(|| a.file_name.cmp(&b.file_name)));
    attachments
}

/// Manually attach a screenshot or clip to an existing session directory (used by GUI drag-and-drop / picker).
pub fn attach_media_file(session_dir: &Path, source_file: &Path) -> std::io::Result<PathBuf> {
    let media_dir = session_dir.join("media");
    fs::create_dir_all(&media_dir)?;
    let name = source_file
        .file_name()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid filename"))?;
    let dest = media_dir.join(name);
    fs::copy(source_file, &dest)?;
    Ok(dest)
}
