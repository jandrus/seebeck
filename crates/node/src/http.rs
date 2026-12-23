use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use seebeck_protocol::{NodeSnapshot, NodeSummary, wire_definitions};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use crate::config::AllowedSource;
use crate::sampler::Sampler;

#[derive(Clone)]
pub struct NodeHttpState {
    pub sampler: Arc<Sampler>,
    /// Who may read. Empty means everyone who can reach the port.
    pub allow_from: Arc<Vec<AllowedSource>>,
}

/// Builds the strictly read-only `seebeck-node` HTTP router.
/// Hard security invariant: ONLY `GET` and `HEAD` are permitted; every other method
/// returns `405 Method Not Allowed` with `Allow: GET, HEAD` (RFC 9110 §15.5.6).
pub fn build_router(state: NodeHttpState) -> Router {
    Router::new()
        .route("/api/v1/telemetry", get(get_telemetry))
        .route("/api/v1/summary", get(get_summary))
        .route("/health", get(get_health))
        .route("/metrics", get(get_prometheus_metrics))
        .route("/llms.txt", get(get_llms_txt))
        .route("/openapi.json", get(get_openapi_json))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_allow_from,
        ))
        // Outermost, so that every caller gets 405 for every other method.
        .layer(middleware::from_fn(enforce_get_head_only))
        .with_state(state)
}

async fn enforce_allow_from(
    State(state): State<NodeHttpState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_canonical());
    if state.allow_from.is_empty() || peer.is_some_and(|ip| is_allowed(ip, &state.allow_from)) {
        return next.run(req).await;
    }
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({
            "error": "source_not_allowed",
            "message": "This address is not in the node's allow_from list."
        })),
    )
        .into_response()
}

fn is_allowed(ip: IpAddr, allow_from: &[AllowedSource]) -> bool {
    ip.is_loopback() || allow_from.iter().any(|a| a.contains(ip))
}

async fn enforce_get_head_only(req: Request<axum::body::Body>, next: Next) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, HeaderValue::from_static("GET, HEAD"))],
            Json(serde_json::json!({
                "error": "method_not_allowed",
                "message": "seebeck-node is strictly read-only and accepts HTTP GET/HEAD requests only."
            })),
        )
            .into_response();
    }
    next.run(req).await
}

fn not_ready() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({
            "error": "not_ready",
            "message": "Initial telemetry collection has not completed yet."
        })),
    )
        .into_response()
}

async fn get_telemetry(State(state): State<NodeHttpState>) -> Response {
    match state.sampler.snapshot(Instant::now()) {
        Some(snap) => Json(snap).into_response(),
        None => not_ready(),
    }
}

async fn get_summary(State(state): State<NodeHttpState>) -> Response {
    match state.sampler.snapshot(Instant::now()) {
        Some(snap) => Json(NodeSummary::from(&snap)).into_response(),
        None => not_ready(),
    }
}

async fn get_health(State(state): State<NodeHttpState>) -> Response {
    let health = state.sampler.health(Instant::now());
    let status = if health.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(health)).into_response()
}

