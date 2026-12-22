use crate::config::CompiledConfig;
use crate::store::ExemplarEntry;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const VEC_DIM: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateScore {
    pub route_id: String,
    pub score: f32,
    pub matched_text: String,
}

#[derive(Debug, Clone)]
pub struct Stage2Result {
    pub engine: &'static str,
    pub hit: Option<CandidateScore>,
    pub top_candidates: Vec<CandidateScore>,
    pub margin: f32,
}

#[derive(Debug, Clone)]
struct IndexedEntry {
    route_id: String,
    text: String,
    vec: Vec<f32>,
}

pub struct SemanticIndex {
    entries: Vec<IndexedEntry>,
    #[cfg(feature = "semantic")]
    onnx: Option<std::sync::Arc<OnnxEmbedder>>,
}

impl SemanticIndex {
    pub fn build(cfg: &CompiledConfig, exemplars: &[ExemplarEntry]) -> Self {
        #[cfg(feature = "semantic")]
        let onnx = OnnxEmbedder::try_load(&cfg.raw.semantic.model).map(std::sync::Arc::new);

        let mut entries = Vec::new();
        for route in &cfg.raw.routes {
            if route.skip_semantic {
                continue;
            }
            if !route.description.trim().is_empty() {
                let text = format!("{} {}", route.name, route.description);
                entries.push(IndexedEntry {
                    route_id: route.id.clone(),
                    vec: embed_text(
                        &text,
                        #[cfg(feature = "semantic")]
                        onnx.as_deref(),
                    ),
                    text,
                });
            }
            for ex in &route.examples {
                if !ex.trim().is_empty() {
                    entries.push(IndexedEntry {
                        route_id: route.id.clone(),
                        vec: embed_text(
                            ex,
                            #[cfg(feature = "semantic")]
                            onnx.as_deref(),
                        ),
                        text: ex.clone(),
                    });
                }
            }
        }
        for ex in exemplars {
            if cfg.route_by_id.contains_key(&ex.route_id) && !ex.text.trim().is_empty() {
                entries.push(IndexedEntry {
                    route_id: ex.route_id.clone(),
                    vec: embed_text(
                        &ex.text,
                        #[cfg(feature = "semantic")]
                        onnx.as_deref(),
                    ),
                    text: ex.text.clone(),
                });
            }
        }
        Self {
            entries,
            #[cfg(feature = "semantic")]
            onnx,
        }
    }

    pub fn clone_with_exemplar(&self, route_id: String, text: String) -> Self {
        let mut entries = self.entries.clone();
        let exists = entries
            .iter()
            .any(|e| e.route_id == route_id && e.text.eq_ignore_ascii_case(&text));
        if !exists {
            let vec = embed_text(
                &text,
                #[cfg(feature = "semantic")]
                self.onnx.as_deref(),
            );
            entries.push(IndexedEntry {
                route_id,
                text,
                vec,
            });
            // Keep memory bounded if many corrections accumulate
            const MAX_ENTRIES: usize = 2000;
            if entries.len() > MAX_ENTRIES {
                let overflow = entries.len() - MAX_ENTRIES;
                entries.drain(0..overflow);
            }
        }
        Self {
            entries,
            #[cfg(feature = "semantic")]
            onnx: self.onnx.clone(),
        }
    }

    pub fn engine_name(&self) -> &'static str {
        #[cfg(feature = "semantic")]
        if self.onnx.is_some() {
            return "onnx";
        }
        "lexical_vec"
    }

    pub fn search(&self, query: &str, cfg: &CompiledConfig) -> Stage2Result {
        if !cfg.raw.semantic.enabled || self.entries.is_empty() || query.trim().is_empty() {
            return Stage2Result {
                engine: self.engine_name(),
                hit: None,
                top_candidates: Vec::new(),
                margin: 0.0,
            };
        }

        let qvec = embed_text(
            query,
            #[cfg(feature = "semantic")]
            self.onnx.as_deref(),
        );

        let mut best_by_route: HashMap<String, CandidateScore> = HashMap::new();
        for entry in &self.entries {
            let score = cosine_similarity(&qvec, &entry.vec);
            best_by_route
                .entry(entry.route_id.clone())
                .and_modify(|cur| {
                    if score > cur.score {
                        cur.score = score;
                        cur.matched_text = entry.text.clone();
                    }
                })
                .or_insert_with(|| CandidateScore {
                    route_id: entry.route_id.clone(),
                    score,
                    matched_text: entry.text.clone(),
                });
        }

        let mut ranked: Vec<CandidateScore> = best_by_route.into_values().collect();
        ranked.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        ranked.truncate(5);

        let top1 = ranked.first().map(|c| c.score).unwrap_or(0.0);
        let top2 = ranked.get(1).map(|c| c.score).unwrap_or(0.0);
        let margin = top1 - top2;

        let min_score = if self.engine_name() == "onnx" {
            cfg.raw.semantic.min_score
        } else {
            cfg.raw.semantic.lexical_min_score
        };

        let hit = if top1 >= min_score && margin >= cfg.raw.semantic.min_margin {
            ranked.first().cloned()
        } else {
            None
        };

        Stage2Result {
            engine: self.engine_name(),
            hit,
            top_candidates: ranked,
            margin,
        }
    }
}

fn embed_text(text: &str, #[cfg(feature = "semantic")] onnx: Option<&OnnxEmbedder>) -> Vec<f32> {
    #[cfg(feature = "semantic")]
    if let Some(model) = onnx {
        if let Some(v) = model.embed(text) {
            return v;
        }
    }
    hash_embed(text)
}

