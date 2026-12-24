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

        // One pass over the rows. A month of one metric is a quarter of a million of them.
        let conn = self.reader();
        let mut stmt = conn.prepare(&format!(
            "SELECT ts, CAST({col} AS REAL) FROM {table} WHERE {filter} ORDER BY ts"
        ))?;
        let mut rows = stmt.query(params_from_iter(&args))?;
        let mut values = Vec::new();
        let mut points = Vec::new();
        let mut bucket: Option<(i64, Bucket)> = None;
        while let Some(row) = rows.next()? {
            let (ts, value): (i64, f64) = (row.get(0)?, row.get(1)?);
            values.push(value);
            let number = (ts - since_ts) / bucket_sec.max(1) as i64;
            match &mut bucket {
                Some((n, b)) if *n == number => b.add(ts, value),
                _ => {
                    let full = bucket.replace((number, Bucket::new(ts, value)));
                    points.extend(full.and_then(|(_, b)| b.point()));
                }
            }
        }
        points.extend(bucket.and_then(|(_, b)| b.point()));

        let samples = values.len();
        let avg = (samples > 0).then(|| round1(values.iter().sum::<f64>() / samples as f64));
        let rank = (samples as f64 * 0.95).ceil() as usize;
        let p95 = (samples > 0).then(|| {
            let (_, value, _) =
                values.select_nth_unstable_by(rank.saturating_sub(1), f64::total_cmp);
            *value
        });
        Ok(Series {
            points,
            samples: samples as u64,
            min: values.iter().copied().reduce(f64::min),
            avg,
            p95,
            max: values.iter().copied().reduce(f64::max),
        })
    }
}

/// The readings that become one point.
struct Bucket {
    count: i64,
    ts_sum: i64,
    sum: f64,
    min: f64,
    max: f64,
}

impl Bucket {
    fn new(ts: i64, value: f64) -> Self {
        Self {
            count: 1,
            ts_sum: ts,
            sum: value,
            min: value,
            max: value,
        }
    }

    fn add(&mut self, ts: i64, value: f64) {
        self.count += 1;
        self.ts_sum += ts;
        self.sum += value;
        self.min = self.min.min(value);
        self.max = self.max.max(value);
    }

    fn point(self) -> Option<HistoryPoint> {
        Some(HistoryPoint {
            ts: Timestamp::from_second(self.ts_sum / self.count).ok()?,
            value: round1(self.sum / self.count as f64),
            min: self.min,
            max: self.max,
        })
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
