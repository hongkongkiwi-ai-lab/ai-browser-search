use crate::config::{
    mask_api_key_in_toml, render_url_template, restore_api_key_if_masked, write_config,
    write_text_atomic, CompiledConfig, Config, RouteConfig,
};
use crate::importers::bangs::BangMap;
use crate::importers::bookmarks::BookmarkItem;
use crate::pipeline::stage1_rules::fuzzy_suggestions;
use crate::pipeline::stage2_embed::SemanticIndex;
use crate::pipeline::stage3_llm::LlmClient;
use crate::pipeline::{route_query, PipelineDeps};
use crate::store::Store;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::net::IpAddr;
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
    pub bookmarks: Arc<RwLock<Arc<Vec<BookmarkItem>>>>,
    pub semantic: Arc<RwLock<Arc<SemanticIndex>>>,
    pub llm: Arc<LlmClient>,
    pub api_key: Option<String>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(handle_root))
        .route("/suggest", get(handle_suggest))
        .route("/opensearch.xml", get(handle_opensearch))
        .route("/health", get(handle_health))
        .route("/mcp", post(handle_mcp))
        .route("/api/health", get(handle_health))
        .route("/api/history", get(handle_history))
        .route("/api/history", delete(handle_clear_history))
        .route("/api/routes", get(handle_routes))
        .route("/api/routes", post(handle_add_route))
        .route("/api/routes/{id}", delete(handle_delete_route))
        .route("/api/test", post(handle_test))
        .route("/api/correct", post(handle_correct))
        .route("/api/config", get(handle_get_config))
        .route("/api/config", put(handle_put_config))
        .fallback(handle_static)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            local_security_middleware,
        ))
        .with_state(state)
}

fn is_loopback_host(host: &str) -> bool {
    let bare = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host)
    };
    if bare.eq_ignore_ascii_case("localhost") {
        return true;
    }
    bare.parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

async fn local_security_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let bind = {
        let cfg = state.cfg.read().await;
        cfg.raw.server.bind.clone()
    };
    let bound_loopback = is_loopback_host(&bind);

    if bound_loopback {
        if let Some(host_val) = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
        {
            if !is_loopback_host(host_val) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Forbidden Host header (DNS rebinding protection)" })),
                )
                    .into_response();
            }
        }
    }

    let is_mutating = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    );
    if is_mutating || req.uri().path() == "/api/config" {
        if let Some(origin) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
        {
            let origin_ok = if let Ok(u) = url::Url::parse(origin) {
                let oh = u.host_str().unwrap_or("");
                if bound_loopback {
                    is_loopback_host(oh)
                } else {
                    req.headers()
                        .get(header::HOST)
                        .and_then(|v| v.to_str().ok())
                        .map(|h| {
                            let h_bare = h.rsplit_once(':').map(|(x, _)| x).unwrap_or(h);
                            oh.eq_ignore_ascii_case(h_bare) || is_loopback_host(oh)
                        })
                        .unwrap_or(true)
                }
            } else {
                false
            };
            if !origin_ok {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Cross-origin request rejected" })),
                )
                    .into_response();
            }
        }
    }

    next.run(req).await
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
}

async fn handle_root(
    State(state): State<AppState>,
    Query(params): Query<SearchParams>,
) -> Response {
    let Some(q) = params.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return serve_asset("index.html");
    };

    let cfg = state.cfg.read().await.clone();
    let bookmarks = state.bookmarks.read().await.clone();
    let sem = state.semantic.read().await.clone();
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

    let (hist_query, hist_url) = if trace.privacy.blocked {
        (
            format!("[redacted: {}]", trace.privacy.reasons.join(", ")),
            "[redacted]".to_string(),
        )
    } else {
        (trace.query.clone(), trace.target_url.clone())
    };
    let _ = state.store.record_history(
        &hist_query,
        &trace.stage,
        &trace.route_id,
        &hist_url,
        if trace.privacy.blocked {
            None
        } else {
            trace.rewritten_query.as_deref()
        },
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
        HeaderValue::from_static(if trace.privacy.blocked {
            "true"
        } else {
            "false"
        }),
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
    let sem = state.semantic.read().await.clone();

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

        for (label, desc) in state.store.cache_suggestions(&q, 3) {
            if !labels.iter().any(|l| l == &label) {
                labels.push(label);
                descs.push(desc);
                urls.push(String::new());
            }
        }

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
    let base = xml_escape(&format!("http://{host}:{}", cfg.raw.server.port));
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

async fn handle_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    if !crate::mcp::check_api_key(state.api_key.as_deref(), &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "Unauthorized: invalid or missing API key"})),
        )
            .into_response();
    }

    match crate::mcp::handle_rpc(&state, payload).await {
        Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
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
    q: Option<String>,
}

