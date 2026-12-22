pub mod privacy;
pub mod stage0_escape;
pub mod stage1_rules;
pub mod stage2_embed;
pub mod stage3_llm;

use crate::config::{render_url_template, CompiledConfig};
use crate::importers::bangs::BangMap;
use crate::importers::bookmarks::BookmarkItem;
use crate::store::Store;
use privacy::PrivacyVerdict;
use serde::{Deserialize, Serialize};
use stage2_embed::{CandidateScore, SemanticIndex};
use stage3_llm::LlmClient;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageTiming {
    pub stage: String,
    pub elapsed_us: u64,
    pub result: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteTrace {
    pub query: String,
    pub stage: String,
    pub reason: String,
    pub route_id: String,
    pub target_url: String,
    pub rewritten_query: Option<String>,
    pub privacy: PrivacyVerdict,
    pub semantic_engine: String,
    pub semantic_candidates: Vec<CandidateScore>,
    pub semantic_margin: f32,
    pub llm_provider: Option<String>,
    pub llm_model: Option<String>,
    pub llm_skipped_reason: Option<String>,
    pub llm_error: Option<String>,
    pub total_us: u64,
    pub timings: Vec<StageTiming>,
}

pub struct PipelineDeps<'a> {
    pub cfg: &'a CompiledConfig,
    pub store: &'a Store,
    pub bangs: &'a BangMap,
    pub bookmarks: &'a [BookmarkItem],
    pub semantic: &'a SemanticIndex,
    pub llm: &'a LlmClient,
}

