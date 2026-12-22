use crate::config::CompiledConfig;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivacyVerdict {
    pub blocked: bool,
    pub reasons: Vec<String>,
}

struct BuiltinRules {
    rules: Vec<(&'static str, Regex)>,
}

fn builtin_rules() -> &'static BuiltinRules {
    static RULES: OnceLock<BuiltinRules> = OnceLock::new();
    RULES.get_or_init(|| {
        let defs = vec![
            ("openai_or_sk_key", r"\bsk-[a-zA-Z0-9_-]{20,}\b"),
            ("github_token", r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{25,}\b"),
            ("aws_access_key", r"\bAKIA[0-9A-Z]{16}\b"),
            ("slack_token", r"\bxox[baprs]-[0-9A-Za-z-]{10,}\b"),
            ("google_api_key", r"\bAIza[0-9A-Za-z_-]{30,}\b"),
            ("jwt", r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"),
            ("bearer_token", r"(?i)\bbearer\s+[a-zA-Z0-9._-]{20,}\b"),
            ("email_address", r"\b[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}\b"),
            ("private_ipv4", r"\b(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|192\.168\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[0-1])\.\d{1,3}\.\d{1,3})\b"),
            ("ssn_like", r"\b\d{3}-\d{2}-\d{4}\b"),
            ("credit_card_like", r"\b(?:\d[ -]*?){13,16}\b"),
            ("private_key_header", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
        ];
        let rules = defs
            .into_iter()
            .filter_map(|(name, pat)| Regex::new(pat).ok().map(|re| (name, re)))
            .collect();
        BuiltinRules { rules }
    })
}

pub fn warm_up() {
    let _ = builtin_rules();
}

pub fn check_privacy(query: &str, cfg: &CompiledConfig) -> PrivacyVerdict {
    let mut reasons = Vec::new();

    for (name, re) in &builtin_rules().rules {
        if *name == "credit_card_like" {
            if re.find_iter(query).any(|m| luhn_valid(m.as_str())) {
                reasons.push((*name).to_string());
            }
            continue;
        }
        if *name == "email_address" {
            if re.find_iter(query).any(|m| {
                // Skip git SSH URLs like git@github.com:org/repo
                let after = &query[m.end()..];
                !(m.as_str().starts_with("git@") && after.starts_with(':'))
            }) {
                reasons.push((*name).to_string());
            }
            continue;
        }
        if re.is_match(query) {
            reasons.push((*name).to_string());
        }
    }

    for (idx, re) in cfg.privacy_patterns.iter().enumerate() {
        if re.is_match(query) {
            reasons.push(format!("custom_pattern_{idx}"));
        }
    }

    // Check local-only domain references
    let lower = query.to_lowercase();
    for dom in &cfg.raw.privacy.local_only_domains {
        let suffix = format!(".{}", dom.to_lowercase());
        if lower.contains(&suffix) {
            reasons.push(format!("local_domain:{dom}"));
        }
    }

    // High-entropy token detector (catches arbitrary secrets/API keys)
    let threshold = cfg.raw.privacy.entropy_threshold;
    let min_len = cfg.raw.privacy.entropy_min_len;
    for tok in query.split_whitespace() {
        let clean = tok.trim_matches(|c: char| {
            !c.is_alphanumeric() && c != '_' && c != '-' && c != '=' && c != '+'
        });
        if clean.len() >= min_len && !clean.contains("://") && has_mixed_classes(clean) {
            let h = shannon_entropy(clean);
            if h >= threshold {
                reasons.push(format!("high_entropy_token(H={h:.2})"));
                break;
            }
        }
    }

    PrivacyVerdict {
        blocked: !reasons.is_empty(),
        reasons,
    }
}

fn luhn_valid(s: &str) -> bool {
    let digits: Vec<u32> = s.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let mut sum = 0u32;
    for (i, &d) in digits.iter().rev().enumerate() {
        let val = if i % 2 == 1 {
            let x = d * 2;
            if x > 9 {
                x - 9
            } else {
                x
            }
        } else {
            d
        };
        sum += val;
    }
    sum.is_multiple_of(10)
}

fn has_mixed_classes(s: &str) -> bool {
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            has_upper = true;
        } else if c.is_ascii_lowercase() {
            has_lower = true;
        } else if c.is_ascii_digit() {
            has_digit = true;
        }
    }
    (has_upper as u8 + has_lower as u8 + has_digit as u8) >= 2
}

pub fn shannon_entropy(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    let mut freq: HashMap<char, usize> = HashMap::new();
    let mut len = 0usize;
    for c in s.chars() {
        *freq.entry(c).or_insert(0) += 1;
        len += 1;
    }
    let total = len as f64;
    let mut entropy = 0.0;
    for count in freq.values() {
        let p = *count as f64 / total;
        entropy -= p * p.log2();
    }
    entropy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn detects_api_keys_and_emails() {
        let cfg = CompiledConfig::compile(Config::default()).unwrap();
        assert!(check_privacy("debug sk-1234567890abcdefghij12345", &cfg).blocked);
        assert!(check_privacy("email alice@example.com about deploy", &cfg).blocked);
        assert!(check_privacy("ssh 192.168.1.42", &cfg).blocked);
        assert!(check_privacy("check api.corp.internal status", &cfg).blocked);
        assert!(!check_privacy("tokio spawn async task rust", &cfg).blocked);
    }

    #[test]
    fn allows_git_ssh_and_non_luhn_numbers() {
        let cfg = CompiledConfig::compile(Config::default()).unwrap();
        // SSH git URL must not trigger email_address
        assert!(!check_privacy("git@github.com:org/repo", &cfg).blocked);
        // Random 13-digit unix ms timestamp (not Luhn-valid) must not block
        assert!(!check_privacy("error at 1700000000001", &cfg).blocked);
        // Valid Luhn test card (4111...) must block
        assert!(check_privacy("4111 1111 1111 1111", &cfg).blocked);
    }
}
