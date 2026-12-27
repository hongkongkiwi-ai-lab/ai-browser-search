mod config;
mod daemon;
mod importers;
mod mcp;
mod model;
mod pipeline;
mod proxy;
mod server;
mod store;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use config::{
    default_bangs_path, default_config_path, default_db_path, load_or_create_config,
    render_url_template, spawn_config_watcher, write_config, CompiledConfig,
};
use importers::bangs::{import_bangs_from_file, BangMap};
use importers::bookmarks::{discover_bookmark_paths, load_all_bookmarks};
use importers::raycast::parse_raycast_quicklinks;
use pipeline::stage2_embed::SemanticIndex;
use pipeline::stage3_llm::LlmClient;
use pipeline::{route_query, PipelineDeps};
use server::{build_router, AppState};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use store::Store;
use tokio::sync::RwLock;
use tracing::{info, warn};

#[derive(Parser)]
#[command(
    name = "qroute",
    version,
    about = "Zero-hosting single-binary local smart search router"
)]
struct Cli {
    /// Override config.toml path
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Override SQLite state.db path
    #[arg(long, global = true)]
    db: Option<PathBuf>,

    /// Route outbound HTTP/HTTPS/SOCKS requests through this proxy URL (overrides proxy env vars)
    #[arg(long, global = true, value_name = "URL")]
    proxy: Option<String>,