/// Fast zero-dependency normalized hashed word + char n-gram embedding.
/// Gives immediate offline semantic/lexical vector matching with zero model downloads.
pub fn hash_embed(text: &str) -> Vec<f32> {
    let mut vec = vec![0.0f32; VEC_DIM];
    let lower = text.to_lowercase();
    let stopwords = [
        "the", "a", "an", "of", "to", "in", "for", "on", "with", "at", "by", "from", "is", "are",
        "be", "and", "or", "as", "it",
    ];

    for raw in lower.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        if raw.is_empty() || stopwords.contains(&raw) {
            continue;
        }
        // Full word token gets higher weight
        let h = fnv1a(raw.as_bytes());
        let idx = (h as usize) % VEC_DIM;
        let sign = if (h >> 32) & 1 == 0 { 1.0 } else { -1.0 };
        vec[idx] += sign * 2.2;

        // Character 3-grams give typo & morphology tolerance
        let chars: Vec<char> = raw.chars().collect();
        if chars.len() >= 3 {
            for win in chars.windows(3) {
                let s: String = win.iter().collect();
                let gh = fnv1a(s.as_bytes());
                let gi = (gh as usize) % VEC_DIM;
                let gs = if (gh >> 32) & 1 == 0 { 1.0 } else { -1.0 };
                vec[gi] += gs * 0.55;
            }
        }
    }

    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for x in &mut vec {
            *x /= norm;
        }
    }
    vec
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

#[cfg(feature = "semantic")]
struct OnnxEmbedder {
    session: std::sync::Mutex<ort::session::Session>,
    tokenizer: tokenizers::Tokenizer,
}

#[cfg(feature = "semantic")]
impl OnnxEmbedder {
    fn try_load(model_name: &str) -> Option<Self> {
        let dir = crate::config::default_models_dir().join(model_name);
        let model_path = dir.join("model.onnx");
        let tok_path = dir.join("tokenizer.json");
        if !model_path.exists() || !tok_path.exists() {
            tracing::warn!(
                "ONNX model '{model_name}' not found at {}; falling back to lexical_vec. Run `qroute model pull --model {model_name}`.",
                dir.display()
            );
            return None;
        }
        let env = match ort::init().build() {
            Ok(env) => env,
            Err(e) => {
                tracing::warn!("Failed initializing ONNX Runtime environment: {e}; falling back to lexical_vec");
                return None;
            }
        };
        let session = match ort::session::Session::builder(&env)
            .and_then(|mut b| b.commit_from_file(&model_path))
        {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    "Failed loading ONNX model {}: {e}; falling back to lexical_vec",
                    model_path.display()
                );
                return None;
            }
        };
        let tokenizer = match tokenizers::Tokenizer::from_file(&tok_path) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(
                    "Failed loading tokenizer {}: {e}; falling back to lexical_vec",
                    tok_path.display()
                );
                return None;
            }
        };
        Some(Self {
            session: std::sync::Mutex::new(session),
            tokenizer,
        })
    }

    fn embed(&self, text: &str) -> Option<Vec<f32>> {
        let enc = self.tokenizer.encode(text, true).ok()?;
        let ids: Vec<i64> = enc.get_ids().iter().map(|&x| x as i64).collect();
        let mask: Vec<i64> = enc.get_attention_mask().iter().map(|&x| x as i64).collect();
        let type_ids: Vec<i64> = enc.get_type_ids().iter().map(|&x| x as i64).collect();
        let seq_len = ids.len();
        let input_ids = ort::value::Tensor::from_array(([1usize, seq_len], ids)).ok()?;
        let attn_mask = ort::value::Tensor::from_array(([1usize, seq_len], mask.clone())).ok()?;

        let mut session = self.session.lock().ok()?;
        let wants_type_ids = session
            .inputs()
            .iter()
            .any(|i| i.name() == "token_type_ids");
        let outputs = if wants_type_ids {
            let token_types = ort::value::Tensor::from_array(([1usize, seq_len], type_ids)).ok()?;
            session
                .run(ort::inputs![input_ids, attn_mask, token_types])
                .map_err(|e| tracing::warn!("ONNX inference failed: {e}"))
                .ok()?
        } else {
            session
                .run(ort::inputs![input_ids, attn_mask])
                .map_err(|e| tracing::warn!("ONNX inference failed: {e}"))
                .ok()?
        };
        let (shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| tracing::warn!("ONNX output extraction failed: {e}"))
            .ok()?;
        if shape.len() != 3 {
            return None;
        }
        let hidden = usize::try_from(shape[2]).ok()?;
        if hidden == 0 || data.len() < seq_len.saturating_mul(hidden) {
            return None;
        }
        let mut pooled = vec![0.0f32; hidden];
        let mut count = 0.0f32;
        for (t, &m) in mask.iter().enumerate() {
            if m == 1 {
                let row = &data[t * hidden..(t + 1) * hidden];
                for (dst, &src) in pooled.iter_mut().zip(row) {
                    *dst += src;
                }
                count += 1.0;
            }
        }
        if count > 0.0 {
            for v in &mut pooled {
                *v /= count;
            }
        }
        let norm: f32 = pooled.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 1e-6 {
            for v in &mut pooled {
                *v /= norm;
            }
        }
        Some(pooled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn clone_with_exemplar_deduplicates() {
        let cfg = CompiledConfig::compile(Config::default()).unwrap();
        let idx = SemanticIndex::build(&cfg, &[]);
        let before = idx.entries.len();
        let idx2 = idx.clone_with_exemplar("github".into(), "custom unique repo query".into());
        assert_eq!(idx2.entries.len(), before + 1);
        let idx3 = idx2.clone_with_exemplar("github".into(), "CUSTOM UNIQUE REPO QUERY".into());
        assert_eq!(idx3.entries.len(), before + 1);
    }
}
