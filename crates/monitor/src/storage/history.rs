use chrono::DateTime;
use rusqlite::{OptionalExtension, params, params_from_iter, types::Value};
use seebeck_protocol::HistoryPoint;

use super::{Result, Storage, StorageError};

/// Metrics with a history, and where each is stored.
const HOST_METRICS: &[(&str, &str)] = &[
    ("cpu_temp_c", "cpu_temp_c"),
    ("cpu_pct", "cpu_pct"),
    ("mem_pct", "mem_pct"),
    ("latency_ms", "latency_ms"),
];
const GPU_METRICS: &[(&str, &str)] = &[
    ("gpu_temp_c", "temp_c"),
    ("gpu_hotspot_temp_c", "hotspot_temp_c"),
    ("gpu_util_pct", "util_pct"),
    ("gpu_vram_pct", "vram_pct"),
    ("gpu_power_watts", "power_watts"),
];

pub struct Series {
    pub points: Vec<HistoryPoint>,
    pub samples: u64,
    pub min: Option<f64>,
    pub avg: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
}

pub fn metric_names() -> Vec<&'static str> {
    HOST_METRICS
        .iter()
        .chain(GPU_METRICS)
        .map(|(name, _)| *name)
        .collect()
}

/// True for a per-GPU metric. Unknown names are an error that lists the valid ones.
pub fn is_gpu_metric(metric: &str) -> Result<bool> {
    let has = |list: &[(&str, &str)]| list.iter().any(|(name, _)| *name == metric);
    if has(HOST_METRICS) || has(GPU_METRICS) {
        return Ok(has(GPU_METRICS));
    }
    Err(StorageError::Validation(format!(
        "unknown metric '{metric}'; valid metrics: {}",
        metric_names().join(", ")
    )))
}

impl Storage {
    /// The GPU most recently sampled at this position, for cards no longer in the host.
    pub fn gpu_id_last_at_index(&self, node_id: i64, index: u32) -> Result<Option<String>> {
        Ok(self
            .reader()
            .query_row(
                "SELECT gpu_id FROM gpu_samples WHERE node_id = ?1 AND gpu_index = ?2
                 ORDER BY ts DESC LIMIT 1",
                params![node_id, index],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// One metric from `since_ts` on, as points `bucket_sec` wide.
    ///
    /// Summary values come from the raw samples, so a short spike is not averaged
    /// away. A bucket without samples produces no point.
    pub fn query_series(
        &self,
        node_id: i64,
        metric: &str,
        gpu_id: Option<&str>,
        since_ts: i64,
        bucket_sec: u64,
    ) -> Result<Series> {
        let (table, columns) = if is_gpu_metric(metric)? {
            ("gpu_samples", GPU_METRICS)
        } else {
            ("host_samples", HOST_METRICS)
        };
        let (_, col) = columns
            .iter()
            .find(|(name, _)| *name == metric)
            .expect("checked above");
        let mut args: Vec<Value> = vec![node_id.into(), since_ts.into()];
        let mut filter = format!("node_id = ?1 AND ts >= ?2 AND {col} IS NOT NULL");
        if let Some(id) = gpu_id {
            filter.push_str(" AND gpu_id = ?3");
            args.push(id.to_string().into());
        }

        let conn = self.reader();
        let (samples, min, avg, max): (u64, Option<f64>, Option<f64>, Option<f64>) = conn
            .query_row(
                &format!(
                    "SELECT COUNT(*), CAST(MIN({col}) AS REAL), AVG({col}), CAST(MAX({col}) AS REAL)
                     FROM {table} WHERE {filter}"
                ),
                params_from_iter(&args),
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        let rank = (samples as f64 * 0.95).ceil() as u64;
        let p95: Option<f64> = conn
            .query_row(
                &format!(
                    "SELECT CAST({col} AS REAL) FROM {table} WHERE {filter}
                     ORDER BY {col} LIMIT 1 OFFSET {}",
                    rank.saturating_sub(1)
                ),
                params_from_iter(&args),
                |r| r.get(0),
            )
            .optional()?;

        let mut stmt = conn.prepare(&format!(
            "SELECT CAST(AVG(ts) AS INTEGER), AVG({col}), CAST(MIN({col}) AS REAL),
                    CAST(MAX({col}) AS REAL)
             FROM {table} WHERE {filter}
             GROUP BY (ts - ?2) / {} ORDER BY 1",
            bucket_sec.max(1)
        ))?;
        let rows = stmt.query_map(params_from_iter(&args), |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        let mut points = Vec::new();
        for row in rows {
            let (ts, value, min, max): (i64, f64, f64, f64) = row?;
            if let Some(ts) = DateTime::from_timestamp(ts, 0) {
                points.push(HistoryPoint {
                    ts,
                    value: round1(value),
                    min,
                    max,
                });
            }
        }
        Ok(Series {
            points,
            samples,
            min,
            avg: avg.map(round1),
            p95,
            max,
        })
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
