use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedRoute {
    pub query_norm: String,
    pub route_id: String,
    pub target_url: String,
    pub rewritten_query: Option<String>,
    pub source: String,
    pub hits: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub query: String,
    pub stage: String,
    pub route_id: String,
    pub target_url: String,
    pub rewritten_query: Option<String>,
    pub latency_us: i64,
    pub privacy_blocked: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExemplarEntry {
    pub id: i64,
    pub text: String,
    pub route_id: String,
    pub source: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsSummary {
    pub total_queries: i64,
    pub p50_us: i64,
    pub p95_us: i64,
    pub avg_us: i64,
    pub privacy_blocks: i64,
    pub corrections_count: i64,
    pub ai_calls: i64,
    pub ai_rate_pct: f64,
    pub by_stage: HashMap<String, i64>,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create db dir {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("Failed to open SQLite DB at {}", path.display()))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA temp_store = MEMORY;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS exact_cache (
                query_norm TEXT PRIMARY KEY,
                route_id TEXT NOT NULL,
                target_url TEXT NOT NULL,
                rewritten_query TEXT,
                source TEXT NOT NULL DEFAULT 'correction',
                hits INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                query TEXT NOT NULL,
                stage TEXT NOT NULL,
                route_id TEXT NOT NULL,
                target_url TEXT NOT NULL,
                rewritten_query TEXT,
                latency_us INTEGER NOT NULL,
                privacy_blocked INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS corrections (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                query TEXT NOT NULL,
                wrong_route_id TEXT,
                correct_route_id TEXT NOT NULL,
                target_url TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS exemplars (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                text TEXT NOT NULL,
                route_id TEXT NOT NULL,
                source TEXT NOT NULL DEFAULT 'correction',
                created_at TEXT NOT NULL,
                UNIQUE(text, route_id)
            );

            CREATE INDEX IF NOT EXISTS idx_history_created ON history(id DESC);
            "#,
        )
        .context("Failed to initialize SQLite schema")?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn lookup_cache(&self, query_norm: &str) -> Option<CachedRoute> {
        let conn = self.conn.lock().ok()?;
        let row = conn
            .query_row(
                "SELECT query_norm, route_id, target_url, rewritten_query, source, hits
                 FROM exact_cache WHERE query_norm = ?1",
                params![query_norm],
                |r| {
                    Ok(CachedRoute {
                        query_norm: r.get(0)?,
                        route_id: r.get(1)?,
                        target_url: r.get(2)?,
                        rewritten_query: r.get(3)?,
                        source: r.get(4)?,
                        hits: r.get(5)?,
                    })
                },
            )
            .optional()
            .ok()??;
        let _ = conn.execute(
            "UPDATE exact_cache SET hits = hits + 1 WHERE query_norm = ?1",
            params![query_norm],
        );
        Some(row)
    }

    #[allow(dead_code)]
    pub fn upsert_cache(
        &self,
        query_norm: &str,
        route_id: &str,
        target_url: &str,
        rewritten_query: Option<&str>,
        source: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store lock poisoned");
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO exact_cache (query_norm, route_id, target_url, rewritten_query, source, hits, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)
             ON CONFLICT(query_norm) DO UPDATE SET
               route_id = excluded.route_id,
               target_url = excluded.target_url,
               rewritten_query = excluded.rewritten_query,
               source = excluded.source,
               updated_at = excluded.updated_at",
            params![query_norm, route_id, target_url, rewritten_query, source, now],
        )?;
        Ok(())
    }

    pub fn record_history(
        &self,
        query: &str,
        stage: &str,
        route_id: &str,
        target_url: &str,
        rewritten_query: Option<&str>,
        latency_us: u64,
        privacy_blocked: bool,
        limit: usize,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store lock poisoned");
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO history (query, stage, route_id, target_url, rewritten_query, latency_us, privacy_blocked, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                query,
                stage,
                route_id,
                target_url,
                rewritten_query,
                latency_us as i64,
                if privacy_blocked { 1 } else { 0 },
                now
            ],
        )?;
        let keep = limit.max(100) as i64;
        conn.execute(
            "DELETE FROM history WHERE id NOT IN (SELECT id FROM history ORDER BY id DESC LIMIT ?1)",
            params![keep],
        )?;
        Ok(())
    }

    pub fn recent_history(&self, limit: usize) -> Result<Vec<HistoryEntry>> {
        let conn = self.conn.lock().expect("store lock poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, query, stage, route_id, target_url, rewritten_query, latency_us, privacy_blocked, created_at
             FROM history ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(HistoryEntry {
                id: r.get(0)?,
                query: r.get(1)?,
                stage: r.get(2)?,
                route_id: r.get(3)?,
                target_url: r.get(4)?,
                rewritten_query: r.get(5)?,
                latency_us: r.get(6)?,
                privacy_blocked: r.get::<_, i64>(7)? != 0,
                created_at: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn clear_history(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store lock poisoned");
        conn.execute("DELETE FROM history", [])?;
        Ok(())
    }

    pub fn record_correction(
        &self,
        query: &str,
        wrong_route_id: Option<&str>,
        correct_route_id: &str,
        target_url: &str,
    ) -> Result<()> {
        let norm = normalize_query(query);
        let conn = self.conn.lock().expect("store lock poisoned");
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO corrections (query, wrong_route_id, correct_route_id, target_url, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![query, wrong_route_id, correct_route_id, target_url, now],
        )?;
        conn.execute(
            "INSERT INTO exact_cache (query_norm, route_id, target_url, rewritten_query, source, hits, updated_at)
             VALUES (?1, ?2, ?3, NULL, 'correction', 0, ?4)
             ON CONFLICT(query_norm) DO UPDATE SET
               route_id = excluded.route_id,
               target_url = excluded.target_url,
               source = 'correction',
               updated_at = excluded.updated_at",
            params![norm, correct_route_id, target_url, now],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO exemplars (text, route_id, source, created_at)
             VALUES (?1, ?2, 'correction', ?3)",
            params![norm, correct_route_id, now],
        )?;
        Ok(())
    }

    pub fn list_exemplars(&self) -> Result<Vec<ExemplarEntry>> {
        let conn = self.conn.lock().expect("store lock poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, text, route_id, source, created_at FROM exemplars ORDER BY id DESC LIMIT 500",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ExemplarEntry {
                id: r.get(0)?,
                text: r.get(1)?,
                route_id: r.get(2)?,
                source: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn recent_few_shots(&self, limit: usize) -> Vec<(String, String)> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT query, correct_route_id FROM corrections ORDER BY id DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))
            .ok()
            .map(|iter| iter.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    }

    pub fn stats(&self) -> Result<StatsSummary> {
        let conn = self.conn.lock().expect("store lock poisoned");
        let total_queries: i64 =
            conn.query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))?;
        let privacy_blocks: i64 = conn.query_row(
            "SELECT COUNT(*) FROM history WHERE privacy_blocked = 1",
            [],
            |r| r.get(0),
        )?;
        let corrections_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM corrections", [], |r| r.get(0))?;

        let mut stmt = conn.prepare("SELECT stage, COUNT(*) FROM history GROUP BY stage")?;
        let mut by_stage = HashMap::new();
        let mut ai_calls = 0i64;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (stage, count) = row?;
            if stage.contains("stage3") {
                ai_calls += count;
            }
            by_stage.insert(stage, count);
        }

        let mut lat_stmt = conn.prepare(
            "SELECT latency_us FROM (SELECT latency_us FROM history ORDER BY id DESC LIMIT 1000) ORDER BY latency_us ASC",
        )?;
        let latencies: Vec<i64> = lat_stmt
            .query_map([], |r| r.get(0))?
            .filter_map(|x| x.ok())
            .collect();

        let (p50_us, p95_us, avg_us) = if latencies.is_empty() {
            (0, 0, 0)
        } else {
            let n = latencies.len();
            let p50 = latencies[n / 2];
            let p95 = latencies[(n.saturating_mul(95) / 100).min(n - 1)];
            let sum: i64 = latencies.iter().sum();
            (p50, p95, sum / n as i64)
        };

        let ai_rate_pct = if total_queries > 0 {
            (ai_calls as f64 / total_queries as f64) * 100.0
        } else {
            0.0
        };

        Ok(StatsSummary {
            total_queries,
            p50_us,
            p95_us,
            avg_us,
            privacy_blocks,
            corrections_count,
            ai_calls,
            ai_rate_pct,
            by_stage,
        })
    }
}

pub fn normalize_query(q: &str) -> String {
    q.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
