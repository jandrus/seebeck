use jiff::Timestamp;
use rusqlite::{OptionalExtension, params, params_from_iter, types::Value};
use seebeck_protocol::HistoryPoint;

use super::disks::DiskKind;
use super::{Result, Storage, StorageError};

/// Names of metrics and their columns.
type Metrics = &'static [(&'static str, &'static str)];

/// Metrics with a history, and where each is stored.
const HOST_METRICS: Metrics = &[
    ("cpu_temp_c", "cpu_temp_c"),
    ("cpu_pct", "cpu_pct"),
    ("mem_pct", "mem_pct"),
    ("latency_ms", "latency_ms"),
];
const GPU_METRICS: Metrics = &[
    ("gpu_temp_c", "temp_c"),
    ("gpu_hotspot_temp_c", "hotspot_temp_c"),
    ("gpu_util_pct", "util_pct"),
    ("gpu_vram_pct", "vram_pct"),
    ("gpu_power_watts", "power_watts"),
];

const FILESYSTEM_METRICS: Metrics = &[
    ("disk_used_pct", "used_pct"),
    ("disk_inodes_pct", "inodes_used_pct"),
];
const NVME_METRICS: Metrics = &[("nvme_temp_c", "temp_c")];

/// What a metric is a reading of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricScope {
    Host,
    Gpu,
    Disk(DiskKind),
}

/// Every scope with its table and metrics.
const SCOPES: [(MetricScope, &str, Metrics); 4] = [
    (MetricScope::Host, "host_samples", HOST_METRICS),
    (MetricScope::Gpu, "gpu_samples", GPU_METRICS),
    (
        MetricScope::Disk(DiskKind::Filesystem),
        "filesystem_samples",
        FILESYSTEM_METRICS,
    ),
    (
        MetricScope::Disk(DiskKind::Nvme),
        "nvme_samples",
        NVME_METRICS,
    ),
];

/// Whose readings a history query wants.
#[derive(Debug, Clone, Copy)]
pub enum SeriesOf<'a> {
    Host(i64),
    Gpu(i64, &'a str),
    /// The row of a disk.
    Disk(i64),
}

#[derive(Default)]
pub struct Series {
    pub points: Vec<HistoryPoint>,
    pub samples: u64,
    pub min: Option<f64>,
    pub avg: Option<f64>,
    pub p95: Option<f64>,
    pub max: Option<f64>,
}

pub fn metric_names() -> Vec<&'static str> {
    let all = SCOPES.iter().flat_map(|(_, _, metrics)| *metrics);
    all.map(|(name, _)| *name).collect()
}

/// Unknown names are an error that lists the valid ones.
pub fn metric_scope(metric: &str) -> Result<MetricScope> {
    Ok(find_metric(metric)?.0)
}

/// What a metric is a reading of, and its table and column.
fn find_metric(metric: &str) -> Result<(MetricScope, &'static str, &'static str)> {
    for (scope, table, metrics) in SCOPES {
        if let Some((_, column)) = metrics.iter().find(|(name, _)| *name == metric) {
            return Ok((scope, table, column));
        }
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
        of: SeriesOf<'_>,
        metric: &str,
        since_ts: i64,
        bucket_sec: u64,
    ) -> Result<Series> {
        let (_, table, col) = find_metric(metric)?;
        let (owner, row, gpu_id) = match of {
            SeriesOf::Host(node_id) => ("node_id", node_id, None),
            SeriesOf::Gpu(node_id, id) => ("node_id", node_id, Some(id)),
            SeriesOf::Disk(row) => ("disk", row, None),
        };
        let mut args: Vec<Value> = vec![row.into(), since_ts.into()];
        let mut filter = format!("{owner} = ?1 AND ts >= ?2 AND {col} IS NOT NULL");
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
            if let Ok(ts) = Timestamp::from_second(ts) {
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