pub async fn route_query(raw_query: &str, deps: PipelineDeps<'_>, allow_llm: bool) -> RouteTrace {
    let start_all = Instant::now();
    let mut timings = Vec::new();
    let q = raw_query.trim();

    // Stage 0: Escape hatches, direct URLs, bangs anywhere
    let t0 = Instant::now();
    if let Some(hit) = stage0_escape::run(q, deps.cfg, deps.bangs) {
        let elapsed = t0.elapsed().as_micros() as u64;
        timings.push(StageTiming {
            stage: "stage0".into(),
            elapsed_us: elapsed,
            result: format!("hit:{} ({})", hit.route_id, hit.reason),
        });
        return RouteTrace {
            query: raw_query.to_string(),
            stage: "stage0".into(),
            reason: hit.reason.into(),
            route_id: hit.route_id,
            target_url: hit.url,
            rewritten_query: if hit.clean_query != q {
                Some(hit.clean_query)
            } else {
                None
            },
            privacy: PrivacyVerdict {
                blocked: false,
                reasons: Vec::new(),
            },
            semantic_engine: deps.semantic.engine_name().into(),
            semantic_candidates: Vec::new(),
            semantic_margin: 0.0,
            llm_provider: None,
            llm_model: None,
            llm_skipped_reason: None,
            llm_error: None,
            total_us: start_all.elapsed().as_micros() as u64,
            timings,
        };
    }
    timings.push(StageTiming {
        stage: "stage0".into(),
        elapsed_us: t0.elapsed().as_micros() as u64,
        result: "miss".into(),
    });

    // Stage 1: Exact cache, aliases, regex routes, local bookmarks
    let t1 = Instant::now();
    if let Some(hit) = stage1_rules::run(q, deps.cfg, deps.store, deps.bookmarks) {
        let elapsed = t1.elapsed().as_micros() as u64;
        timings.push(StageTiming {
            stage: "stage1".into(),
            elapsed_us: elapsed,
            result: format!("hit:{} ({})", hit.route_id, hit.reason),
        });
        return RouteTrace {
            query: raw_query.to_string(),
            stage: "stage1".into(),
            reason: hit.reason.into(),
            route_id: hit.route_id,
            target_url: hit.url,
            rewritten_query: hit.rewritten_query,
            privacy: PrivacyVerdict {
                blocked: false,
                reasons: Vec::new(),
            },
            semantic_engine: deps.semantic.engine_name().into(),
            semantic_candidates: Vec::new(),
            semantic_margin: 0.0,
            llm_provider: None,
            llm_model: None,
            llm_skipped_reason: None,
            llm_error: None,
            total_us: start_all.elapsed().as_micros() as u64,
            timings,
        };
    }
    timings.push(StageTiming {
        stage: "stage1".into(),
        elapsed_us: t1.elapsed().as_micros() as u64,
        result: "miss".into(),
    });

    // Privacy firewall runs before any Stage 3 cloud call (and recorded in trace)
    let tp = Instant::now();
    let privacy_verdict = privacy::check_privacy(q, deps.cfg);
    timings.push(StageTiming {
        stage: "privacy".into(),
        elapsed_us: tp.elapsed().as_micros() as u64,
        result: if privacy_verdict.blocked {
            format!("blocked:{}", privacy_verdict.reasons.join(","))
        } else {
            "clean".into()
        },
    });

    // Stage 2: Local semantic/vector router
    let t2 = Instant::now();
    let sem = deps.semantic.search(q, deps.cfg);
    let t2_us = t2.elapsed().as_micros() as u64;
    if let Some(hit) = sem.hit {
        if let Some(route) = deps.cfg.route(&hit.route_id) {
            let target_url = render_url_template(&route.url_template, q, &HashMap::new());
            timings.push(StageTiming {
                stage: "stage2".into(),
                elapsed_us: t2_us,
                result: format!(
                    "hit:{} (score={:.3}, margin={:.3})",
                    hit.route_id, hit.score, sem.margin
                ),
            });
            return RouteTrace {
                query: raw_query.to_string(),
                stage: "stage2".into(),
                reason: format!("{}_match({:.2})", sem.engine, hit.score),
                route_id: route.id.clone(),
                target_url,
                rewritten_query: None,
                privacy: privacy_verdict,
                semantic_engine: sem.engine.into(),
                semantic_candidates: sem.top_candidates,
                semantic_margin: sem.margin,
                llm_provider: None,
                llm_model: None,
                llm_skipped_reason: None,
                llm_error: None,
                total_us: start_all.elapsed().as_micros() as u64,
                timings,
            };
        }
    }
    timings.push(StageTiming {
        stage: "stage2".into(),
        elapsed_us: t2_us,
        result: format!("miss (margin={:.3})", sem.margin),
    });

    // Stage 3: Ultra-fast LLM router (optional, timeout-guarded)
    let mut llm_provider = None;
    let mut llm_model = None;
    let mut llm_skipped_reason = None;
    let mut llm_error = None;

    if allow_llm {
        let t3 = Instant::now();
        let few_shots = deps.store.recent_few_shots(6);
        let outcome = deps
            .llm
            .route(q, deps.cfg, privacy_verdict.blocked, &few_shots)
            .await;
        let t3_us = t3.elapsed().as_micros() as u64;
        llm_provider = Some(outcome.provider.clone());
        llm_model = Some(outcome.model.clone());
        llm_skipped_reason = outcome.skipped_reason.clone();
        llm_error = outcome.raw_error.clone();

        if let Some(hit) = outcome.hit {
            if let Some(route) = deps.cfg.route(&hit.route_id) {
                let effective_q = hit
                    .rewritten_query
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && route.rewrite_query)
                    .unwrap_or(q);
                let target_url = render_url_template(&route.url_template, effective_q, &hit.params);
                timings.push(StageTiming {
                    stage: "stage3".into(),
                    elapsed_us: t3_us,
                    result: format!("hit:{} (conf={:.2})", hit.route_id, hit.confidence),
                });
                return RouteTrace {
                    query: raw_query.to_string(),
                    stage: "stage3".into(),
                    reason: format!("{}_llm({:.2})", outcome.provider, hit.confidence),
                    route_id: route.id.clone(),
                    target_url,
                    rewritten_query: if effective_q != q {
                        Some(effective_q.to_string())
                    } else {
                        None
                    },
                    privacy: privacy_verdict,
                    semantic_engine: sem.engine.into(),
                    semantic_candidates: sem.top_candidates,
                    semantic_margin: sem.margin,
                    llm_provider,
                    llm_model,
                    llm_skipped_reason,
                    llm_error,
                    total_us: start_all.elapsed().as_micros() as u64,
                    timings,
                };
            }
        }
        timings.push(StageTiming {
            stage: "stage3".into(),
            elapsed_us: t3_us,
            result: format!(
                "skip/miss ({})",
                outcome.skipped_reason.as_deref().unwrap_or("fallback")
            ),
        });
    }

    // Safe fallback -> default web search
    let fallback = deps.cfg.default_web_route();
    let target_url = render_url_template(&fallback.url_template, q, &HashMap::new());
    RouteTrace {
        query: raw_query.to_string(),
        stage: "fallback".into(),
        reason: if privacy_verdict.blocked {
            "privacy_safe_web_fallback".into()
        } else {
            "default_web_search".into()
        },
        route_id: fallback.id.clone(),
        target_url,
        rewritten_query: None,
        privacy: privacy_verdict,
        semantic_engine: sem.engine.into(),
        semantic_candidates: sem.top_candidates,
        semantic_margin: sem.margin,
        llm_provider,
        llm_model,
        llm_skipped_reason,
        llm_error,
        total_us: start_all.elapsed().as_micros() as u64,
        timings,
    }
}

