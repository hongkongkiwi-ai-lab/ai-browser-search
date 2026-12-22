use crate::config::{
    render_url_template, write_config, CompiledConfig, Config,
};
use crate::importers::bangs::BangMap;
use crate::importers::bookmarks::BookmarkItem;
use crate::pipeline::stage1_rules::fuzzy_suggestions;
use crate::pipeline::stage2_embed::SemanticIndex;
use crate::pipeline::stage3_llm::LlmClient;
use crate::pipeline::{route_query, PipelineDeps};
use crate::store::Store;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(RustEmbed)]
#[folder = "ui/"]
struct UiAssets;

#[derive(Clone)]
pub struct AppState {
    pub config_path: PathBuf,
    pub cfg: Arc<RwLock<Arc<CompiledConfig>>>,
    pub store: Arc<Store>,
    pub bangs: Arc<BangMap>,
    pub bookmarks: Arc<RwLock<Vec<BookmarkItem>>>,
    pub semantic: Arc<RwLock<SemanticIndex>>,
    pub llm: Arc<LlmClient>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(handle_root))
        .route("/suggest", get(handle_suggest))
        .route("/opensearch.xml", get(handle_opensearch))
        .route("/api/health", get(handle_health))
        .route("/api/history", get(handle_history))
        .route("/api/history", delete(handle_clear_history))
        .route("/api/routes", get(handle_routes))
        .route("/api/test", post(handle_test))
        .route("/api/correct", post(handle_correct))
        .route("/api/config", get(handle_get_config))
        .route("/api/config", put(handle_put_config))
        .fallback(handle_static)
        .with_state(state)
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
}

async fn handle_root(State(state): State<AppState>, Query(params): Query<SearchParams>) -> Response {
    let Some(q) = params.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return serve_asset("index.html");
    };

    let cfg = state.cfg.read().await.clone();
    let bookmarks = state.bookmarks.read().await.clone();
    let sem = state.semantic.read().await;
    let trace = route_query(
        q,
        PipelineDeps {
            cfg: &cfg,
            store: &state.store,
            bangs: &state.bangs,
            bookmarks: &bookmarks,
            semantic: &sem,
            llm: &state.llm,
        },
        true,
    )
    .await;
    drop(sem);

    let _ = state.store.record_history(
        &trace.query,
        &trace.stage,
        &trace.route_id,
        &trace.target_url,
        trace.rewritten_query.as_deref(),
        trace.total_us,
        trace.privacy.blocked,
        cfg.raw.defaults.history_limit,
    );

    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&trace.stage) {
        headers.insert("x-route-stage", v);
    }
    if let Ok(v) = HeaderValue::from_str(&trace.route_id) {
        headers.insert("x-route-id", v);
    }
    if let Ok(v) = HeaderValue::from_str(&trace.total_us.to_string()) {
        headers.insert("x-route-us", v);
    }
    headers.insert(
        "x-privacy-blocked",
        HeaderValue::from_static(if trace.privacy.blocked { "true" } else { "false" }),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    (headers, Redirect::temporary(&trace.target_url)).into_response()
}

async fn handle_suggest(
    State(state): State<AppState>,
    Query(params): Query<SearchParams>,
) -> Response {
    let q = params.q.unwrap_or_default();
    let cfg = state.cfg.read().await.clone();
    let bookmarks = state.bookmarks.read().await.clone();
    let sem = state.semantic.read().await;

    let mut labels = Vec::new();
    let mut descs = Vec::new();
    let mut urls = Vec::new();

    if !q.trim().is_empty() {
        let trace = route_query(
            &q,
            PipelineDeps {
                cfg: &cfg,
                store: &state.store,
                bangs: &state.bangs,
                bookmarks: &bookmarks,
                semantic: &sem,
                llm: &state.llm,
            },
            false,
        )
        .await;
        labels.push(format!("{q} → {}", trace.route_id));
        descs.push(format!("{} ({} µs)", trace.reason, trace.total_us));
        urls.push(trace.target_url);

        for (label, desc) in fuzzy_suggestions(&q, &cfg, &bookmarks, 6) {
            labels.push(label);
            descs.push(desc);
            urls.push(String::new());
        }
    }

    let body = json!([q, labels, descs, urls]);
    (
        [(
            header::CONTENT_TYPE,
            "application/x-suggestions+json; charset=utf-8",
        )],
        body.to_string(),
    )
        .into_response()
}

async fn handle_opensearch(State(state): State<AppState>) -> Response {
    let cfg = state.cfg.read().await.clone();
    let host = if cfg.raw.server.bind == "0.0.0.0" {
        "127.0.0.1"
    } else {
        cfg.raw.server.bind.as_str()
    };
    let base = format!("http://{host}:{}", cfg.raw.server.port);
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
  <ShortName>qroute</ShortName>
  <Description>Local smart omnibox search router</Description>
  <InputEncoding>UTF-8</InputEncoding>
  <Url type="text/html" method="get" template="{base}/?q={{searchTerms}}"/>
  <Url type="application/x-suggestions+json" method="get" template="{base}/suggest?q={{searchTerms}}"/>
</OpenSearchDescription>"#
    );
    (
        [(
            header::CONTENT_TYPE,
            "application/opensearchdescription+xml; charset=utf-8",
        )],
        xml,
    )
        .into_response()
}