async fn get_prometheus_metrics(State(state): State<NodeHttpState>) -> Response {
    let Some(snap) = state.sampler.snapshot(Instant::now()) else {
        return (StatusCode::SERVICE_UNAVAILABLE, "# seebeck-node starting\n").into_response();
    };

    let host = escape_prom(&snap.hostname);
    let cpu_model = escape_prom(&snap.cpu.model);
    let mut out = String::with_capacity(2048);

    out.push_str("# HELP seebeck_up Seebeck node readiness (1 = ready)\n");
    out.push_str("# TYPE seebeck_up gauge\n");
    out.push_str(&format!("seebeck_up{{host=\"{host}\"}} 1\n"));

    if let Some(usage) = snap.cpu.usage_pct {
        out.push_str("# HELP seebeck_cpu_usage_percent CPU utilization percentage\n");
        out.push_str("# TYPE seebeck_cpu_usage_percent gauge\n");
        out.push_str(&format!(
            "seebeck_cpu_usage_percent{{host=\"{host}\",cpu_model=\"{cpu_model}\"}} {usage}\n"
        ));
    }
    if let Some(temp) = snap.cpu.temp_c {
        out.push_str("# HELP seebeck_cpu_temperature_celsius CPU temperature in Celsius\n");
        out.push_str("# TYPE seebeck_cpu_temperature_celsius gauge\n");
        out.push_str(&format!(
            "seebeck_cpu_temperature_celsius{{host=\"{host}\",cpu_model=\"{cpu_model}\"}} {temp}\n"
        ));
    }

    // Zero total memory means the read failed, not that usage is zero.
    if snap.memory.total_bytes > 0 {
        out.push_str("# HELP seebeck_memory_usage_percent Memory utilization percentage\n");
        out.push_str("# TYPE seebeck_memory_usage_percent gauge\n");
        out.push_str(&format!(
            "seebeck_memory_usage_percent{{host=\"{host}\"}} {}\n",
            snap.memory.usage_pct
        ));
        out.push_str(&format!(
            "seebeck_memory_used_bytes{{host=\"{host}\"}} {}\n",
            snap.memory.used_bytes
        ));
        out.push_str(&format!(
            "seebeck_memory_total_bytes{{host=\"{host}\"}} {}\n",
            snap.memory.total_bytes
        ));
    }
    out.push_str("# HELP seebeck_collected_timestamp_seconds When the newest reading was taken\n");
    out.push_str("# TYPE seebeck_collected_timestamp_seconds gauge\n");
    out.push_str(&format!(
        "seebeck_collected_timestamp_seconds{{host=\"{host}\"}} {}\n",
        snap.collected_at.as_second()
    ));

    for g in &snap.gpus {
        let model = escape_prom(&g.model);
        let vendor = format!("{:?}", g.vendor).to_ascii_lowercase();
        let labels = format!(
            "host=\"{host}\",gpu_index=\"{}\",gpu_id=\"{}\",vendor=\"{vendor}\",model=\"{model}\"",
            g.index,
            escape_prom(&g.stable_id())
        );
        if let Some(t) = g.temp_c {
            out.push_str(&format!(
                "seebeck_gpu_temperature_celsius{{{labels}}} {t}\n"
            ));
        }
        if let Some(ht) = g.hotspot_temp_c {
            out.push_str(&format!(
                "seebeck_gpu_hotspot_temperature_celsius{{{labels}}} {ht}\n"
            ));
        }
        if let Some(u) = g.util_pct {
            out.push_str(&format!(
                "seebeck_gpu_utilization_percent{{{labels}}} {u}\n"
            ));
        }
        if let Some(vp) = g.vram_pct {
            out.push_str(&format!(
                "seebeck_gpu_vram_usage_percent{{{labels}}} {vp}\n"
            ));
        }
        if let Some(used) = g.vram_used_bytes {
            out.push_str(&format!("seebeck_gpu_vram_used_bytes{{{labels}}} {used}\n"));
        }
        if let Some(total) = g.vram_total_bytes {
            out.push_str(&format!(
                "seebeck_gpu_vram_total_bytes{{{labels}}} {total}\n"
            ));
        }
        if let Some(w) = g.power_watts {
            out.push_str(&format!("seebeck_gpu_power_watts{{{labels}}} {w}\n"));
        }
    }

    push_disk_metrics(&mut out, &host, &snap);

    out.push_str(&format!(
        "seebeck_sensor_errors_total{{host=\"{host}\"}} {}\n",
        snap.sensor_errors.len()
    ));

    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
        )],
        out,
    )
        .into_response()
}