#[cfg(test)]
mod eval_tests {
    use super::*;
    use crate::config::Config;

    /// Golden routing evaluation harness covering Stage 0, Stage 1, Privacy Firewall, and Stage 2.
    #[tokio::test]
    async fn golden_routing_eval() {
        let cfg = CompiledConfig::compile(Config::default()).unwrap();
        let tmp = std::env::temp_dir().join(format!("qroute_eval_{}.db", std::process::id()));
        let store = Store::open(&tmp).unwrap();
        let bangs = BangMap::default();
        let semantic = SemanticIndex::build(&cfg, &[]);
        let llm = LlmClient::new();

        let cases = [
            ("\\rust async", "stage0", "google"),
            ("why is rust async?", "stage0", "perplexity"),
            ("localhost:3000/metrics", "stage0", "direct_url"),
            ("!gh tokio-rs/axum", "stage0", "github"),
            ("tokio-rs/axum", "stage1", "github_repo"),
            ("ENG-123", "stage1", "linear"),
            ("!tr en ja hello", "stage0", "translate"),
            (
                "why is rust borrow checker rejecting mutable ref in loop",
                "stage2",
                "perplexity",
            ),
        ];

        for (q, want_stage, want_route) in cases {
            let trace = route_query(
                q,
                PipelineDeps {
                    cfg: &cfg,
                    store: &store,
                    bangs: &bangs,
                    bookmarks: &[],
                    semantic: &semantic,
                    llm: &llm,
                },
                false,
            )
            .await;
            assert_eq!(
                trace.stage, want_stage,
                "query '{q}' stage mismatch: {:?}",
                trace
            );
            assert_eq!(
                trace.route_id, want_route,
                "query '{q}' route mismatch: {:?}",
                trace
            );
        }

        // Privacy firewall must block secret queries
        let priv_trace = route_query(
            "debug sk-1234567890abcdefghij12345",
            PipelineDeps {
                cfg: &cfg,
                store: &store,
                bangs: &bangs,
                bookmarks: &[],
                semantic: &semantic,
                llm: &llm,
            },
            true,
        )
        .await;
        assert!(priv_trace.privacy.blocked);
        assert_eq!(priv_trace.reason, "privacy_safe_web_fallback");

        let _ = std::fs::remove_file(&tmp);
    }
}