    /// Comma-separated hosts/CIDRs to bypass the proxy (overrides NO_PROXY)
    #[arg(long, global = true, value_name = "LIST")]
    no_proxy: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the local HTTP routing server, MCP Streamable HTTP endpoint (/mcp), and embedded Web UI
    Serve {
        /// Override bind host/address (default: 127.0.0.1)
        #[arg(long, alias = "host")]
        bind: Option<String>,
        /// Override port (default: 4190)
        #[arg(long)]
        port: Option<u16>,
        /// Optional API key protecting /mcp and /api/* (also via MCP_API_KEY env var)
        #[arg(long, env = "MCP_API_KEY")]
        api_key: Option<String>,
        /// Explicitly allow binding to a non-loopback address without an API key
        #[arg(long, env = "MCP_ALLOW_UNAUTHENTICATED", default_value_t = false)]
        allow_unauthenticated: bool,
    },
    /// Run the Model Context Protocol (MCP) server over stdio
    Mcp,
    /// Install qroute as a background auto-start daemon (launchd / systemd / schtasks)
    Install {
        #[arg(long, default_value = "127.0.0.1")]
        bind: String,
        #[arg(long, default_value_t = 4190)]
        port: u16,
    },
    /// Uninstall the background daemon
    Uninstall,
    /// Dry-run a query through the routing pipeline with full stage timings
    Test {
        query: Vec<String>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        no_llm: bool,
    },
    /// Correct the most recent routed query (or pass --query)
    Fix {
        route_id: String,
        #[arg(long)]
        query: Option<String>,
    },
    /// Check daemon health, browser URL, config, bookmarks, and LLM connectivity
    Doctor,
    /// Show recent routed query history
    History {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Manage optional local ONNX embedding models
    Model {
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Import bangs, bookmarks, or Raycast quicklinks
    Import {
        #[command(subcommand)]
        source: ImportSource,
    },
    /// Manage qroute config file
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
}

#[derive(Subcommand)]
enum ModelAction {
    Pull {
        #[arg(long, default_value = "bge-small-en-v1.5")]
        model: String,
    },
}

#[derive(Subcommand)]
enum ImportSource {
    Bangs {
        file: PathBuf,
    },
    Bookmarks,
    Raycast {
        file: PathBuf,
        #[arg(long)]
        write: bool,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    Init,
    Path,
    Check,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "qroute=info".into()),
        )
        .without_time()
        .init();

    let cli = Cli::parse();
    proxy::set_cli_overrides(cli.proxy.clone(), cli.no_proxy.clone());
    let cfg_path = cli.config.unwrap_or_else(default_config_path);
    let db_path = cli.db.unwrap_or_else(default_db_path);

    match cli.command {
        Commands::Serve {
            bind,
            port,
            api_key,
            allow_unauthenticated,
        } => {
            run_serve(
                cfg_path,
                db_path,
                bind,
                port,
                api_key,
                allow_unauthenticated,
            )
            .await
        }
        Commands::Mcp => run_mcp(cfg_path, db_path).await,
        Commands::Install { bind, port } => {
            println!("{}", daemon::install(&bind, port)?);
            Ok(())
        }
        Commands::Uninstall => {
            println!("{}", daemon::uninstall()?);
            Ok(())
        }
        Commands::Test {
            query,
            json,
            no_llm,
        } => {
            let q = query.join(" ");
            if q.trim().is_empty() {
                anyhow::bail!("Provide a query to test, e.g. `qroute test \"tokio github\"`");
            }
            run_test(&cfg_path, &db_path, &q, json, !no_llm).await
        }
        Commands::Fix { route_id, query } => run_fix(&cfg_path, &db_path, &route_id, query),
        Commands::Doctor => run_doctor(&cfg_path, &db_path).await,
        Commands::History { limit } => {
            let store = Store::open(&db_path)?;
            let items = store.recent_history(limit)?;
            if items.is_empty() {
                println!("No history recorded yet.");
                return Ok(());
            }
            for item in items {
                let priv_flag = if item.privacy_blocked {
                    " [PRIVACY]"
                } else {
                    ""
                };
                println!(
                    "{:>6} µs | {:<8} | {:<14} | {}{} -> {}",
                    item.latency_us,
                    item.stage,
                    item.route_id,
                    item.query,
                    priv_flag,
                    item.target_url
                );
            }
            Ok(())
        }
        Commands::Model { action } => match action {
            ModelAction::Pull { model } => model::pull_model(&model).await,
        },
        Commands::Import { source } => match source {
            ImportSource::Bangs { file } => {
                let dest = default_bangs_path();
                let count = import_bangs_from_file(&file, &dest)?;
                println!("Imported {count} bangs -> {}", dest.display());
                Ok(())
            }
            ImportSource::Bookmarks => {
                let (cfg, _) = load_or_create_config(&cfg_path)?;
                let found = discover_bookmark_paths(&cfg.bookmarks);
                let items = load_all_bookmarks(&cfg.bookmarks);
                println!("Discovered {} bookmark source(s):", found.len());
                for (b, p) in found {
                    println!("  - {b}: {}", p.display());
                }
                println!("Indexed {} unique bookmarks (read-only).", items.len());
                Ok(())
            }
            ImportSource::Raycast { file, write } => {
                let (mut cfg, _) = load_or_create_config(&cfg_path)?;
                let routes = parse_raycast_quicklinks(&file)?;
                println!("Parsed {} Raycast quicklink(s):", routes.len());
                for r in &routes {
                    println!("  - {} ({}) -> {}", r.id, r.name, r.url_template);
                }
                if write {
                    for r in routes {
                        if !cfg.routes.iter().any(|existing| existing.id == r.id) {
                            cfg.routes.push(r);
                        }
                    }
                    CompiledConfig::compile(cfg.clone())?;
                    write_config(&cfg_path, &cfg)?;
                    println!("Updated {}", cfg_path.display());
                } else {
                    println!(
                        "Run again with --write to append them to {}",
                        cfg_path.display()
                    );
                }
                Ok(())
            }
        },
        Commands::Config { action } => match action {
            ConfigAction::Init => {
                let (_, created) = load_or_create_config(&cfg_path)?;
                if created {
                    println!("Created starter config at {}", cfg_path.display());
                } else {
                    println!("Config already exists at {}", cfg_path.display());
                }
                Ok(())
            }
            ConfigAction::Path => {
                println!("{}", cfg_path.display());
                Ok(())
            }
            ConfigAction::Check => {
                let (cfg, _) = load_or_create_config(&cfg_path)?;
                let compiled = CompiledConfig::compile(cfg)?;
                println!(
                    "Config OK: {} routes, {} bangs, {} regex patterns",
                    compiled.raw.routes.len(),
                    compiled.bang_to_route.len(),
                    compiled.patterns.len()
                );
                Ok(())
            }
        },
    }
}

fn validate_serve_auth(
    addr: SocketAddr,
    api_key: Option<&str>,
    allow_unauthenticated: bool,
) -> Result<()> {
    let has_key = api_key.map(str::trim).filter(|s| !s.is_empty()).is_some();
    if !addr.ip().is_loopback() && !has_key {
        if !allow_unauthenticated {
            anyhow::bail!(
                "Refusing to bind non-loopback address {addr} without authentication: pass --api-key (or set MCP_API_KEY), or pass --allow-unauthenticated (or MCP_ALLOW_UNAUTHENTICATED=1) to explicitly allow unauthenticated access"
            );
        }
        warn!(
            "Binding non-loopback address {addr} without API key (--allow-unauthenticated enabled)"
        );
    }
    Ok(())
}

async fn run_serve(
    cfg_path: PathBuf,
    db_path: PathBuf,
    bind_override: Option<String>,
    port_override: Option<u16>,
    api_key: Option<String>,
    allow_unauthenticated: bool,
) -> Result<()> {
    let (mut raw_cfg, created) = load_or_create_config(&cfg_path)?;
    if created {
        info!("Created starter config at {}", cfg_path.display());
    }
    if let Some(ref b) = bind_override {
        raw_cfg.server.bind = b.clone();
    }
    if let Some(p) = port_override {
        raw_cfg.server.port = p;
    }
    let compiled = Arc::new(CompiledConfig::compile(raw_cfg)?);
    let bind = compiled.raw.server.bind.clone();
    let port = compiled.raw.server.port;
    let addr: SocketAddr = format!("{bind}:{port}")
        .parse()
        .with_context(|| format!("Invalid bind address '{bind}:{port}'"))?;
    let api_key = api_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty());
    validate_serve_auth(addr, api_key.as_deref(), allow_unauthenticated)?;

