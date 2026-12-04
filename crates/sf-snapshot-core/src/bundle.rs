use crate::config::PrivacyConfig;
use crate::redact::redact_text;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const TEXT_EXTS: &[&str] = &["md", "txt", "json", "log", "ini", "toml", "csv"];

fn is_text_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| TEXT_EXTS.contains(&e.as_str()))
}

/// Package an active session directory (plus its linked env_snapshot) into a clean, shareable .zip file.
pub fn create_shareable_zip(
    output_root: &Path,
    session_id: &str,
    dest_zip: &Path,
    include_media: bool,
    scrub_usernames: bool,
) -> std::io::Result<PathBuf> {
    let session_dir = output_root.join("sessions").join(session_id);
    if !session_dir.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Session folder not found: {}", session_dir.display()),
        ));
    }

    if let Some(parent) = dest_zip.parent() {
        fs::create_dir_all(parent)?;
    }

    let file = File::create(dest_zip)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let privacy = PrivacyConfig {
        scrub_usernames,
        extra_redact_terms: Vec::new(),
    };

    let mut env_fingerprint: Option<String> = None;

    for entry in WalkDir::new(&session_dir).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(&session_dir) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !include_media && rel_str.starts_with("media/") {
            continue;
        }

        if rel_str == "MANIFEST.json" {
            if let Ok(raw) = fs::read_to_string(entry.path()) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    env_fingerprint = val
                        .get("env_fingerprint")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                }
            }
        }

        let zip_entry_name = format!("{}/{}", session_id, rel_str);
        zip.start_file(&zip_entry_name, opts)?;

        if is_text_file(entry.path()) {
            let raw = fs::read_to_string(entry.path())?;
            let final_text = if scrub_usernames {
                redact_text(&raw, &privacy).text
            } else {
                raw
            };
            zip.write_all(final_text.as_bytes())?;
        } else {
            let mut f = File::open(entry.path())?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            zip.write_all(&buf)?;
        }
    }

    // Include the matching env_snapshot JSON so the bundle is 100% self-contained
    if let Some(fp) = env_fingerprint {
        let env_snap = output_root
            .join("env_snapshots")
            .join(format!("env_{}.json", fp));
        if env_snap.exists() {
            let raw = fs::read_to_string(&env_snap)?;
            let final_text = if scrub_usernames {
                redact_text(&raw, &privacy).text
            } else {
                raw
            };
            zip.start_file(format!("{}/env_{}.json", session_id, fp), opts)?;
            zip.write_all(final_text.as_bytes())?;
        }
    }

    zip.finish()?;
    Ok(dest_zip.to_path_buf())
}