async fn handle_health(State(state): State<AppState>) -> Response {
    let cfg = state.cfg.read().await.clone();
    let bookmarks_len = state.bookmarks.read().await.len();
    let engine = state.semantic.read().await.engine_name();
    let stats = state.store.stats().ok();
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "bind": cfg.raw.server.bind,
        "port": cfg.raw.server.port,
        "routes_count": cfg.raw.routes.len(),
        "bangs_count": state.bangs.len(),
        "bookmarks_count": bookmarks_len,
        "semantic_engine": engine,
        "llm_provider": cfg.raw.llm.provider,
        "llm_model": cfg.raw.llm.resolved_model(),
        "ai_tier": cfg.raw.defaults.ai_tier,
        "stats": stats,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct HistoryParams {
    limit: Option<usize>,
}

async fn handle_history(
    State(state): State<AppState>,
    Query(params): Query<HistoryParams>,
) -> Response {
    let limit = params.limit.unwrap_or(100).min(500);
    let items = state.store.recent_history(limit).unwrap_or_default();
    let stats = state.store.stats().ok();
    Json(json!({
        "items": items,
        "stats": stats,
    }))
    .into_response()
}

async fn handle_clear_history(State(state): State<AppState>) -> Response {
    match state.store.clear_history() {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn handle_routes(State(state): State<AppState>) -> Response {
    let cfg = state.cfg.read().await.clone();
    let bookmarks_len = state.bookmarks.read().await.len();
    Json(json!({
        "routes": cfg.raw.routes,
        "defaults": cfg.raw.defaults,
        "bangs_count": state.bangs.len(),
        "bookmarks_count": bookmarks_len,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct TestRequest {
    query: String,
    #[serde(default = "default_true")]
    allow_llm: bool,
}

fn default_true() -> bool {
    true
}

async fn handle_test(State(state): State<AppState>, Json(req): Json<TestRequest>) -> Response {
    let cfg = state.cfg.read().await.clone();
    let bookmarks = state.bookmarks.read().await.clone();
    let sem = state.semantic.read().await;
    let trace = route_query(
        &req.query,
        PipelineDeps {
            cfg: &cfg,
            store: &state.store,
            bangs: &state.bangs,
            bookmarks: &bookmarks,
            semantic: &sem,
            llm: &state.llm,
        },
        req.allow_llm,
    )
    .await;
    Json(trace).into_response()
}

#[derive(Deserialize, Serialize)]
pub struct CorrectRequest {
    pub query: String,
    pub wrong_route_id: Option<String>,
    pub correct_route_id: String,
    pub custom_url: Option<String>,
}

async fn handle_correct(
    State(state): State<AppState>,
    Json(req): Json<CorrectRequest>,
) -> Response {
    let cfg = state.cfg.read().await.clone();
    let target_url = if let Some(u) = req.custom_url.filter(|s| !s.trim().is_empty()) {
        u
    } else if let Some(route) = cfg.route(&req.correct_route_id) {
        render_url_template(&route.url_template, &req.query, &HashMap::new())
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Unknown route_id '{}'", req.correct_route_id) })),
        )
            .into_response();
    };

    if let Err(e) = state.store.record_correction(
        &req.query,
        req.wrong_route_id.as_deref(),
        &req.correct_route_id,
        &target_url,
    ) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response();
    }

    // Immediately add to in-memory Stage 2 semantic index
    {
        let mut sem = state.semantic.write().await;
        sem.add_exemplar(req.correct_route_id.clone(), req.query.trim().to_lowercase());
    }

    Json(json!({
        "ok": true,
        "query": req.query,
        "correct_route_id": req.correct_route_id,
        "target_url": target_url,
    }))
    .into_response()
}

async fn handle_get_config(State(state): State<AppState>) -> Response {
    match std::fs::read_to_string(&state.config_path) {
        Ok(toml_text) => Json(json!({
            "path": state.config_path.display().to_string(),
            "toml": toml_text,
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct PutConfigRequest {
    toml: String,
}

async fn handle_put_config(
    State(state): State<AppState>,
    Json(req): Json<PutConfigRequest>,
) -> Response {
    let parsed: Config = match toml::from_str(&req.toml) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("TOML parse error: {e}") })),
            )
                .into_response();
        }
    };
    let compiled = match CompiledConfig::compile(parsed.clone()) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Validation error: {e}") })),
            )
                .into_response();
        }
    };
    if let Err(e) = write_config(&state.config_path, &parsed) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    {
        let mut guard = state.cfg.write().await;
        *guard = compiled.clone();
    }
    // Rebuild semantic index with updated routes + persisted exemplars
    let exemplars = state.store.list_exemplars().unwrap_or_default();
    let new_sem = SemanticIndex::build(&compiled, &exemplars);
    {
        let mut guard = state.semantic.write().await;
        *guard = new_sem;
    }

    Json(json!({ "ok": true, "routes_count": compiled.raw.routes.len() })).into_response()
}

async fn handle_static(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.is_empty() {
        return serve_asset("index.html");
    }
    serve_asset(path)
}

fn serve_asset(path: &str) -> Response {
    match UiAssets::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            ([(header::CONTENT_TYPE, mime.as_ref().to_string())], content.data).into_response()
        }
        None => (StatusCode::NOT_FOUND, "Not found").into_response(),
    }
}
