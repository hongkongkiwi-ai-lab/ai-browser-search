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

fn parse_authority(authority: &str) -> Option<(String, Option<u16>)> {
    if authority.is_empty() || authority.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let ipv6 = &rest[..end];
        ipv6.parse::<std::net::Ipv6Addr>().ok()?;
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            None
        } else {
            let port_str = after.strip_prefix(':')?;
            if port_str.is_empty() {
                return None;
            }
            Some(port_str.parse::<u16>().ok()?)
        };
        return Some((format!("[{}]", ipv6.to_ascii_lowercase()), port));
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => {
            if p.is_empty() || p.contains(':') {
                return None;
            }
            (h, Some(p.parse::<u16>().ok()?))
        }
        None => (authority, None),
    };
    if host.is_empty() || host.contains(['[', ']', '/', '\\']) {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}

fn is_loopback_hostname(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if bare.eq_ignore_ascii_case("localhost") {
        return true;
    }
    bare.parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

fn is_loopback_host(host: &str) -> bool {
    let Some((hostname, _)) = parse_authority(host) else {
        return false;
    };
    is_loopback_hostname(&hostname)
}

fn is_allowed_origin(origin: &str, host_header: Option<&str>, bound_loopback: bool) -> bool {
    let Ok(u) = url::Url::parse(origin) else {
        return false;
    };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    if !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || (!u.path().is_empty() && u.path() != "/")
    {
        return false;
    }
    let Some(origin_host) = u.host_str() else {
        return false;
    };

    if bound_loopback {
        return is_loopback_hostname(origin_host);
    }

    let Some(host_raw) = host_header else {
        return false;
    };
    let Some((req_host, req_port)) = parse_authority(host_raw) else {
        return false;
    };
    if !origin_host.eq_ignore_ascii_case(&req_host) {
        return false;
    }
    match req_port {
        Some(p) => u.port_or_known_default() == Some(p),
        None => u.port().is_none(),
    }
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
    let bound_loopback = is_loopback_hostname(&bind);

    let host_header = match req.headers().get(header::HOST) {
        Some(val) => match val.to_str() {
            Ok(s) => Some(s),
            Err(_) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Forbidden Host header (invalid encoding)" })),
                )
                    .into_response();
            }
        },
        None => None,
    };

    if bound_loopback {
        if let Some(host_val) = host_header {
            if !is_loopback_host(host_val) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Forbidden Host header (DNS rebinding protection)" })),
                )
                    .into_response();
            }
        }
    }

    let path = req.uri().path();
    let is_api_path = path == "/api" || path.starts_with("/api/");
    let is_mcp_path = path == "/mcp";
    let is_mutating = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    );

    if is_mutating || is_api_path || is_mcp_path {
        if let Some(origin_val) = req.headers().get(header::ORIGIN) {
            let Ok(origin) = origin_val.to_str() else {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Cross-origin request rejected" })),
                )
                    .into_response();
            };
            if !is_allowed_origin(origin, host_header, bound_loopback) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "Cross-origin request rejected" })),
                )
                    .into_response();
            }
        }
    }

    if is_api_path && !crate::mcp::check_api_key(state.api_key.as_deref(), req.headers()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized: invalid or missing API key" })),
        )
            .into_response();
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
    let store = Arc::clone(&state.store);
    let stage = trace.stage.clone();
    let route_id = trace.route_id.clone();
    let rewritten = if trace.privacy.blocked {
        None
    } else {
        trace.rewritten_query.clone()
    };
    let total_us = trace.total_us;
    let blocked = trace.privacy.blocked;
    let history_limit = cfg.raw.defaults.history_limit;
    let _ = tokio::task::spawn_blocking(move || {
        let _ = store.record_history(
            &hist_query,
            &stage,
            &route_id,
            &hist_url,
            rewritten.as_deref(),
            total_us,
            blocked,
            history_limit,
        );
    })
    .await;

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
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn handle_health(State(state): State<AppState>) -> Response {
    let cfg = state.cfg.read().await.clone();
    let bookmarks_len = state.bookmarks.read().await.len();
    let engine = state.semantic.read().await.engine_name();
    let store = Arc::clone(&state.store);
    let stats = tokio::task::spawn_blocking(move || store.stats().ok())
        .await
        .ok()
        .flatten();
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
    let store = Arc::clone(&state.store);
    let q = params.q;
    let (items, stats) = tokio::task::spawn_blocking(move || {
        let items = store
            .search_history(limit, q.as_deref())
            .unwrap_or_default();
        let stats = store.stats().ok();
        (items, stats)
    })
    .await
    .unwrap_or_default();
    Json(json!({
        "items": items,
        "stats": stats,
    }))
    .into_response()
}

