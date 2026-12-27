use crate::config::CompiledConfig;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmRouteResponse {
    pub route_id: String,
    #[serde(default)]
    pub rewritten_query: Option<String>,
    #[serde(default)]
    pub params: HashMap<String, String>,
    pub confidence: f32,
}

#[derive(Debug, Clone)]
pub struct Stage3Outcome {
    pub hit: Option<LlmRouteResponse>,
    pub skipped_reason: Option<String>,
    pub raw_error: Option<String>,
    pub provider: String,
    pub model: String,
}

pub struct LlmClient {
    http: reqwest::Client,
}

impl LlmClient {
    pub fn new() -> Self {
        let builder = reqwest::Client::builder()
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(4)
            .tcp_keepalive(Duration::from_secs(60))
            .http2_keep_alive_interval(Duration::from_secs(30))
            .http2_keep_alive_while_idle(true);
        let builder = match crate::proxy::apply_proxy(builder) {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("Proxy configuration error: {e}");
                reqwest::Client::builder()
                    .pool_idle_timeout(Duration::from_secs(90))
                    .pool_max_idle_per_host(4)
                    .tcp_keepalive(Duration::from_secs(60))
                    .http2_keep_alive_interval(Duration::from_secs(30))
                    .http2_keep_alive_while_idle(true)
            }
        };
        let http = builder.build().unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    pub async fn route(
        &self,
        query: &str,
        cfg: &CompiledConfig,
        privacy_blocked: bool,
        few_shots: &[(String, String)],
    ) -> Stage3Outcome {
        let llm = &cfg.raw.llm;
        let provider = llm.provider.clone();
        let model = llm.resolved_model();
        let ai_tier = cfg.raw.defaults.ai_tier.as_str();
        let is_local = llm.is_local();

        if ai_tier == "off" {
            return Stage3Outcome {
                hit: None,
                skipped_reason: Some("ai_tier=off".into()),
                raw_error: None,
                provider,
                model,
            };
        }

        if ai_tier == "local" && !is_local {
            return Stage3Outcome {
                hit: None,
                skipped_reason: Some("ai_tier=local_blocks_cloud".into()),
                raw_error: None,
                provider,
                model,
            };
        }

        if !is_local && (privacy_blocked || !cfg.raw.privacy.allow_cloud_ai) {
            return Stage3Outcome {
                hit: None,
                skipped_reason: Some(if privacy_blocked {
                    "privacy_firewall_blocked".into()
                } else {
                    "cloud_ai_disabled".into()
                }),
                raw_error: None,
                provider,
                model,
            };
        }

        let api_key = llm.resolved_api_key();
        if !is_local && api_key.is_none() {
            return Stage3Outcome {
                hit: None,
                skipped_reason: Some(format!("missing_api_key_for_{provider}")),
                raw_error: None,
                provider,
                model,
            };
        }

        let endpoint = llm.resolved_endpoint();
        let timeout = Duration::from_millis(cfg.raw.defaults.llm_timeout_ms.max(50));

        let routes_desc: Vec<String> = cfg
            .raw
            .routes
            .iter()
            .map(|r| {
                let rw = if r.rewrite_query { " [rewrite]" } else { "" };
                format!("- {}: {} ({}){rw}", r.id, r.name, r.description)
            })
            .collect();

        let few_shot_block = if few_shots.is_empty() {
            String::new()
        } else {
            let lines: Vec<String> = few_shots
                .iter()
                .take(8)
                .map(|(q, r)| format!("User: {q} -> route_id: {r}"))
                .collect();
            format!("\nRecent user corrections:\n{}", lines.join("\n"))
        };

        let system_prompt = format!(
            "You are a browser omnibox search router. Pick the single best route_id for the user's query.\n\
             Respond with STRICT JSON ONLY matching:\n\
             {{\"route_id\":\"...\",\"rewritten_query\":\"...\",\"params\":{{}},\"confidence\":0.0}}\n\
             Strip route filler words (e.g. 'tokio github' -> 'tokio') when [rewrite] is marked.\n\
             Available routes:\n{}{few_shot_block}",
            routes_desc.join("\n")
        );

        let mut body = json!({
            "model": model,
            "temperature": 0.0,
            "max_tokens": 120,
            "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": query }
            ]
        });

        let mut resp = match self
            .send_chat(&endpoint, timeout, api_key.as_deref(), &body)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let reason = if e.is_timeout() {
                    "llm_timeout"
                } else if e.is_connect() {
                    "llm_connect_error"
                } else {
                    "llm_request_failed"
                };
                tracing::debug!(provider = %provider, model = %model, error = %e, "Stage 3 request failed");
                return Stage3Outcome {
                    hit: None,
                    skipped_reason: Some(reason.into()),
                    raw_error: Some(e.to_string()),
                    provider,
                    model,
                };
            }
        };

        // Some Ollama/OpenAI-compatible models reject response_format; retry once without it.
        if resp.status().as_u16() == 400 {
            if let Some(obj) = body.as_object_mut() {
                obj.remove("response_format");
            }
            if let Ok(retry_resp) = self
                .send_chat(&endpoint, timeout, api_key.as_deref(), &body)
                .await
            {
                resp = retry_resp;
            }
        }

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Stage3Outcome {
                hit: None,
                skipped_reason: Some(format!("llm_http_{}", status.as_u16())),
                raw_error: Some(text.chars().take(240).collect()),
                provider,
                model,
            };
        }

        let payload: serde_json::Value = match resp.json().await {
            Ok(v) => v,
            Err(e) => {
                return Stage3Outcome {
                    hit: None,
                    skipped_reason: Some("llm_invalid_response_json".into()),
                    raw_error: Some(e.to_string()),
                    provider,
                    model,
                };
            }
        };

        let content = payload["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("");
        let parsed: LlmRouteResponse = match parse_route_json(content) {
            Some(p) => p,
            None => {
                return Stage3Outcome {
                    hit: None,
                    skipped_reason: Some("llm_unparseable_route_json".into()),
                    raw_error: Some(content.chars().take(200).collect()),
                    provider,
                    model,
                };
            }
        };

        if !cfg.route_by_id.contains_key(&parsed.route_id) {
            return Stage3Outcome {
                hit: None,
                skipped_reason: Some(format!("unknown_route_id:{}", parsed.route_id)),
                raw_error: None,
                provider,
                model,
            };
        }

        if parsed.confidence < cfg.raw.defaults.min_confidence {
            return Stage3Outcome {
                hit: None,
                skipped_reason: Some(format!(
                    "low_confidence:{:.2}<{:.2}",
                    parsed.confidence, cfg.raw.defaults.min_confidence
                )),
                raw_error: None,
                provider,
                model,
            };
        }

        Stage3Outcome {
            hit: Some(parsed),
            skipped_reason: None,
            raw_error: None,
            provider,
            model,
        }
    }
    async fn send_chat(
        &self,
        endpoint: &str,
        timeout: Duration,
        api_key: Option<&str>,
        body: &serde_json::Value,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let mut req = self.http.post(endpoint).timeout(timeout).json(body);
        if let Some(key) = api_key {
            req = req.bearer_auth(key);
        }
        req.send().await
    }
}

pub fn parse_route_json(content: &str) -> Option<LlmRouteResponse> {
    let trimmed = content.trim();
    if let Ok(parsed) = serde_json::from_str::<LlmRouteResponse>(trimmed) {
        return Some(parsed);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<LlmRouteResponse>(&trimmed[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_route_json_handles_plain_and_fenced() {
        let p = parse_route_json(r#"{"route_id":"github","confidence":0.95}"#).unwrap();
        assert_eq!(p.route_id, "github");
        assert!(p.confidence > 0.9);

        let fenced = "```json\n{\"route_id\":\"docs_rs\",\"rewritten_query\":\"axum\",\"confidence\":0.88}\n```";
        let p2 = parse_route_json(fenced).unwrap();
        assert_eq!(p2.route_id, "docs_rs");
        assert_eq!(p2.rewritten_query.as_deref(), Some("axum"));

        assert!(parse_route_json("not json").is_none());
    }
}
