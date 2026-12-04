use crate::config::PrivacyConfig;
use regex::{Captures, Regex};
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct RedactionResult {
    pub text: String,
    pub redacted: bool,
}

struct SecretPatterns {
    key_value: Regex,
    tokens: Vec<Regex>,
    user_paths: Vec<Regex>,
}

fn patterns() -> &'static SecretPatterns {
    static PATS: OnceLock<SecretPatterns> = OnceLock::new();
    PATS.get_or_init(|| SecretPatterns {
        key_value: Regex::new(
            r#"(?im)^(\s*(?:"|')?(?:api[_-]?key|access[_-]?token|refresh[_-]?token|client[_-]?secret|private[_-]?key|x-api-key|authorization|password|passwd|secret|token|cookie|bearer)(?:"|')?\s*[:=]\s*)(.+)$"#,
        )
        .expect("valid key_value regex"),
        tokens: vec![
            Regex::new(r"AIza[0-9A-Za-z\-_]{35}").unwrap(),
            Regex::new(r"ya29\.[0-9A-Za-z\-_]+").unwrap(),
            Regex::new(r"sk-[A-Za-z0-9\-_]{20,}").unwrap(),
            Regex::new(r"ghp_[0-9A-Za-z]{36}").unwrap(),
            Regex::new(r"github_pat_[0-9A-Za-z_]{22,}").unwrap(),
            Regex::new(r"(?i)Bearer\s+[A-Za-z0-9\-\._~\+\/]+=*").unwrap(),
        ],
        user_paths: vec![
            Regex::new(r"(?i)([A-Z]:\\Users\\)([^\\\r\n\t /]+)").unwrap(),
            Regex::new(r"(?i)([A-Z]:/Users/)([^/\r\n\t \\]+)").unwrap(),
            Regex::new(r"(/home/)([^/\r\n\t \\]+)").unwrap(),
            Regex::new(r"(/Users/)([^/\r\n\t \\]+)").unwrap(),
        ],
    })
}

pub fn redact_text(input: &str, privacy: &PrivacyConfig) -> RedactionResult {
    if input.is_empty() {
        return RedactionResult {
            text: String::new(),
            redacted: false,
        };
    }

    let pats = patterns();
    let mut out = pats
        .key_value
        .replace_all(input, |caps: &Captures| {
            let val = caps[2].trim();
            if val.is_empty() || val == "\"\"" || val == "''" || val == "<REDACTED>" {
                caps[0].to_string()
            } else {
                format!("{}<REDACTED>", &caps[1])
            }
        })
        .into_owned();

    for rx in &pats.tokens {
        out = rx.replace_all(&out, "<REDACTED>").into_owned();
    }

    if privacy.scrub_usernames {
        for rx in &pats.user_paths {
            out = rx.replace_all(&out, "${1}<USER>").into_owned();
        }
        if let Ok(user) = std::env::var("USERNAME").or_else(|_| std::env::var("USER")) {
            let trimmed = user.trim();
            if trimmed.len() >= 3 {
                // Only scrub standalone path/home occurrences to avoid corrupting unrelated words
                let win_seg = format!("\\{}\\", trimmed);
                let unix_seg = format!("/{}/", trimmed);
                out = out.replace(&win_seg, "\\<USER>\\");
                out = out.replace(&unix_seg, "/<USER>/");
            }
        }
    }

    for term in &privacy.extra_redact_terms {
        let t = term.trim();
        if !t.is_empty() {
            out = out.replace(t, "<REDACTED>");
        }
    }

    let redacted = out != input;
    RedactionResult { text: out, redacted }
}

pub fn scrub_path_display(path: &str, scrub_usernames: bool) -> String {
    if !scrub_usernames {
        return path.to_string();
    }
    let cfg = PrivacyConfig {
        scrub_usernames: true,
        extra_redact_terms: Vec::new(),
    };
    redact_text(path, &cfg).text
}
