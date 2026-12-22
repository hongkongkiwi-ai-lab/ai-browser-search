use crate::config::RouteConfig;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
struct RaycastQuicklink {
    name: String,
    link: String,
    #[serde(default)]
    alias: Option<String>,
}

pub fn parse_raycast_quicklinks(path: &Path) -> Result<Vec<RouteConfig>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read Raycast quicklinks at {}", path.display()))?;
    let items: Vec<RaycastQuicklink> = serde_json::from_str(&text)
        .with_context(|| "Expected JSON array of Raycast quicklinks ({name, link, alias?})")?;

    let mut routes = Vec::new();
    for item in items {
        let slug = slugify(&item.name);
        let url_template = item.link.replace("{argument}", "{query}");
        let bangs = item
            .alias
            .into_iter()
            .filter(|a| !a.trim().is_empty())
            .collect();
        routes.push(RouteConfig {
            id: format!("raycast_{slug}"),
            name: item.name.clone(),
            category: "tool".into(),
            bangs,
            url_template,
            fallback_url: if item.link.contains("{argument}") {
                None
            } else {
                Some(item.link)
            },
            patterns: vec![],
            aliases: vec![item.name.to_lowercase()],
            description: format!("Imported Raycast quicklink: {}", item.name),
            examples: vec![],
            rewrite_query: false,
            skip_semantic: false,
        });
    }
    Ok(routes)
}

fn slugify(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_raycast_quicklink_json() {
        let tmp = std::env::temp_dir().join(format!("qroute_rc_{}.json", std::process::id()));
        std::fs::write(
            &tmp,
            r#"[{"name":"Linear Search","link":"https://linear.app/search?q={argument}","alias":"lin"}]"#,
        )
        .unwrap();
        let routes = parse_raycast_quicklinks(&tmp).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(
            routes[0].url_template,
            "https://linear.app/search?q={query}"
        );
        assert_eq!(routes[0].bangs, vec!["lin".to_string()]);
        let _ = std::fs::remove_file(&tmp);
    }
}