async fn handle_clear_history(State(state): State<AppState>) -> Response {
    let store = Arc::clone(&state.store);
    match tokio::task::spawn_blocking(move || store.clear_history()).await {
        Ok(Ok(())) => Json(json!({ "ok": true })).into_response(),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Task join error: {e}") })),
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
    let config_path = state.config_path.clone();
    let cfg_to_write = cfg_raw.clone();
    let store = Arc::clone(&state.store);
    let write_res = tokio::task::spawn_blocking(move || {
        write_config(&config_path, &cfg_to_write)?;
        Ok::<_, anyhow::Error>(store.list_exemplars().unwrap_or_default())
    })
    .await;
    let exemplars = match write_res {
        Ok(Ok(ex)) => ex,
        Ok(Err(e)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Task join error: {e}") })),
            )
                .into_response();
        }
    };
    *state.cfg.write().await = compiled.clone();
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
    let config_path = state.config_path.clone();
    let cfg_to_write = cfg_raw.clone();
    let store = Arc::clone(&state.store);
    let write_res = tokio::task::spawn_blocking(move || {
        write_config(&config_path, &cfg_to_write)?;
        Ok::<_, anyhow::Error>(store.list_exemplars().unwrap_or_default())
    })
    .await;
    let exemplars = match write_res {
        Ok(Ok(ex)) => ex,
        Ok(Err(e)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Task join error: {e}") })),
            )
                .into_response();
        }
    };
    *state.cfg.write().await = compiled.clone();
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

    let store = Arc::clone(&state.store);
    let q_owned = req.query.clone();
    let wrong_owned = req.wrong_route_id.clone();
    let correct_owned = req.correct_route_id.clone();
    let target_owned = target_url.clone();
    match tokio::task::spawn_blocking(move || {
        store.record_correction(
            &q_owned,
            wrong_owned.as_deref(),
            &correct_owned,
            &target_owned,
        )
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Task join error: {e}") })),
            )
                .into_response();
        }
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
    let path = state.config_path.clone();
    match tokio::task::spawn_blocking(move || std::fs::read_to_string(&path)).await {
        Ok(Ok(toml_text)) => Json(json!({
            "path": state.config_path.display().to_string(),
            "toml": mask_api_key_in_toml(&toml_text),
        }))
        .into_response(),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Task join error: {e}") })),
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
    let path = state.config_path.clone();
    let existing = tokio::task::spawn_blocking(move || std::fs::read_to_string(&path))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

    let final_toml = match restore_api_key_if_masked(&req.toml, &existing) {
        Ok(toml_text) => toml_text,
        Err(msg) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
        }
    };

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
    let write_path = state.config_path.clone();
    let toml_to_write = final_toml.clone();
    let store = Arc::clone(&state.store);
    let write_res = tokio::task::spawn_blocking(move || {
        write_text_atomic(&write_path, &toml_to_write, has_key)?;
        Ok::<_, anyhow::Error>(store.list_exemplars().unwrap_or_default())
    })
    .await;
    let exemplars = match write_res {
        Ok(Ok(ex)) => ex,
        Ok(Err(e)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("Task join error: {e}") })),
            )
                .into_response();
        }
    };
    {
        let mut guard = state.cfg.write().await;
        *guard = compiled.clone();
    }
    // Rebuild semantic index with updated routes + persisted exemplars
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::REDACTED_API_KEY;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestServer {
        base_url: String,
        config_path: PathBuf,
        db_path: PathBuf,
        handle: tokio::task::JoinHandle<()>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.handle.abort();
            let _ = std::fs::remove_file(&self.config_path);
            let _ = std::fs::remove_file(&self.db_path);
        }
    }

    async fn spawn_test_server(
        bind: &str,
        api_key: Option<&str>,
        initial_toml: Option<&str>,
    ) -> TestServer {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let pid = std::process::id();
        let tmp = std::env::temp_dir();
        let db_path = tmp.join(format!("qroute_srv_test_{pid}_{nanos}_{seq}.db"));
        let config_path = tmp.join(format!("qroute_srv_test_{pid}_{nanos}_{seq}.toml"));

        let mut cfg_raw = if let Some(raw) = initial_toml {
            std::fs::write(&config_path, raw).unwrap();
            toml::from_str::<Config>(raw).unwrap()
        } else {
            let mut c = Config::default();
            c.server.bind = bind.to_string();
            let serialized = toml::to_string_pretty(&c).unwrap();
            std::fs::write(&config_path, &serialized).unwrap();
            c
        };
        cfg_raw.server.bind = bind.to_string();

        let compiled = Arc::new(CompiledConfig::compile(cfg_raw).unwrap());
        let store = Arc::new(Store::open(&db_path).unwrap());
        let bangs = Arc::new(BangMap::load_with_builtins(&PathBuf::from(
            "/nonexistent-bangs.json",
        )));
        let semantic = Arc::new(SemanticIndex::build(&compiled, &[]));
        let state = AppState {
            config_path: config_path.clone(),
            cfg: Arc::new(RwLock::new(compiled)),
            store,
            bangs,
            bookmarks: Arc::new(RwLock::new(Arc::new(Vec::new()))),
            semantic: Arc::new(RwLock::new(semantic)),
            llm: Arc::new(LlmClient::new()),
            api_key: api_key.map(ToString::to_string),
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = build_router(state);
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        TestServer {
            base_url: format!("http://{addr}"),
            config_path,
            db_path,
            handle,
        }
    }

    #[tokio::test]
    async fn api_endpoints_require_api_key_when_configured_and_allow_local_dev_without_key() {
        let srv = spawn_test_server("127.0.0.1", Some("top-secret-key"), None).await;
        let client = reqwest::Client::new();

        for path in ["/api/routes", "/api/config", "/api/history", "/api/health"] {
            let resp = client
                .get(format!("{}{path}", srv.base_url))
                .send()
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::UNAUTHORIZED,
                "expected 401 on {path}"
            );
        }

        let bad_resp = client
            .get(format!("{}/api/routes", srv.base_url))
            .header("x-api-key", "wrong-key")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::UNAUTHORIZED);

        let ok_bearer = client
            .get(format!("{}/api/routes", srv.base_url))
            .header(header::AUTHORIZATION, "Bearer top-secret-key")
            .send()
            .await
            .unwrap();
        assert_eq!(ok_bearer.status(), StatusCode::OK);

        let ok_header = client
            .get(format!("{}/api/config", srv.base_url))
            .header("x-api-key", "top-secret-key")
            .send()
            .await
            .unwrap();
        assert_eq!(ok_header.status(), StatusCode::OK);

        // Local dev with api_key = None still allows loopback /api/* requests.
        let open_srv = spawn_test_server("127.0.0.1", None, None).await;
        let open_resp = client
            .get(format!("{}/api/routes", open_srv.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(open_resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn put_config_blocks_api_key_exfiltration_when_endpoint_or_provider_changes() {
        let mut initial_cfg = Config::default();
        initial_cfg.llm.provider = "groq".to_string();
        initial_cfg.llm.api_key = Some("sk_real_secret_value".to_string());
        let initial_toml = toml::to_string_pretty(&initial_cfg).unwrap();

        let srv = spawn_test_server("127.0.0.1", None, Some(&initial_toml)).await;
        let client = reqwest::Client::new();

        // GET returns masked key
        let get_body: serde_json::Value = client
            .get(format!("{}/api/config", srv.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let masked_toml = get_body["toml"].as_str().unwrap();
        assert!(masked_toml.contains(REDACTED_API_KEY));
        assert!(!masked_toml.contains("sk_real_secret_value"));

        // Changing llm.endpoint while keeping REDACTED_API_KEY must be rejected (400)
        let mut evil_cfg = initial_cfg.clone();
        evil_cfg.llm.api_key = Some(REDACTED_API_KEY.to_string());
        evil_cfg.llm.endpoint = Some("https://attacker.example/v1/chat".to_string());
        let evil_toml = toml::to_string_pretty(&evil_cfg).unwrap();

        let resp = client
            .put(format!("{}/api/config", srv.base_url))
            .json(&json!({ "toml": evil_toml }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Secret on disk must remain untouched and endpoint must not have changed
        let on_disk = std::fs::read_to_string(&srv.config_path).unwrap();
        assert!(on_disk.contains("sk_real_secret_value"));
        assert!(!on_disk.contains("attacker.example"));

        // Unchanged provider/endpoint with masked key succeeds and preserves the real secret
        let resp_ok = client
            .put(format!("{}/api/config", srv.base_url))
            .json(&json!({ "toml": masked_toml }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp_ok.status(), StatusCode::OK);
        let on_disk_after = std::fs::read_to_string(&srv.config_path).unwrap();
        assert!(on_disk_after.contains("sk_real_secret_value"));
    }

    #[tokio::test]
    async fn mcp_http_notifications_return_202_accepted() {
        let srv = spawn_test_server("127.0.0.1", Some("mcp-secret"), None).await;
        let client = reqwest::Client::new();

        let notif_resp = client
            .post(format!("{}/mcp", srv.base_url))
            .header(header::AUTHORIZATION, "Bearer mcp-secret")
            .json(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(notif_resp.status(), StatusCode::ACCEPTED);

        let generic_notif = client
            .post(format!("{}/mcp", srv.base_url))
            .header(header::AUTHORIZATION, "Bearer mcp-secret")
            .json(&json!({
                "jsonrpc": "2.0",
                "method": "ping"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(generic_notif.status(), StatusCode::ACCEPTED);

        let req_resp = client
            .post(format!("{}/mcp", srv.base_url))
            .header(header::AUTHORIZATION, "Bearer mcp-secret")
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "ping"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(req_resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn security_middleware_rejects_foreign_origin_and_dns_rebinding_host() {
        let srv = spawn_test_server("127.0.0.1", None, None).await;
        let client = reqwest::Client::new();

        // Foreign Origin on /api/routes and /mcp is rejected with 403
        let foreign_api = client
            .get(format!("{}/api/routes", srv.base_url))
            .header(header::ORIGIN, "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(foreign_api.status(), StatusCode::FORBIDDEN);

        let foreign_mcp = client
            .post(format!("{}/mcp", srv.base_url))
            .header(header::ORIGIN, "https://evil.example")
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
            .send()
            .await
            .unwrap();
        assert_eq!(foreign_mcp.status(), StatusCode::FORBIDDEN);

        // Loopback Origin is allowed when bound to loopback
        let local_origin = client
            .get(format!("{}/api/routes", srv.base_url))
            .header(header::ORIGIN, "http://localhost:4190")
            .send()
            .await
            .unwrap();
        assert_eq!(local_origin.status(), StatusCode::OK);

        // Non-loopback Host header on loopback bind is rejected (DNS rebinding protection)
        let rebind = client
            .get(format!("{}/api/routes", srv.base_url))
            .header(header::HOST, "attacker.example:4190")
            .send()
            .await
            .unwrap();
        assert_eq!(rebind.status(), StatusCode::FORBIDDEN);

        // Non-loopback bind rejects loopback Origin when Host is non-loopback
        assert!(!is_allowed_origin(
            "http://localhost:4190",
            Some("qroute.internal:4190"),
            false
        ));
        assert!(is_allowed_origin(
            "https://qroute.internal:4190",
            Some("qroute.internal:4190"),
            false
        ));
        assert!(!is_allowed_origin(
            "https://qroute.internal:9999",
            Some("qroute.internal:4190"),
            false
        ));
    }
}
