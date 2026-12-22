use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BangEntry {
    pub trigger: String,
    pub name: String,
    pub url_template: String,
    pub domain: String,
}

impl BangEntry {
    pub fn format_url(&self, query: &str) -> String {
        let enc = urlencoding::encode(query.trim());
        self.url_template
            .replace("{{{s}}}", &enc)
            .replace("{query}", &enc)
            .replace("%s", &enc)
    }

    pub fn base_url(&self) -> String {
        if self.domain.starts_with("http://") || self.domain.starts_with("https://") {
            self.domain.clone()
        } else {
            format!("https://{}", self.domain)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BangMap {
    pub entries: HashMap<String, BangEntry>,
}

impl BangMap {
    pub fn get(&self, trigger: &str) -> Option<&BangEntry> {
        self.entries.get(&trigger.to_lowercase())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn load_with_builtins(path: &Path) -> Self {
        let mut entries = builtin_bangs();
        if path.exists() {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(extra) = serde_json::from_str::<Vec<BangEntry>>(&text) {
                    for e in extra {
                        entries.insert(e.trigger.to_lowercase(), e);
                    }
                }
            }
        }
        Self { entries }
    }
}

pub fn builtin_bangs() -> HashMap<String, BangEntry> {
    let raw = [
        ("g", "Google", "https://www.google.com/search?q={query}", "google.com"),
        ("ddg", "DuckDuckGo", "https://duckduckgo.com/?q={query}", "duckduckgo.com"),
        ("k", "Kagi", "https://kagi.com/search?q={query}", "kagi.com"),
        ("br", "Brave Search", "https://search.brave.com/search?q={query}", "search.brave.com"),
        ("p", "Perplexity", "https://www.perplexity.ai/?q={query}", "perplexity.ai"),
        ("cg", "ChatGPT", "https://chatgpt.com/?q={query}", "chatgpt.com"),
        ("cl", "Claude", "https://claude.ai/new?q={query}", "claude.ai"),
        ("gh", "GitHub", "https://github.com/search?q={query}", "github.com"),
        ("gl", "GitLab", "https://gitlab.com/search?search={query}", "gitlab.com"),
        ("so", "Stack Overflow", "https://stackoverflow.com/search?q={query}", "stackoverflow.com"),
        ("rs", "docs.rs", "https://docs.rs/releases/search?query={query}", "docs.rs"),
        ("cr", "crates.io", "https://crates.io/search?q={query}", "crates.io"),
        ("npm", "npm", "https://www.npmjs.com/search?q={query}", "npmjs.com"),
        ("pypi", "PyPI", "https://pypi.org/search/?q={query}", "pypi.org"),
        ("mdn", "MDN", "https://developer.mozilla.org/en-US/search?q={query}", "developer.mozilla.org"),
        ("w", "Wikipedia", "https://en.wikipedia.org/wiki/Special:Search?search={query}", "en.wikipedia.org"),
        ("yt", "YouTube", "https://www.youtube.com/results?search_query={query}", "youtube.com"),
        ("r", "Reddit", "https://www.reddit.com/search/?q={query}", "reddit.com"),
        ("hn", "Hacker News", "https://hn.algolia.com/?q={query}", "hn.algolia.com"),
        ("x", "X / Twitter", "https://x.com/search?q={query}", "x.com"),
        ("m", "Google Maps", "https://www.google.com/maps/search/{query}", "maps.google.com"),
        ("amz", "Amazon", "https://www.amazon.com/s?k={query}", "amazon.com"),
        ("arxiv", "arXiv", "https://arxiv.org/search/?query={query}&searchtype=all", "arxiv.org"),
        ("imdb", "IMDb", "https://www.imdb.com/find/?q={query}", "imdb.com"),
        ("sp", "Spotify", "https://open.spotify.com/search/{query}", "open.spotify.com"),
        ("wa", "WolframAlpha", "https://www.wolframalpha.com/input?i={query}", "wolframalpha.com"),
        ("caniuse", "Can I Use", "https://caniuse.com/?search={query}", "caniuse.com"),
        ("hf", "Hugging Face", "https://huggingface.co/search/full-text?q={query}", "huggingface.co"),
        ("pkg", "pkg.go.dev", "https://pkg.go.dev/search?q={query}", "pkg.go.dev"),
        ("arch", "Arch Wiki", "https://wiki.archlinux.org/index.php?search={query}", "wiki.archlinux.org"),
    ];
    let mut map = HashMap::new();
    for (t, name, url, dom) in raw {
        map.insert(
            t.to_string(),
            BangEntry {
                trigger: t.to_string(),
                name: name.to_string(),
                url_template: url.to_string(),
                domain: dom.to_string(),
            },
        );
    }
    map
}

#[derive(Debug, Deserialize)]
struct DdgBangRaw {
    #[serde(alias = "t")]
    trigger: String,
    #[serde(alias = "s")]
    name: String,
    #[serde(alias = "u")]
    url: String,
    #[serde(alias = "d", default)]
    domain: String,
}

pub fn import_bangs_from_file(src: &Path, dest: &Path) -> Result<usize> {
    let text = std::fs::read_to_string(src)
        .with_context(|| format!("Failed to read bangs JSON at {}", src.display()))?;
    let parsed: Vec<DdgBangRaw> = serde_json::from_str(&text)
        .with_context(|| "Expected JSON array of bangs ({t, s, u, d} or {trigger, name, url, domain})")?;
    let normalized: Vec<BangEntry> = parsed
        .into_iter()
        .map(|b| BangEntry {
            trigger: b.trigger.to_lowercase(),
            name: b.name,
            url_template: b.url.replace("{{{s}}}", "{query}"),
            domain: b.domain,
        })
        .collect();
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let count = normalized.len();
    std::fs::write(dest, serde_json::to_string_pretty(&normalized)?)?;
    Ok(count)
}