    pipeline::privacy::warm_up();
    let store = Arc::new(Store::open(&db_path)?);
    let bangs = Arc::new(BangMap::load_with_builtins(&default_bangs_path()));
    let bookmarks = load_all_bookmarks(&compiled.raw.bookmarks);
    let exemplars = store.list_exemplars().unwrap_or_default();
    let semantic = SemanticIndex::build(&compiled, &exemplars);
    let llm = Arc::new(LlmClient::new());

    let shared_cfg = Arc::new(RwLock::new(compiled.clone()));
    let bm_paths = discover_bookmark_paths(&compiled.raw.bookmarks);
    let shared_bookmarks = Arc::new(RwLock::new(Arc::new(bookmarks)));
    let shared_semantic = Arc::new(RwLock::new(Arc::new(semantic)));

    let _cfg_watcher = match spawn_config_watcher(
        cfg_path.clone(),
        shared_cfg.clone(),
        store.clone(),
        shared_semantic.clone(),
        shared_bookmarks.clone(),
    ) {
        Ok(w) => Some(w),
        Err(e) => {
            warn!("Config hot-reload disabled: {e}");
            None
        }
    };
    let _bm_watcher = importers::bookmarks::spawn_bookmarks_watcher(
        shared_cfg.clone(),
        shared_bookmarks.clone(),
        bm_paths,
    );

    let (bm_count, sem_engine) = {
        let b = shared_bookmarks.read().await.len();
        let e = shared_semantic.read().await.engine_name();
        (b, e)
    };
    info!(
        "qroute v{} listening on http://{} ({} routes, {} bangs, {} bookmarks, semantic={})",
        env!("CARGO_PKG_VERSION"),
        addr,
        compiled.raw.routes.len(),
        bangs.len(),
        bm_count,
        sem_engine
    );
    info!("Browser search URL: http://{addr}/?q=%s");
    info!("Inspector Web UI:   http://{addr}/");
    info!("MCP Streamable HTTP: http://{addr}/mcp");