async fn handle_history(
    State(state): State<AppState>,
    Query(params): Query<HistoryParams>,
) -> Response {
    let limit = params.limit.unwrap_or(100).min(500);
    let items = state
        .store
        .search_history(limit, params.q.as_deref())
        .unwrap_or_default();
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
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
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

async fn handle_add_route(
    State(state): State<AppState>,
    Json(route): Json<RouteConfig>,
) -> Response {
    if let Ok(u) = url::Url::parse(&route.url_template.replace("{query}", "test")) {
        if !matches!(u.scheme(), "http" | "https") {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "url_template must use http:// or https://" })),
            )
                .into_response();
        }
    } else if !route.url_template.starts_with("http://")
        && !route.url_template.starts_with("https://")
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "url_template must start with http:// or https://" })),
        )
            .into_response();
    }

    let mut cfg_raw = state.cfg.read().await.raw.clone();
    if let Some(pos) = cfg_raw.routes.iter().position(|r| r.id == route.id) {
        cfg_raw.routes[pos] = route.clone();
    } else {
        cfg_raw.routes.push(route.clone());
    }

    let compiled = match CompiledConfig::compile(cfg_raw.clone()) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Validation error: {e}") })),
            )
                .into_response();
        }
    };
    if let Err(e) = write_config(&state.config_path, &cfg_raw) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    *state.cfg.write().await = compiled.clone();
    let exemplars = state.store.list_exemplars().unwrap_or_default();
    let new_sem = Arc::new(SemanticIndex::build(&compiled, &exemplars));
    *state.semantic.write().await = new_sem;

    Json(json!({ "ok": true, "id": route.id, "routes_count": compiled.raw.routes.len() }))
        .into_response()
}

async fn handle_delete_route(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let mut cfg_raw = state.cfg.read().await.raw.clone();
    let before = cfg_raw.routes.len();
    cfg_raw.routes.retain(|r| r.id != id);
    if cfg_raw.routes.len() == before {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("Route '{id}' not found") })),
        )
            .into_response();
    }

    let compiled = match CompiledConfig::compile(cfg_raw.clone()) {
        Ok(c) => Arc::new(c),
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": format!("Cannot delete route: {e}") })),
            )
                .into_response();
        }
    };
    if let Err(e) = write_config(&state.config_path, &cfg_raw) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response();
    }
    *state.cfg.write().await = compiled.clone();
    let exemplars = state.store.list_exemplars().unwrap_or_default();
    let new_sem = Arc::new(SemanticIndex::build(&compiled, &exemplars));
    *state.semantic.write().await = new_sem;

    Json(json!({ "ok": true, "deleted": id, "routes_count": compiled.raw.routes.len() }))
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
    let sem = state.semantic.read().await.clone();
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
        let valid = url::Url::parse(&u)
            .map(|parsed| matches!(parsed.scheme(), "http" | "https"))
            .unwrap_or(false);
        if !valid {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "custom_url must be a valid http:// or https:// URL" })),
            )
                .into_response();
        }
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

    // Immediately swap in an updated immutable Arc<SemanticIndex>
    {
        let current = state.semantic.read().await.clone();
        let updated = Arc::new(current.clone_with_exemplar(
            req.correct_route_id.clone(),
            req.query.trim().to_lowercase(),
        ));
        let mut guard = state.semantic.write().await;
        *guard = updated;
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
            "toml": mask_api_key_in_toml(&toml_text),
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
    let existing = std::fs::read_to_string(&state.config_path).unwrap_or_default();
    let final_toml = restore_api_key_if_masked(&req.toml, &existing);

    let parsed: Config = match toml::from_str(&final_toml) {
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
    let has_key = parsed
        .llm
        .api_key
        .as_deref()
        .map(|k| !k.trim().is_empty())
        .unwrap_or(false);
    // Write the raw TOML atomically to preserve comments and formatting
    if let Err(e) = write_text_atomic(&state.config_path, &final_toml, has_key) {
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
    let new_sem = Arc::new(SemanticIndex::build(&compiled, &exemplars));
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
            (
                [
                    (header::CONTENT_TYPE, mime.as_ref().to_string()),
                    (
                        header::HeaderName::from_static("x-content-type-options"),
                        "nosniff".to_string(),
                    ),
                ],
                content.data,
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "Not found").into_response(),
    }
}
