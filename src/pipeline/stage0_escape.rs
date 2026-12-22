use crate::config::{render_url_template, CompiledConfig};
use crate::importers::bangs::BangMap;
use std::collections::HashMap;
use url::Url;

#[derive(Debug, Clone)]
pub struct Stage0Hit {
    pub reason: &'static str,
    pub route_id: String,
    pub url: String,
    pub clean_query: String,
}

pub fn run(raw_query: &str, cfg: &CompiledConfig, bangs: &BangMap) -> Option<Stage0Hit> {
    let q = raw_query.trim();
    if q.is_empty() {
        return None;
    }

    let search_prefix = &cfg.raw.escape_hatches.force_search_prefix;
    let ai_suffix = &cfg.raw.escape_hatches.force_ai_suffix;
    let bang_prefix = &cfg.raw.escape_hatches.bang_prefix;

    // 1. Force default web search escape hatch (\ prefix)
    if !search_prefix.is_empty() && q.starts_with(search_prefix.as_str()) {
        let clean = q[search_prefix.len()..].trim();
        let route = cfg.default_web_route();
        let url = if clean.is_empty() {
            route
                .fallback_url
                .clone()
                .unwrap_or_else(|| render_url_template(&route.url_template, "", &HashMap::new()))
        } else {
            render_url_template(&route.url_template, clean, &HashMap::new())
        };
        return Some(Stage0Hit {
            reason: "force_search_escape",
            route_id: route.id.clone(),
            url,
            clean_query: clean.to_string(),
        });
    }

    // 2. Direct URL / localhost / internal TLD passthrough
    if let Some(url) = detect_direct_url(q, &cfg.raw.privacy.local_only_domains) {
        return Some(Stage0Hit {
            reason: "direct_url",
            route_id: "direct_url".to_string(),
            url,
            clean_query: q.to_string(),
        });
    }

    // 3. Bang anywhere (first or last token)
    if !bang_prefix.is_empty() {
        if let Some((bang, remainder)) = extract_bang(q, bang_prefix) {
            let bang_lc = bang.to_lowercase();

            // Check user-configured route bangs first
            if let Some(&idx) = cfg.bang_to_route.get(&bang_lc) {
                let route = &cfg.raw.routes[idx];
                let url = if remainder.is_empty() {
                    route.fallback_url.clone().unwrap_or_else(|| {
                        render_url_template(&route.url_template, "", &HashMap::new())
                    })
                } else {
                    render_url_template(&route.url_template, &remainder, &HashMap::new())
                };
                return Some(Stage0Hit {
                    reason: "config_bang",
                    route_id: route.id.clone(),
                    url,
                    clean_query: remainder,
                });
            }

            // Check imported DDG/Unduck bang map
            if let Some(entry) = bangs.get(&bang_lc) {
                let url = if remainder.is_empty() {
                    entry.base_url()
                } else {
                    entry.format_url(&remainder)
                };
                return Some(Stage0Hit {
                    reason: "imported_bang",
                    route_id: format!("bang:{bang_lc}"),
                    url,
                    clean_query: remainder,
                });
            }
        }
    }

    // 4. Trailing AI escape hatch (? suffix)
    if !ai_suffix.is_empty() && q.ends_with(ai_suffix.as_str()) {
        // Avoid treating standalone "?", bare domains, or URLs with query strings as AI hatch
        if q.len() > ai_suffix.len() {
            let clean = q[..q.len() - ai_suffix.len()].trim();
            let looks_like_url = !clean.contains(' ')
                && (clean.contains('/') || clean.contains('.'))
                && !clean.ends_with('.');
            if !clean.is_empty() && !looks_like_url {
                let route = cfg.default_ai_route();
                let url = render_url_template(&route.url_template, clean, &HashMap::new());
                return Some(Stage0Hit {
                    reason: "force_ai_escape",
                    route_id: route.id.clone(),
                    url,
                    clean_query: clean.to_string(),
                });
            }
        }
    }

    None
}

fn extract_bang(q: &str, prefix: &str) -> Option<(String, String)> {
    let tokens: Vec<&str> = q.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    let first = tokens[0];
    if first.starts_with(prefix) && first.len() > prefix.len() {
        let bang = &first[prefix.len()..];
        if bang.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            let rest = tokens[1..].join(" ");
            return Some((bang.to_string(), rest));
        }
    }
    if tokens.len() > 1 {
        let last = tokens[tokens.len() - 1];
        if last.starts_with(prefix) && last.len() > prefix.len() {
            let bang = &last[prefix.len()..];
            if bang.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                let rest = tokens[..tokens.len() - 1].join(" ");
                return Some((bang.to_string(), rest));
            }
        }
    }
    None
}

fn detect_direct_url(q: &str, local_tlds: &[String]) -> Option<String> {
    if q.contains(' ') {
        return None;
    }
    if (q.starts_with("http://") || q.starts_with("https://")) && Url::parse(q).is_ok() {
        return Some(q.to_string());
    }
    if q.starts_with("localhost")
        && (q == "localhost" || q.starts_with("localhost:") || q.starts_with("localhost/"))
    {
        return Some(format!("http://{q}"));
    }
    if q.starts_with("127.0.0.1")
        && (q == "127.0.0.1" || q.starts_with("127.0.0.1:") || q.starts_with("127.0.0.1/"))
    {
        return Some(format!("http://{q}"));
    }
    // Check user-defined internal TLDs like app.local, grafana.internal
    if let Some((host, _)) = q.split_once('/').or(Some((q, ""))) {
        let host_no_port = host.split(':').next().unwrap_or(host);
        if let Some((_, tld)) = host_no_port.rsplit_once('.') {
            if local_tlds.iter().any(|t| t.eq_ignore_ascii_case(tld)) {
                return Some(format!("http://{q}"));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn bang_start_and_end_work() {
        let cfg = CompiledConfig::compile(Config::default()).unwrap();
        let bangs = BangMap::default();
        let a = run("!gh tokio-rs/tokio", &cfg, &bangs).unwrap();
        assert_eq!(a.route_id, "github");
        assert!(a.url.contains("tokio-rs%2Ftokio"));

        let b = run("rust async !rs", &cfg, &bangs).unwrap();
        assert_eq!(b.route_id, "docs_rs");
        assert!(b.url.contains("rust%20async"));
    }

    #[test]
    fn escape_hatches_work() {
        let cfg = CompiledConfig::compile(Config::default()).unwrap();
        let bangs = BangMap::default();
        let s = run("\\!gh rust", &cfg, &bangs).unwrap();
        assert_eq!(s.route_id, "google");
        let a = run("why is sky blue?", &cfg, &bangs).unwrap();
        assert_eq!(a.route_id, "perplexity");
        let d = run("localhost:3000/dashboard", &cfg, &bangs).unwrap();
        assert_eq!(d.url, "http://localhost:3000/dashboard");
    }

    #[test]
    fn bare_domain_with_question_mark_not_forced_ai() {
        let cfg = CompiledConfig::compile(Config::default()).unwrap();
        let bangs = BangMap::default();
        assert!(run("example.com/search?", &cfg, &bangs).is_none());
    }
}