    let state = AppState {
        config_path: cfg_path,
        cfg: shared_cfg,
        store,
        bangs,
        bookmarks: shared_bookmarks,
        semantic: shared_semantic,
        llm,
        api_key,
    };

    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind {addr}"))?;

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn run_mcp(cfg_path: PathBuf, db_path: PathBuf) -> Result<()> {
    let (raw_cfg, _created) = load_or_create_config(&cfg_path)?;
    let compiled = Arc::new(CompiledConfig::compile(raw_cfg)?);
    pipeline::privacy::warm_up();
    let store = Arc::new(Store::open(&db_path)?);
    let bangs = Arc::new(BangMap::load_with_builtins(&default_bangs_path()));
    let bookmarks = load_all_bookmarks(&compiled.raw.bookmarks);
    let exemplars = store.list_exemplars().unwrap_or_default();
    let semantic = Arc::new(SemanticIndex::build(&compiled, &exemplars));
    let llm = Arc::new(LlmClient::new());

    let state = AppState {
        config_path: cfg_path,
        cfg: Arc::new(RwLock::new(compiled)),
        store,
        bangs,
        bookmarks: Arc::new(RwLock::new(Arc::new(bookmarks))),
        semantic: Arc::new(RwLock::new(semantic)),
        llm,
        api_key: None,
    };

    mcp::run_stdio(state).await
}

async fn run_test(
    cfg_path: &Path,
    db_path: &Path,
    query: &str,
    as_json: bool,
    allow_llm: bool,
) -> Result<()> {
    let (raw_cfg, _) = load_or_create_config(cfg_path)?;
    let compiled = CompiledConfig::compile(raw_cfg)?;
    let store = Store::open(db_path)?;
    let bangs = BangMap::load_with_builtins(&default_bangs_path());
    let bookmarks = load_all_bookmarks(compiled.bookmarks_ref());
    let exemplars = store.list_exemplars().unwrap_or_default();
    let semantic = SemanticIndex::build(&compiled, &exemplars);
    let llm = LlmClient::new();

    let trace = route_query(
        query,
        PipelineDeps {
            cfg: &compiled,
            store: &store,
            bangs: &bangs,
            bookmarks: &bookmarks,
            semantic: &semantic,
            llm: &llm,
        },
        allow_llm,
    )
    .await;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&trace)?);
        return Ok(());
    }

    println!("Query:       {}", trace.query);
    println!(
        "Route:       {} ({} — {})",
        trace.route_id, trace.stage, trace.reason
    );
    println!("Target URL:  {}", trace.target_url);
    if let Some(rw) = &trace.rewritten_query {
        println!("Rewritten:   {rw}");
    }
    println!(
        "Privacy:     {}",
        if trace.privacy.blocked {
            format!("BLOCKED ({})", trace.privacy.reasons.join(", "))
        } else {
            "clean".into()
        }
    );
    println!(
        "Total time:  {} µs ({:.2} ms)",
        trace.total_us,
        trace.total_us as f64 / 1000.0
    );
    println!("Stages:");
    for st in &trace.timings {
        println!("  - {:<8} {:>6} µs  {}", st.stage, st.elapsed_us, st.result);
    }
    if !trace.semantic_candidates.is_empty() {
        println!(
            "Semantic ({}, margin={:.3}):",
            trace.semantic_engine, trace.semantic_margin
        );
        for c in &trace.semantic_candidates {
            println!(
                "  - {:<14} {:.3}  \"{}\"",
                c.route_id, c.score, c.matched_text
            );
        }
    }
    if let Some(skip) = &trace.llm_skipped_reason {
        println!("LLM skipped: {skip}");
    }
    if let Some(err) = &trace.llm_error {
        println!("LLM detail:  {err}");
    }
    Ok(())
}

