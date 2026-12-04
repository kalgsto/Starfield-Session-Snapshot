use crate::config::PrivacyConfig;
use crate::redact::redact_text;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PapyrusSignature {
    pub severity: String,
    pub signature: String,
    pub count: usize,
    pub first_ts: String,
    pub last_ts: String,
    pub top_frame: String,
    pub sample: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptHit {
    pub script: String,
    pub hits: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameHit {
    pub frame: String,
    pub hits: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PapyrusDigest {
    pub redacted: bool,
    pub total_lines: usize,
    pub file_bytes: u64,
    pub first_timestamp: String,
    pub last_timestamp: String,
    pub vm_freeze_count: usize,
    pub vm_thaw_count: usize,
    pub stack_dump_count: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub unique_signatures: usize,
    pub top_signatures: Vec<PapyrusSignature>,
    pub top_scripts: Vec<ScriptHit>,
    pub stack_dump_top_scripts: Vec<FrameHit>,
    pub stack_dump_snippets: Vec<String>,
}

const GENERIC_BASE_SCRIPTS: &[&str] = &[
    "ObjectReference",
    "Actor",
    "Form",
    "Quest",
    "Scene",
    "ReferenceAlias",
    "ScriptObject",
];

const IGNORED_SCRIPT_WORDS: &[&str] = &[
    "object", "objects", "instance", "file", "name", "type", "because", "on", "to", "is", "from",
    "that", "this", "the",
];

pub fn build_papyrus_digest(log_path: &Path, privacy: &PrivacyConfig) -> std::io::Result<PapyrusDigest> {
    let meta = fs::metadata(log_path)?;
    let raw = fs::read_to_string(log_path)?;
    Ok(build_papyrus_digest_from_str(&raw, meta.len(), privacy))
}

pub fn build_papyrus_digest_from_str(
    raw_text: &str,
    file_bytes: u64,
    privacy: &PrivacyConfig,
) -> PapyrusDigest {
    let san = redact_text(raw_text, privacy);
    let lines: Vec<&str> = san.text.lines().collect();
    let total_lines = lines.len();

    let rx_ts = Regex::new(
        r"^\[(\d{2}/\d{2}/\d{4} - \d{2}:\d{2}:\d{2}(?:\.\d+)?[AP]M|\d{2}:\d{2}:\d{2}(?:\.\d+)?)\]\s*(.*)$",
    )
    .unwrap();
    let rx_frame = Regex::new(r"\]\.\s*([A-Za-z0-9_:]+)\.([A-Za-z0-9_]+)\(").unwrap();
    let rx_stack_lead = Regex::new(r"^\s+\[").unwrap();
    let rx_dump_start = Regex::new(
        r"Dumping stack|Suspended stack count|Dumping active stacks|Count of running and suspended stacks is over",
    )
    .unwrap();
    let rx_dump_count =
        Regex::new(r"Dumping stack\s+\d+|Suspended stack count|Dumping active stacks").unwrap();
    let rx_dump_cont = Regex::new(
        r"^\s|^\[|<|Frame|State:|Type:|Return |Has stack|Has unbind|Waiting on|Stack|Script|Function|Flag|Native|IP |param |local |::",
    )
    .unwrap();
    let rx_sev = Regex::new(r"(?i)^(error|warning):\s*(.+)$").unwrap();
    let rx_hex_angle = Regex::new(r"<\(0x[0-9A-Fa-f]+\)>").unwrap();
    let rx_formid = Regex::new(r"\([0-9A-Fa-f]{8}\)").unwrap();
    let rx_hex = Regex::new(r"0x[0-9A-Fa-f]{8,16}").unwrap();
    let rx_item = Regex::new(r"\bItem \d+\b").unwrap();
    let rx_psc = Regex::new(r"([A-Za-z0-9_:]+)\.(?:psc|pex)").unwrap();
    let rx_script_word = Regex::new(r#"(?i)script\s+"?([A-Za-z0-9_:]+)"?"#).unwrap();

    let mut first_ts = String::new();
    let mut last_ts = String::new();
    let mut vm_freeze_count = 0usize;
    let mut vm_thaw_count = 0usize;
    let mut stack_dump_count = 0usize;
    let mut error_count = 0usize;
    let mut warning_count = 0usize;

    let mut sig_map: HashMap<String, PapyrusSignature> = HashMap::new();
    let mut script_counts: HashMap<String, usize> = HashMap::new();
    let mut stack_dump_scripts: HashMap<String, usize> = HashMap::new();
    let mut stack_dump_snippets: Vec<String> = Vec::new();

    let mut in_stack_dump = false;
    let mut current_dump: Vec<String> = Vec::new();
    let mut pending_err_sig_key: Option<String> = None;
    let mut pending_err_needs_script = false;
    let mut in_error_stack = false;

    for line in &lines {
        let (ts, body): (&str, &str) = if let Some(caps) = rx_ts.captures(line) {
            let t = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let b = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            if first_ts.is_empty() {
                first_ts = t.to_string();
            }
            last_ts = t.to_string();
            (t, b)
        } else {
            ("", *line)
        };

        if body.contains("VM is freezing") {
            vm_freeze_count += 1;
        }
        if body.contains("VM is thawing") || body.contains("VM has thawed") {
            vm_thaw_count += 1;
        }

        // Attribute stack frames immediately following an error/warning line
        if in_error_stack {
            if rx_stack_lead.is_match(line) {
                if let Some(fcaps) = rx_frame.captures(body) {
                    let frame_script = &fcaps[1];
                    let frame_func = &fcaps[2];
                    if let Some(ref key) = pending_err_sig_key {
                        if let Some(sig) = sig_map.get_mut(key) {
                            if sig.top_frame.is_empty() {
                                sig.top_frame = format!("{}.{}()", frame_script, frame_func);
                            }
                        }
                    }
                    if pending_err_needs_script
                        && !GENERIC_BASE_SCRIPTS
                            .iter()
                            .any(|g| g.eq_ignore_ascii_case(frame_script))
                    {
                        *script_counts.entry(frame_script.to_string()).or_insert(0) += 1;
                        pending_err_needs_script = false;
                    }
                }
                continue;
            } else {
                in_error_stack = false;
                pending_err_sig_key = None;
                pending_err_needs_script = false;
            }
        } else if pending_err_sig_key.is_some() && body.trim() == "stack:" {
            in_error_stack = true;
            continue;
        } else {
            pending_err_sig_key = None;
            pending_err_needs_script = false;
        }

        if rx_dump_start.is_match(body) {
            if rx_dump_count.is_match(body) {
                stack_dump_count += 1;
            }
            if in_stack_dump && !current_dump.is_empty() && stack_dump_snippets.len() < 5 {
                stack_dump_snippets.push(current_dump.join("\n"));
            }
            in_stack_dump = true;
            current_dump.clear();
            current_dump.push((*line).to_string());
            continue;
        }

        if in_stack_dump {
            if rx_dump_cont.is_match(body) {
                if current_dump.len() < 35 {
                    current_dump.push((*line).to_string());
                }
                if let Some(fcaps) = rx_frame.captures(body) {
                    let key = format!("{}.{}", &fcaps[1], &fcaps[2]);
                    *stack_dump_scripts.entry(key).or_insert(0) += 1;
                }
                continue;
            } else {
                if stack_dump_snippets.len() < 5 && !current_dump.is_empty() {
                    stack_dump_snippets.push(current_dump.join("\n"));
                }
                in_stack_dump = false;
            }
        }

        if let Some(scaps) = rx_sev.captures(body) {
            let severity = scaps[1].to_ascii_lowercase();
            let msg = &scaps[2];
            if severity == "error" {
                error_count += 1;
            } else {
                warning_count += 1;
            }

            let norm = rx_hex_angle.replace_all(msg, "<(0xHEX)>");
            let norm = rx_formid.replace_all(&norm, "(FORMID)");
            let norm = rx_hex.replace_all(&norm, "0xHEX");
            let norm = rx_item.replace_all(&norm, "Item N").into_owned();
            let sig_key = format!("{}: {}", severity, norm);

            let entry = sig_map.entry(sig_key.clone()).or_insert_with(|| PapyrusSignature {
                severity: severity.clone(),
                signature: norm,
                count: 0,
                first_ts: ts.to_string(),
                last_ts: ts.to_string(),
                top_frame: String::new(),
                sample: (*line).to_string(),
            });
            entry.count += 1;
            entry.last_ts = ts.to_string();
            pending_err_sig_key = Some(sig_key);

            let mut matched_script = String::new();
            if let Some(pc) = rx_psc.captures(msg) {
                matched_script = pc[1].to_string();
            } else if let Some(wc) = rx_script_word.captures(msg) {
                let cand = &wc[1];
                if !IGNORED_SCRIPT_WORDS
                    .iter()
                    .any(|w| w.eq_ignore_ascii_case(cand))
                {
                    matched_script = cand.to_string();
                }
            }

            if !matched_script.is_empty() {
                *script_counts.entry(matched_script).or_insert(0) += 1;
                pending_err_needs_script = false;
            } else {
                pending_err_needs_script = true;
            }
        }
    }

    if in_stack_dump && !current_dump.is_empty() && stack_dump_snippets.len() < 5 {
        stack_dump_snippets.push(current_dump.join("\n"));
    }

    let unique_signatures = sig_map.len();
    let mut top_signatures: Vec<PapyrusSignature> = sig_map.into_values().collect();
    top_signatures.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.signature.cmp(&b.signature))
    });
    top_signatures.truncate(80);

    let mut top_scripts: Vec<ScriptHit> = script_counts
        .into_iter()
        .map(|(script, hits)| ScriptHit { script, hits })
        .collect();
    top_scripts.sort_by(|a, b| b.hits.cmp(&a.hits).then_with(|| a.script.cmp(&b.script)));
    top_scripts.truncate(25);

    let mut stack_dump_top_scripts: Vec<FrameHit> = stack_dump_scripts
        .into_iter()
        .map(|(frame, hits)| FrameHit { frame, hits })
        .collect();
    stack_dump_top_scripts.sort_by(|a, b| b.hits.cmp(&a.hits).then_with(|| a.frame.cmp(&b.frame)));
    stack_dump_top_scripts.truncate(25);

    PapyrusDigest {
        redacted: san.redacted,
        total_lines,
        file_bytes,
        first_timestamp: first_ts,
        last_timestamp: last_ts,
        vm_freeze_count,
        vm_thaw_count,
        stack_dump_count,
        error_count,
        warning_count,
        unique_signatures,
        top_signatures,
        top_scripts,
        stack_dump_top_scripts,
        stack_dump_snippets,
    }
}

pub fn render_papyrus_markdown(session_id: &str, d: &PapyrusDigest) -> String {
    let mut out = Vec::new();
    out.push(format!("# Papyrus Digest - {}", session_id));
    out.push(format!(
        "- Source bytes: {} | Lines: {}",
        d.file_bytes, d.total_lines
    ));
    out.push(format!(
        "- Window: {} -> {}",
        d.first_timestamp, d.last_timestamp
    ));
    out.push(format!(
        "- Errors: {} | Warnings: {} | Unique signatures: {}",
        d.error_count, d.warning_count, d.unique_signatures
    ));
    out.push(format!(
        "- VM freezes: {} | VM thaws: {} | Stack dumps: {}",
        d.vm_freeze_count, d.vm_thaw_count, d.stack_dump_count
    ));
    out.push(String::new());
    out.push("## Top Noisiest Scripts".to_string());
    if d.top_scripts.is_empty() {
        out.push("- (None matched)".to_string());
    } else {
        for s in &d.top_scripts {
            out.push(format!("- {}: {}", s.script, s.hits));
        }
    }
    out.push(String::new());
    out.push("## Top Deduplicated Error/Warning Signatures".to_string());
    for sig in &d.top_signatures {
        let frame_note = if sig.top_frame.is_empty() {
            String::new()
        } else {
            format!(" | Frame: {}", sig.top_frame)
        };
        out.push(format!(
            "- [{}] (x{}, {} .. {}){} {}",
            sig.severity.to_ascii_uppercase(),
            sig.count,
            sig.first_ts,
            sig.last_ts,
            frame_note,
            sig.signature
        ));
        out.push(format!("  - Sample: {}", sig.sample));
    }
    if !d.stack_dump_top_scripts.is_empty() {
        out.push(String::new());
        out.push("## Top Script Frames in Stack Dumps".to_string());
        for sf in &d.stack_dump_top_scripts {
            out.push(format!("- {}: {}", sf.frame, sf.hits));
        }
    }
    if !d.stack_dump_snippets.is_empty() {
        out.push(String::new());
        out.push("## Stack Dump Excerpts (First 5)".to_string());
        for snip in &d.stack_dump_snippets {
            out.push("```text".to_string());
            out.push(snip.clone());
            out.push("```".to_string());
        }
    }
    out.join("\n") + "\n"
}
