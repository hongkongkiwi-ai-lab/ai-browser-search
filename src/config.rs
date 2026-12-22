use anyhow::{bail, Context, Result};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::{error, info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub defaults: DefaultsConfig,
    pub escape_hatches: EscapeConfig,
    pub privacy: PrivacyConfig,
    pub semantic: SemanticConfig,
    pub llm: LlmConfig,
    pub bookmarks: BookmarksConfig,
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub port: u16,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1".to_string(),
            port: 4190,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    pub web_search: String,
    pub ai_chat: String,
    /// One of: "off", "local", "cloud", "hybrid"
    pub ai_tier: String,
    pub llm_timeout_ms: u64,
    pub min_confidence: f32,
    pub history_limit: usize,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            web_search: "google".to_string(),
            ai_chat: "perplexity".to_string(),
            ai_tier: "hybrid".to_string(),
            llm_timeout_ms: 250,
            min_confidence: 0.70,
            history_limit: 5000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EscapeConfig {
    pub force_search_prefix: String,
    pub force_ai_suffix: String,
    pub bang_prefix: String,
}

impl Default for EscapeConfig {
    fn default() -> Self {
        Self {
            force_search_prefix: "\\".to_string(),
            force_ai_suffix: "?".to_string(),
            bang_prefix: "!".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    pub block_patterns: Vec<String>,
    pub allow_cloud_ai: bool,
    pub local_only_domains: Vec<String>,
    pub entropy_threshold: f64,
    pub entropy_min_len: usize,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            block_patterns: Vec::new(),
            allow_cloud_ai: true,
            local_only_domains: vec![
                "local".to_string(),
                "internal".to_string(),
                "corp".to_string(),
                "lan".to_string(),
                "ts.net".to_string(),
            ],
            entropy_threshold: 4.3,
            entropy_min_len: 24,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SemanticConfig {
    pub enabled: bool,
    pub model: String,
    pub min_score: f32,
    pub lexical_min_score: f32,
    pub min_margin: f32,
}

impl Default for SemanticConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model: "bge-small-en-v1.5".to_string(),
            min_score: 0.82,
            lexical_min_score: 0.55,
            min_margin: 0.12,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    /// One of: "groq", "cerebras", "gemini", "openai", "ollama"
    pub provider: String,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub api_key_env: Option<String>,
    pub api_key: Option<String>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: "groq".to_string(),
            model: None,
            endpoint: None,
            api_key_env: None,
            api_key: None,
        }
    }
}

impl LlmConfig {
    pub fn resolved_api_key(&self) -> Option<String> {
        if let Some(key) = &self.api_key {
            let k = key.trim();
            if !k.is_empty() {
                return Some(k.to_string());
            }
        }
        if let Some(env_name) = &self.api_key_env {
            if let Ok(v) = std::env::var(env_name) {
                let k = v.trim();
                if !k.is_empty() {
                    return Some(k.to_string());
                }
            }
        }
        let default_env = match self.provider.as_str() {
            "groq" => "GROQ_API_KEY",
            "cerebras" => "CEREBRAS_API_KEY",
            "gemini" => "GEMINI_API_KEY",
            "openai" => "OPENAI_API_KEY",
            _ => return None,
        };
        std::env::var(default_env)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn resolved_model(&self) -> String {
        if let Some(m) = &self.model {
            if !m.trim().is_empty() {
                return m.clone();
            }
        }
        match self.provider.as_str() {
            "groq" => "llama-3.1-8b-instant",
            "cerebras" => "llama3.1-8b",
            "gemini" => "gemini-2.0-flash-lite",
            "openai" => "gpt-4o-mini",
            "ollama" => "qwen2.5:1.5b",
            _ => "llama-3.1-8b-instant",
        }
        .to_string()
    }

    pub fn resolved_endpoint(&self) -> String {
        if let Some(ep) = &self.endpoint {
            if !ep.trim().is_empty() {
                return ep.clone();
            }
        }
        match self.provider.as_str() {
            "groq" => "https://api.groq.com/openai/v1/chat/completions",
            "cerebras" => "https://api.cerebras.ai/v1/chat/completions",
            "gemini" => "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
            "openai" => "https://api.openai.com/v1/chat/completions",
            "ollama" => "http://127.0.0.1:11434/v1/chat/completions",
            _ => "https://api.groq.com/openai/v1/chat/completions",
        }
        .to_string()
    }

    pub fn is_local(&self) -> bool {
        if self.provider == "ollama" {
            return true;
        }
        let ep = self.resolved_endpoint();
        ep.contains("127.0.0.1") || ep.contains("localhost") || ep.contains("[::1]")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BookmarksConfig {
    pub enabled: bool,
    pub browsers: Vec<String>,
    pub paths: Vec<PathBuf>,
}

impl Default for BookmarksConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            browsers: vec![
                "chrome".to_string(),
                "arc".to_string(),
                "brave".to_string(),
                "edge".to_string(),
                "firefox".to_string(),
            ],
            paths: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub bangs: Vec<String>,
    pub url_template: String,
    #[serde(default)]
    pub fallback_url: Option<String>,
    #[serde(default)]
    pub patterns: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub examples: Vec<String>,
    #[serde(default)]
    pub rewrite_query: bool,
    #[serde(default)]
    pub skip_semantic: bool,
}

fn default_category() -> String {
    "search".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            defaults: DefaultsConfig::default(),
            escape_hatches: EscapeConfig::default(),
            privacy: PrivacyConfig::default(),
            semantic: SemanticConfig::default(),
            llm: LlmConfig::default(),
            bookmarks: BookmarksConfig::default(),
            routes: default_routes(),
        }
    }
}

pub fn default_routes() -> Vec<RouteConfig> {
    vec![
        RouteConfig {
            id: "google".into(),
            name: "Google Search".into(),
            category: "search".into(),
            bangs: vec!["g".into(), "google".into()],
            url_template: "https://www.google.com/search?q={query}".into(),
            fallback_url: Some("https://www.google.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "General web search fallback".into(),
            examples: vec!["weather in tokyo".into(), "best mechanical keyboard".into()],
            rewrite_query: false,
            skip_semantic: true,
        },
        RouteConfig {
            id: "ddg".into(),
            name: "DuckDuckGo".into(),
            category: "search".into(),
            bangs: vec!["ddg".into()],
            url_template: "https://duckduckgo.com/?q={query}".into(),
            fallback_url: Some("https://duckduckgo.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Privacy-focused web search".into(),
            examples: vec![],
            rewrite_query: false,
            skip_semantic: true,
        },
        RouteConfig {
            id: "perplexity".into(),
            name: "Perplexity AI".into(),
            category: "ai".into(),
            bangs: vec!["p".into(), "pplx".into(), "ai".into()],
            url_template: "https://www.perplexity.ai/?q={query}".into(),
            fallback_url: Some("https://www.perplexity.ai".into()),
            patterns: vec![],
            aliases: vec![],
            description: "AI answer engine for complex questions, comparisons, and explanations".into(),
            examples: vec![
                "why is rust borrow checker rejecting mutable ref in loop".into(),
                "compare postgres vs sqlite for single node apps".into(),
                "explain zero knowledge proofs simply".into(),
            ],
            rewrite_query: false,
            skip_semantic: false,
        },
        RouteConfig {
            id: "chatgpt".into(),
            name: "ChatGPT".into(),
            category: "ai".into(),
            bangs: vec!["cg".into(), "gpt".into()],
            url_template: "https://chatgpt.com/?q={query}".into(),
            fallback_url: Some("https://chatgpt.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "OpenAI ChatGPT assistant".into(),
            examples: vec!["draft an email apologizing for a delayed release".into()],
            rewrite_query: false,
            skip_semantic: false,
        },
        RouteConfig {
            id: "claude".into(),
            name: "Claude".into(),
            category: "ai".into(),
            bangs: vec!["cl".into(), "claude".into()],
            url_template: "https://claude.ai/new?q={query}".into(),
            fallback_url: Some("https://claude.ai/new".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Anthropic Claude assistant".into(),
            examples: vec!["review this architecture tradeoff".into()],
            rewrite_query: false,
            skip_semantic: false,
        },
        RouteConfig {
            id: "github".into(),
            name: "GitHub Search".into(),
            category: "nav".into(),
            bangs: vec!["gh".into(), "github".into()],
            url_template: "https://github.com/search?q={query}".into(),
            fallback_url: Some("https://github.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Search GitHub repositories, code, issues, and pull requests".into(),
            examples: vec![
                "tokio github".into(),
                "axum repository".into(),
                "open source rust search router repo".into(),
            ],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "github_repo".into(),
            name: "GitHub Repository".into(),
            category: "nav".into(),
            bangs: vec!["repo".into()],
            url_template: "https://github.com/{owner}/{repo}".into(),
            fallback_url: Some("https://github.com".into()),
            patterns: vec![r"^(?P<owner>[a-zA-Z0-9_.-]+)/(?P<repo>[a-zA-Z0-9_.-]+)$".into()],
            aliases: vec![],
            description: "Jump straight to a GitHub owner/repo path".into(),
            examples: vec!["tokio-rs/axum".into(), "BurntSushi/ripgrep".into()],
            rewrite_query: false,
            skip_semantic: true,
        },
        RouteConfig {
            id: "docs_rs".into(),
            name: "docs.rs".into(),
            category: "tool".into(),
            bangs: vec!["rs".into(), "docsrs".into(), "crate".into()],
            url_template: "https://docs.rs/releases/search?query={query}".into(),
            fallback_url: Some("https://docs.rs".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Rust crate documentation on docs.rs".into(),
            examples: vec!["rusqlite crate docs".into(), "axum router documentation".into(), "serde deserialize rust docs".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "mdn".into(),
            name: "MDN Web Docs".into(),
            category: "tool".into(),
            bangs: vec!["mdn".into()],
            url_template: "https://developer.mozilla.org/en-US/search?q={query}".into(),
            fallback_url: Some("https://developer.mozilla.org".into()),
            patterns: vec![],
            aliases: vec![],
            description: "JavaScript, TypeScript, CSS, HTML, and Web API documentation".into(),
            examples: vec!["mdn fetch api".into(), "css grid template columns mdn".into(), "abortcontroller web api".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "stackoverflow".into(),
            name: "Stack Overflow".into(),
            category: "tool".into(),
            bangs: vec!["so".into()],
            url_template: "https://stackoverflow.com/search?q={query}".into(),
            fallback_url: Some("https://stackoverflow.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Programming Q&A and error troubleshooting".into(),
            examples: vec!["stack overflow python asyncio gather error".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "npm".into(),
            name: "npm".into(),
            category: "tool".into(),
            bangs: vec!["npm".into()],
            url_template: "https://www.npmjs.com/search?q={query}".into(),
            fallback_url: Some("https://www.npmjs.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Node.js and JavaScript packages on npm".into(),
            examples: vec!["zod npm package".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "pypi".into(),
            name: "PyPI".into(),
            category: "tool".into(),
            bangs: vec!["py".into(), "pypi".into()],
            url_template: "https://pypi.org/search/?q={query}".into(),
            fallback_url: Some("https://pypi.org".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Python packages on PyPI".into(),
            examples: vec!["fastapi pypi".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "youtube".into(),
            name: "YouTube".into(),
            category: "media".into(),
            bangs: vec!["yt".into(), "youtube".into()],
            url_template: "https://www.youtube.com/results?search_query={query}".into(),
            fallback_url: Some("https://www.youtube.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Videos, tutorials, talks, and music on YouTube".into(),
            examples: vec!["jonhoo rust streams video".into(), "conference talk distributed systems".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "wikipedia".into(),
            name: "Wikipedia".into(),
            category: "search".into(),
            bangs: vec!["w".into(), "wiki".into()],
            url_template: "https://en.wikipedia.org/wiki/Special:Search?search={query}".into(),
            fallback_url: Some("https://en.wikipedia.org".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Encyclopedia articles, history, biographies, and definitions".into(),
            examples: vec!["shannon entropy wikipedia".into(), "history of tcp ip".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "hn".into(),
            name: "Hacker News".into(),
            category: "search".into(),
            bangs: vec!["hn".into()],
            url_template: "https://hn.algolia.com/?q={query}".into(),
            fallback_url: Some("https://news.ycombinator.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Hacker News discussions and Show HN launches".into(),
            examples: vec!["show hn local search router".into(), "sqlite production hacker news".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "reddit".into(),
            name: "Reddit".into(),
            category: "search".into(),
            bangs: vec!["r".into(), "reddit".into()],
            url_template: "https://www.reddit.com/search/?q={query}".into(),
            fallback_url: Some("https://www.reddit.com".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Community reviews, discussions, and troubleshooting on Reddit".into(),
            examples: vec!["best mac mini dock reddit".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "maps".into(),
            name: "Google Maps".into(),
            category: "nav".into(),
            bangs: vec!["m".into(), "maps".into()],
            url_template: "https://www.google.com/maps/search/{query}".into(),
            fallback_url: Some("https://www.google.com/maps".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Maps, directions, addresses, and local places".into(),
            examples: vec!["coffee near shibuya station".into(), "directions to sfo airport".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
        RouteConfig {
            id: "translate".into(),
            name: "DeepL Translate".into(),
            category: "tool".into(),
            bangs: vec!["tr".into(), "deepl".into()],
            url_template: "https://www.deepl.com/translator#{1}/{2}/{rest}".into(),
            fallback_url: Some("https://www.deepl.com/translator".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Multi-arg translation: !tr en ja hello world".into(),
            examples: vec!["translate hello world to japanese".into()],
            rewrite_query: false,
            skip_semantic: true,
        },
        RouteConfig {
            id: "linear".into(),
            name: "Linear Issue".into(),
            category: "nav".into(),
            bangs: vec!["lin".into()],
            url_template: "https://linear.app/search?q={raw_query}".into(),
            fallback_url: Some("https://linear.app".into()),
            patterns: vec![r"^(?P<ticket>[A-Z]{2,6}-\d+)$".into()],
            aliases: vec!["linear".into()],
            description: "Open or search Linear tickets like ENG-123".into(),
            examples: vec!["ENG-123".into()],
            rewrite_query: false,
            skip_semantic: true,
        },
        RouteConfig {
            id: "arxiv".into(),
            name: "arXiv".into(),
            category: "search".into(),
            bangs: vec!["arxiv".into(), "paper".into()],
            url_template: "https://arxiv.org/search/?query={query}&searchtype=all".into(),
            fallback_url: Some("https://arxiv.org".into()),
            patterns: vec![],
            aliases: vec![],
            description: "Academic preprints and machine learning papers on arXiv".into(),
            examples: vec!["attention is all you need arxiv".into()],
            rewrite_query: true,
            skip_semantic: false,
        },
    ]
}

#[derive(Debug, Clone)]
pub struct CompiledPattern {
    pub regex: Regex,
    pub route_idx: usize,
}

#[derive(Debug)]
pub struct CompiledConfig {
    pub raw: Config,
    pub route_by_id: HashMap<String, usize>,
    pub bang_to_route: HashMap<String, usize>,
    pub alias_to_route: HashMap<String, usize>,
    pub patterns: Vec<CompiledPattern>,
    pub privacy_patterns: Vec<Regex>,
}

impl CompiledConfig {
    pub fn compile(cfg: Config) -> Result<Self> {
        let mut route_by_id = HashMap::new();
        let mut bang_to_route = HashMap::new();
        let mut alias_to_route = HashMap::new();
        let mut patterns = Vec::new();
        let mut seen = HashSet::new();

        match cfg.defaults.ai_tier.as_str() {
            "off" | "local" | "cloud" | "hybrid" => {}
            other => bail!("Invalid defaults.ai_tier '{other}'; expected off|local|cloud|hybrid"),
        }

        for (idx, r) in cfg.routes.iter().enumerate() {
            if r.id.trim().is_empty() {
                bail!("Route at index {idx} has empty id");
            }
            if !seen.insert(r.id.clone()) {
                bail!("Duplicate route id '{}'", r.id);
            }
            route_by_id.insert(r.id.clone(), idx);

            for b in &r.bangs {
                bang_to_route.insert(b.to_lowercase(), idx);
            }
            for a in &r.aliases {
                alias_to_route.insert(a.to_lowercase(), idx);
            }
            for pat in &r.patterns {
                let regex = Regex::new(pat)
                    .with_context(|| format!("Invalid regex pattern '{pat}' in route '{}'", r.id))?;
                patterns.push(CompiledPattern {
                    regex,
                    route_idx: idx,
                });
            }
        }

        if !route_by_id.contains_key(&cfg.defaults.web_search) {
            bail!(
                "defaults.web_search '{}' does not match any route id",
                cfg.defaults.web_search
            );
        }
        if !route_by_id.contains_key(&cfg.defaults.ai_chat) {
            bail!(
                "defaults.ai_chat '{}' does not match any route id",
                cfg.defaults.ai_chat
            );
        }

        let mut privacy_patterns = Vec::new();
        for pat in &cfg.privacy.block_patterns {
            let re = Regex::new(pat)
                .with_context(|| format!("Invalid privacy.block_patterns regex '{pat}'"))?;
            privacy_patterns.push(re);
        }

        Ok(Self {
            raw: cfg,
            route_by_id,
            bang_to_route,
            alias_to_route,
            patterns,
            privacy_patterns,
        })
    }

    pub fn route(&self, id: &str) -> Option<&RouteConfig> {
        self.route_by_id.get(id).map(|&i| &self.raw.routes[i])
    }

    pub fn default_web_route(&self) -> &RouteConfig {
        &self.raw.routes[self.route_by_id[&self.raw.defaults.web_search]]
    }

    pub fn default_ai_route(&self) -> &RouteConfig {
        &self.raw.routes[self.route_by_id[&self.raw.defaults.ai_chat]]
    }
}

pub fn default_config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("qroute")
        .join("config.toml")
}

pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("qroute")
}

pub fn default_db_path() -> PathBuf {
    default_data_dir().join("state.db")
}

pub fn default_bangs_path() -> PathBuf {
    default_data_dir().join("bangs.json")
}

pub fn default_models_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("qroute")
        .join("models")
}

pub fn load_or_create_config(path: &Path) -> Result<(Config, bool)> {
    if !path.exists() {
        let cfg = Config::default();
        write_config(path, &cfg)?;
        return Ok((cfg, true));
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read config at {}", path.display()))?;
    let cfg: Config = toml::from_str(&text)
        .with_context(|| format!("Failed to parse TOML config at {}", path.display()))?;
    Ok((cfg, false))
}

pub fn write_config(path: &Path, cfg: &Config) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create config dir {}", parent.display()))?;
    }
    let toml_text = toml::to_string_pretty(cfg).context("Failed to serialize config to TOML")?;
    std::fs::write(path, toml_text)
        .with_context(|| format!("Failed to write config at {}", path.display()))?;
    Ok(())
}

pub fn render_url_template(
    template: &str,
    query: &str,
    named_captures: &HashMap<String, String>,
) -> String {
    let trimmed = query.trim();
    let encoded_query = urlencoding::encode(trimmed);
    let mut out = template
        .replace("{query}", &encoded_query)
        .replace("{raw_query}", trimmed);

    // Multi-arg Trovu-style placeholders: {1}, {2}, ..., {rest}
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut max_pos = 0usize;
    for i in 1..=9 {
        let marker = format!("{{{i}}}");
        if out.contains(&marker) {
            max_pos = max_pos.max(i);
            let val = tokens.get(i - 1).copied().unwrap_or("");
            out = out.replace(&marker, &urlencoding::encode(val));
        }
    }
    if out.contains("{rest}") {
        let rest = if tokens.len() > max_pos {
            tokens[max_pos..].join(" ")
        } else {
            String::new()
        };
        out = out.replace("{rest}", &urlencoding::encode(&rest));
    }

    for (k, v) in named_captures {
        let marker = format!("{{{k}}}");
        if out.contains(&marker) {
            out = out.replace(&marker, &urlencoding::encode(v));
        }
        let raw_marker = format!("{{raw_{k}}}");
        if out.contains(&raw_marker) {
            out = out.replace(&raw_marker, v);
        }
    }
    out
}

pub fn spawn_config_watcher(
    path: PathBuf,
    shared: Arc<RwLock<Arc<CompiledConfig>>>,
) -> Result<RecommendedWatcher> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(8);
    let watch_path = path.clone();

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        match res {
            Ok(ev) => {
                if ev.kind.is_modify() || ev.kind.is_create() {
                    let _ = tx.try_send(());
                }
            }
            Err(e) => warn!("Config watch error: {e}"),
        }
    })
    .context("Failed to initialize config file watcher")?;

    let target = path.parent().unwrap_or(&path);
    watcher
        .watch(target, RecursiveMode::NonRecursive)
        .with_context(|| format!("Failed to watch {}", target.display()))?;

    tokio::spawn(async move {
        while rx.recv().await.is_some() {
            // Debounce rapid editor saves
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            while rx.try_recv().is_ok() {}
            match std::fs::read_to_string(&watch_path) {
                Ok(text) => match toml::from_str::<Config>(&text) {
                    Ok(cfg) => match CompiledConfig::compile(cfg) {
                        Ok(compiled) => {
                            let mut guard = shared.write().await;
                            *guard = Arc::new(compiled);
                            info!("Hot-reloaded config from {}", watch_path.display());
                        }
                        Err(e) => error!("Config reload validation failed: {e}"),
                    },
                    Err(e) => error!("Config reload parse failed: {e}"),
                },
                Err(e) => error!("Failed reading config during reload: {e}"),
            }
        }
    });

    Ok(watcher)
}