fn run_fix(
    cfg_path: &Path,
    db_path: &Path,
    route_id: &str,
    query_override: Option<String>,
) -> Result<()> {
    let (raw_cfg, _) = load_or_create_config(cfg_path)?;
    let compiled = CompiledConfig::compile(raw_cfg)?;
    let route = compiled
        .route(route_id)
        .with_context(|| format!("Unknown route_id '{route_id}'"))?;
    let store = Store::open(db_path)?;

    let (query, wrong) = if let Some(q) = query_override {
        (q, None)
    } else {
        let last = store
            .recent_history(1)?
            .into_iter()
            .next()
            .context("No history found; pass --query explicitly")?;
        (last.query, Some(last.route_id))
    };

    let target_url = render_url_template(&route.url_template, &query, &HashMap::new());
    store.record_correction(&query, wrong.as_deref(), route_id, &target_url)?;
    println!("Learned correction: \"{query}\" -> {route_id} ({target_url})");
    Ok(())
}

async fn run_doctor(cfg_path: &Path, db_path: &Path) -> Result<()> {
    println!("qroute doctor (v{})", env!("CARGO_PKG_VERSION"));
    let (raw_cfg, created) = load_or_create_config(cfg_path)?;
    println!(
        "Config:     {} ({})",
        cfg_path.display(),
        if created { "created starter" } else { "found" }
    );
    let compiled = CompiledConfig::compile(raw_cfg)?;
    println!("Routes:     {} valid routes", compiled.raw.routes.len());
    println!("Database:   {}", db_path.display());

    let bangs = BangMap::load_with_builtins(&default_bangs_path());
    println!("Bangs:      {} triggers loaded", bangs.len());

    let bm_paths = discover_bookmark_paths(&compiled.raw.bookmarks);
    let bm_count = load_all_bookmarks(&compiled.raw.bookmarks).len();
    println!(
        "Bookmarks:  {} unique items across {} browser file(s)",
        bm_count,
        bm_paths.len()
    );

    let llm = &compiled.raw.llm;
    let key_status = if llm.is_local() {
        "local (no key needed)"
    } else if llm.resolved_api_key().is_some() {
        "API key present"
    } else {
        "no API key set (Stage 3 skipped cleanly)"
    };
    println!(
        "LLM Stage3: provider={} model={} ai_tier={} ({key_status})",
        llm.provider,
        llm.resolved_model(),
        compiled.raw.defaults.ai_tier
    );

    let url = format!("http://127.0.0.1:{}/api/health", compiled.raw.server.port);
    let client = proxy::apply_proxy(reqwest::Client::builder())
        .map_err(|e| anyhow::anyhow!(e))?
        .timeout(std::time::Duration::from_millis(800))
        .build()?;
    match client.get(&url).send().await {
        Ok(r) if r.status().is_success() => {
            println!(
                "Daemon:     RUNNING at http://127.0.0.1:{}",
                compiled.raw.server.port
            );
        }
        _ => {
            println!("Daemon:     NOT RUNNING (start with `qroute serve` or `qroute install`)");
        }
    }

    println!("\nBrowser search engine URL:");
    println!("  http://127.0.0.1:{}/?q=%s", compiled.raw.server.port);
    println!(
        "Suggestions URL (OpenSearch):\n  http://127.0.0.1:{}/suggest?q=%s",
        compiled.raw.server.port
    );
    Ok(())
}

impl CompiledConfig {
    fn bookmarks_ref(&self) -> &config::BookmarksConfig {
        &self.raw.bookmarks
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    info!("Shutting down qroute...");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_loopback_bind_requires_auth_or_explicit_opt_in() {
        let loopback: SocketAddr = "127.0.0.1:4190".parse().unwrap();
        let loopback_v6: SocketAddr = "[::1]:4190".parse().unwrap();
        let all_ifaces: SocketAddr = "0.0.0.0:4190".parse().unwrap();
        let lan: SocketAddr = "192.168.1.50:4190".parse().unwrap();

        assert!(validate_serve_auth(loopback, None, false).is_ok());
        assert!(validate_serve_auth(loopback_v6, None, false).is_ok());

        assert!(validate_serve_auth(all_ifaces, None, false).is_err());
        assert!(validate_serve_auth(all_ifaces, Some("   "), false).is_err());
        assert!(validate_serve_auth(lan, None, false).is_err());

        assert!(validate_serve_auth(all_ifaces, Some("my-secret"), false).is_ok());
        assert!(validate_serve_auth(all_ifaces, None, true).is_ok());
    }
}