/// Disks and drives without a reading are left out. They are never 0.
fn push_disk_metrics(out: &mut String, host: &str, snap: &NodeSnapshot) {
    let filesystems = snap.filesystems.iter().flat_map(|s| &s.items);
    for f in filesystems {
        let labels = format!(
            "host=\"{host}\",fs_id=\"{}\",path=\"{}\",fs_type=\"{}\"",
            escape_prom(&f.id),
            escape_prom(&f.path),
            escape_prom(&f.fs_type)
        );
        let readings = [
            ("size_bytes", f.total_bytes.map(|b| b as f64)),
            ("used_bytes", f.used_bytes.map(|b| b as f64)),
            ("free_bytes", f.free_bytes.map(|b| b as f64)),
            ("used_percent", f.used_pct),
            ("inodes_used_percent", f.inodes_used_pct),
        ];
        for (name, value) in readings {
            if let Some(value) = value {
                out.push_str(&format!("seebeck_filesystem_{name}{{{labels}}} {value}\n"));
            }
        }
    }
    for d in snap.nvme.iter().flat_map(|s| &s.items) {
        if let Some(temp) = d.temp_c {
            out.push_str(&format!(
                "seebeck_nvme_temperature_celsius{{host=\"{host}\",nvme_id=\"{}\",name=\"{}\"}} {temp}\n",
                escape_prom(&d.id),
                escape_prom(&d.name)
            ));
        }
    }
}

async fn get_llms_txt() -> impl IntoResponse {
    let doc = "# seebeck-node\n\n\
> Strictly read-only Linux hardware telemetry daemon (HTTP GET/HEAD only). Exposes CPU/RAM/GPU thermals, utilization, VRAM, space on local disks, NVMe temperatures, and sensor error diagnostics with zero mutating endpoints.\n\n\
## Endpoints\n\n\
- [Compact Summary](/api/v1/summary): Token-efficient single-host JSON summary.\n\
- [Full Telemetry](/api/v1/telemetry): Full NodeSnapshot JSON including per-GPU metrics, `filesystems`, `nvme` and sensor_errors. Network drives are never listed.\n\
- [Health](/health): Readiness and uptime status.\n\
- [Prometheus Metrics](/metrics): Prometheus text exposition format.\n\
- [OpenAPI 3.1 Spec](/openapi.json): Machine-readable OpenAPI 3.1.1 schema.\n";
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/markdown; charset=utf-8"),
        )],
        doc,
    )
}

async fn get_openapi_json() -> Json<serde_json::Value> {
    let get = |summary: &str, description: &str, schema: &str| {
        serde_json::json!({
            "get": {
                "summary": summary,
                "responses": {
                    "200": {
                        "description": description,
                        "content": { "application/json": {
                            "schema": { "$ref": format!("#/components/schemas/{schema}") }
                        } }
                    },
                    "403": { "description": "The caller is not in allow_from" },
                    "503": { "description": "Not sampling yet, or no longer" }
                }
            }
        })
    };
    let all = wire_definitions("/components/schemas");
    let schemas = referenced(&all, &["NodeSnapshot", "NodeSummary", "NodeHealth"]);

    Json(serde_json::json!({
        "openapi": "3.1.1",
        "info": {
            "title": "seebeck-node API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Strictly read-only HTTP GET/HEAD hardware telemetry endpoint."
        },
        "paths": {
            "/api/v1/telemetry": get(
                "Full hardware telemetry snapshot", "Latest NodeSnapshot", "NodeSnapshot"),
            "/api/v1/summary": get(
                "Compact single-host summary", "Token-efficient NodeSummary", "NodeSummary"),
            "/health": get("Node health and readiness", "NodeHealth status", "NodeHealth"),
        },
        "components": { "schemas": schemas }
    }))
}

/// The named definitions and everything they refer to.
fn referenced(
    all: &serde_json::Map<String, serde_json::Value>,
    names: &[&str],
) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    let mut pending: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    while let Some(name) = pending.pop() {
        let Some(schema) = all.get(&name) else {
            continue;
        };
        if out.insert(name, schema.clone()).is_none() {
            let text = schema.to_string();
            pending.extend(
                text.split("#/components/schemas/")
                    .skip(1)
                    .filter_map(|rest| rest.split('"').next())
                    .map(str::to_string),
            );
        }
    }
    out
}

fn escape_prom(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ")
}
