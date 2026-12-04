use crate::config::PrivacyConfig;
use crate::redact::redact_text;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ParsedIni {
    pub sections: BTreeMap<String, BTreeMap<String, String>>,
    pub redacted: bool,
}

pub fn parse_filtered_ini(
    path: &Path,
    allowed_sections: &[&str],
    privacy: &PrivacyConfig,
) -> Option<ParsedIni> {
    let raw = fs::read_to_string(path).ok()?;
    let san = redact_text(&raw, privacy);
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current = "_ROOT_".to_string();

    for line in san.text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2 {
            current = trimmed[1..trimmed.len() - 1].trim().to_string();
            continue;
        }
        if !allowed_sections.is_empty()
            && !allowed_sections
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&current))
        {
            continue;
        }
        if let Some(eq_idx) = trimmed.find('=') {
            let k = trimmed[..eq_idx].trim();
            let v = trimmed[eq_idx + 1..].trim();
            if !k.is_empty() {
                sections
                    .entry(current.clone())
                    .or_default()
                    .insert(k.to_string(), v.to_string());
            }
        }
    }

    Some(ParsedIni {
        sections,
        redacted: san.redacted,
    })
}

pub fn parse_engine_fixes_crash_dir(sef_ini_path: &Path, game_root: Option<&Path>) -> Option<PathBuf> {
    let raw = fs::read_to_string(sef_ini_path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('#') {
            continue;
        }
        if let Some(eq_idx) = trimmed.find('=') {
            let key = trimmed[..eq_idx].trim();
            if key.eq_ignore_ascii_case("sDetailedCrashLoggerSaveLocation") {
                let val_raw = trimmed[eq_idx + 1..].trim();
                let val = val_raw
                    .split([';', '#'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'');
                if val.is_empty() {
                    return None;
                }
                let p = PathBuf::from(val);
                if p.is_absolute() {
                    return Some(p);
                }
                if let Some(gr) = game_root {
                    return Some(gr.join(p));
                }
                return Some(p);
            }
        }
    }
    None
}
