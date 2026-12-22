use crate::config::BookmarksConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tracing::warn;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarkItem {
    pub title: String,
    pub title_lower: String,
    pub url: String,
    pub browser: String,
}

pub fn load_all_bookmarks(cfg: &BookmarksConfig) -> Vec<BookmarkItem> {
    if !cfg.enabled {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut seen_urls = HashSet::new();

    for (browser, path) in discover_bookmark_paths(cfg) {
        let found = if path.extension().and_then(|e| e.to_str()) == Some("sqlite") {
            read_firefox_bookmarks(&path, &browser)
        } else {
            read_chromium_bookmarks(&path, &browser)
        };
        for item in found {
            if seen_urls.insert(item.url.clone()) {
                items.push(item);
            }
        }
    }
    items
}

pub fn discover_bookmark_paths(cfg: &BookmarksConfig) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for p in &cfg.paths {
        if p.exists() {
            out.push(("custom".to_string(), p.clone()));
        }
    }
    let Some(home) = dirs::home_dir() else {
        return out;
    };

    let want = |b: &str| cfg.browsers.iter().any(|x| x.eq_ignore_ascii_case(b));

    #[cfg(target_os = "macos")]
    {
        let app_sup = home.join("Library/Application Support");
        let chromium_candidates = [
            ("chrome", app_sup.join("Google/Chrome/Default/Bookmarks")),
            ("brave", app_sup.join("BraveSoftware/Brave-Browser/Default/Bookmarks")),
            ("edge", app_sup.join("Microsoft Edge/Default/Bookmarks")),
            ("arc", app_sup.join("Arc/User Data/Default/Bookmarks")),
        ];
        for (name, p) in chromium_candidates {
            if want(name) && p.exists() {
                out.push((name.to_string(), p));
            }
        }
        if want("firefox") {
            let profiles = app_sup.join("Firefox/Profiles");
            collect_firefox_places(&profiles, &mut out);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let cfg_dir = dirs::config_dir().unwrap_or_else(|| home.join(".config"));
        let chromium_candidates = [
            ("chrome", cfg_dir.join("google-chrome/Default/Bookmarks")),
            ("brave", cfg_dir.join("BraveSoftware/Brave-Browser/Default/Bookmarks")),
            ("edge", cfg_dir.join("microsoft-edge/Default/Bookmarks")),
        ];
        for (name, p) in chromium_candidates {
            if want(name) && p.exists() {
                out.push((name.to_string(), p));
            }
        }
        if want("firefox") {
            collect_firefox_places(&home.join(".mozilla/firefox"), &mut out);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let local = dirs::data_local_dir().unwrap_or_else(|| home.join("AppData/Local"));
        let roaming = dirs::data_dir().unwrap_or_else(|| home.join("AppData/Roaming"));
        let chromium_candidates = [
            ("chrome", local.join("Google/Chrome/User Data/Default/Bookmarks")),
            ("brave", local.join("BraveSoftware/Brave-Browser/User Data/Default/Bookmarks")),
            ("edge", local.join("Microsoft/Edge/User Data/Default/Bookmarks")),
        ];
        for (name, p) in chromium_candidates {
            if want(name) && p.exists() {
                out.push((name.to_string(), p));
            }
        }
        if want("firefox") {
            collect_firefox_places(&roaming.join("Mozilla/Firefox/Profiles"), &mut out);
        }
    }

    out
}

fn collect_firefox_places(profiles_dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(profiles_dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path().join("places.sqlite");
        if p.exists() {
            out.push(("firefox".to_string(), p));
        }
    }
}

pub fn read_chromium_bookmarks(path: &Path, browser: &str) -> Vec<BookmarkItem> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(roots) = val.get("roots").and_then(|r| r.as_object()) {
        for node in roots.values() {
            walk_chromium_node(node, browser, &mut out);
        }
    }
    out
}

fn walk_chromium_node(node: &Value, browser: &str, out: &mut Vec<BookmarkItem>) {
    let node_type = node.get("type").and_then(|t| t.as_str()).unwrap_or("");
    if node_type == "url" {
        if let (Some(title), Some(url)) = (
            node.get("name").and_then(|n| n.as_str()),
            node.get("url").and_then(|u| u.as_str()),
        ) {
            let t = title.trim();
            if !t.is_empty() && (url.starts_with("http://") || url.starts_with("https://")) {
                out.push(BookmarkItem {
                    title: t.to_string(),
                    title_lower: t.to_lowercase(),
                    url: url.to_string(),
                    browser: browser.to_string(),
                });
            }
        }
    }
    if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
        for ch in children {
            walk_chromium_node(ch, browser, out);
        }
    }
}

/// Strictly read-only snapshot copy so Firefox can remain open without locking errors.
fn read_firefox_bookmarks(path: &Path, browser: &str) -> Vec<BookmarkItem> {
    let tmp = std::env::temp_dir().join(format!("qroute_ff_{}.sqlite", std::process::id()));
    if std::fs::copy(path, &tmp).is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    match rusqlite::Connection::open_with_flags(
        &tmp,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        Ok(conn) => {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT b.title, p.url FROM moz_bookmarks b
                 JOIN moz_places p ON b.fk = p.id
                 WHERE b.type = 1 AND b.title IS NOT NULL AND p.url LIKE 'http%'
                 LIMIT 5000",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                }) {
                    for row in rows.flatten() {
                        let t = row.0.trim();
                        if !t.is_empty() {
                            out.push(BookmarkItem {
                                title: t.to_string(),
                                title_lower: t.to_lowercase(),
                                url: row.1,
                                browser: browser.to_string(),
                            });
                        }
                    }
                }
            }
        }
        Err(e) => warn!("Failed reading Firefox snapshot: {e}"),
    }
    let _ = std::fs::remove_file(&tmp);
    out
}
