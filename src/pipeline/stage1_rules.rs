use crate::config::{render_url_template, CompiledConfig};
use crate::importers::bookmarks::BookmarkItem;
use crate::store::{normalize_query, Store};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Stage1Hit {
    pub reason: &'static str,
    pub route_id: String,
    pub url: String,
    pub rewritten_query: Option<String>,
    #[allow(dead_code)]
    pub score: Option<u32>,
}

pub fn run(
    raw_query: &str,
    cfg: &CompiledConfig,
    store: &Store,
    bookmarks: &[BookmarkItem],
) -> Option<Stage1Hit> {
    let q = raw_query.trim();
    if q.is_empty() {
        return None;
    }
    let norm = normalize_query(q);

    // 1. SQLite exact/correction cache
    if let Some(hit) = store.lookup_cache(&norm) {
        return Some(Stage1Hit {
            reason: "exact_cache",
            route_id: hit.route_id,
            url: hit.target_url,
            rewritten_query: hit.rewritten_query,
            score: None,
        });
    }

    // 2. Exact route alias (e.g. "linear" -> linear fallback_url)
    if let Some(&idx) = cfg.alias_to_route.get(&norm) {
        let route = &cfg.raw.routes[idx];
        let url = route
            .fallback_url
            .clone()
            .unwrap_or_else(|| render_url_template(&route.url_template, q, &HashMap::new()));
        return Some(Stage1Hit {
            reason: "exact_alias",
            route_id: route.id.clone(),
            url,
            rewritten_query: None,
            score: None,
        });
    }

    // 3. Regex routes with named capture groups
    for pat in &cfg.patterns {
        if let Some(caps) = pat.regex.captures(q) {
            let route = &cfg.raw.routes[pat.route_idx];
            let mut named = HashMap::new();
            for name in pat.regex.capture_names().flatten() {
                if let Some(m) = caps.name(name) {
                    named.insert(name.to_string(), m.as_str().to_string());
                }
            }
            let url = render_url_template(&route.url_template, q, &named);
            return Some(Stage1Hit {
                reason: "regex_route",
                route_id: route.id.clone(),
                url,
                rewritten_query: None,
                score: None,
            });
        }
    }

    // 4. High-confidence exact bookmark match (title equals query)
    if let Some(bm) = bookmarks.iter().find(|b| b.title_lower == norm) {
        return Some(Stage1Hit {
            reason: "exact_bookmark",
            route_id: format!("bookmark:{}", bm.browser),
            url: bm.url.clone(),
            rewritten_query: None,
            score: None,
        });
    }

    // 5. Fuzzy bookmark match only for explicit short navigation queries (single word or 2 words with high score)
    let word_count = q.split_whitespace().count();
    if word_count <= 2 && q.len() >= 3 && !bookmarks.is_empty() {
        let mut matcher = Matcher::new(NucleoConfig::DEFAULT);
        let pattern = Pattern::parse(&norm, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = Vec::new();
        let mut best: Option<(u32, &BookmarkItem)> = None;
        for bm in bookmarks {
            let hay = Utf32Str::new(&bm.title, &mut buf);
            if let Some(score) = pattern.score(hay, &mut matcher) {
                if best.map_or(true, |(bs, _)| score > bs) {
                    best = Some((score, bm));
                }
            }
        }
        // Threshold keeps false positives near zero while matching typos on direct bookmark names
        let min_score = (q.len() as u32 * 16).max(60);
        if let Some((score, bm)) = best {
            let ratio = bm.title_lower.len() as f32 / q.len().max(1) as f32;
            if score >= min_score && ratio <= 2.2 {
                return Some(Stage1Hit {
                    reason: "fuzzy_bookmark",
                    route_id: format!("bookmark:{}", bm.browser),
                    url: bm.url.clone(),
                    rewritten_query: None,
                    score: Some(score),
                });
            }
        }
    }

    None
}

pub fn fuzzy_suggestions(
    prefix: &str,
    cfg: &CompiledConfig,
    bookmarks: &[BookmarkItem],
    limit: usize,
) -> Vec<(String, String)> {
    let norm = normalize_query(prefix);
    if norm.is_empty() {
        return Vec::new();
    }
    let mut matcher = Matcher::new(NucleoConfig::DEFAULT);
    let pattern = Pattern::parse(&norm, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let mut scored: Vec<(u32, String, String)> = Vec::new();

    for r in &cfg.raw.routes {
        if let Some(b) = r.bangs.first() {
            let label = format!("!{b} — {}", r.name);
            let hay = Utf32Str::new(&label, &mut buf);
            if let Some(s) = pattern.score(hay, &mut matcher) {
                scored.push((s + 10, format!("!{b} "), r.name.clone()));
            }
        }
    }

    for bm in bookmarks.iter().take(4000) {
        let hay = Utf32Str::new(&bm.title, &mut buf);
        if let Some(s) = pattern.score(hay, &mut matcher) {
            scored.push((s, bm.title.clone(), bm.url.clone()));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, text, desc)| (text, desc))
        .collect()
}
