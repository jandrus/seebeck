use axum::extract::State;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use schemars::schema_for;
use seebeck_protocol::{NodeHealth, NodeSnapshot, NodeSummary};
use std::sync::{Arc, RwLock};
use std::time::Instant;

#[derive(Clone)]
pub struct NodeHttpState {
    pub latest: Arc<RwLock<Option<NodeSnapshot>>>,
    pub started_at: Instant,
    pub hostname: String,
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
        .layer(middleware::from_fn(enforce_get_head_only))
        .with_state(state)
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

async fn get_telemetry(State(state): State<NodeHttpState>) -> Response {
    let guard = state.latest.read().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(snap) => Json(snap.clone()).into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "not_ready",
                "message": "Initial telemetry collection has not completed yet."
            })),
        )
            .into_response(),
    }
}

async fn get_summary(State(state): State<NodeHttpState>) -> Response {
    let guard = state.latest.read().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(snap) => Json(NodeSummary::from(snap)).into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "not_ready",
                "message": "Initial telemetry collection has not completed yet."
            })),
        )
            .into_response(),
    }
}

async fn get_health(State(state): State<NodeHttpState>) -> Json<NodeHealth> {
    let guard = state.latest.read().unwrap_or_else(|e| e.into_inner());
    let (ready, hostname, last_collected_at, sensor_error_count) = match guard.as_ref() {
        Some(s) => (
            true,
            s.hostname.clone(),
            Some(s.collected_at),
            s.sensor_errors.len(),
        ),
        None => (false, state.hostname.clone(), None, 0),
    };
    Json(NodeHealth {
        status: if ready { "ok" } else { "starting" }.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        ready,
        hostname,
        uptime_sec: state.started_at.elapsed().as_secs(),
        last_collected_at,
        sensor_error_count,
    })
}

async fn get_prometheus_metrics(State(state): State<NodeHttpState>) -> Response {
    let guard = state.latest.read().unwrap_or_else(|e| e.into_inner());
    let Some(snap) = guard.as_ref() else {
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

    for g in &snap.gpus {
        let model = escape_prom(&g.model);
        let vendor = format!("{:?}", g.vendor).to_ascii_lowercase();
        let labels = format!(
            "host=\"{host}\",gpu_index=\"{}\",vendor=\"{vendor}\",model=\"{model}\"",
            g.index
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

async fn get_llms_txt() -> impl IntoResponse {
    let doc = "# seebeck-node\n\n\
> Strictly read-only Linux hardware telemetry daemon (HTTP GET/HEAD only). Exposes CPU/RAM/GPU thermals, utilization, VRAM, and sensor error diagnostics with zero mutating endpoints.\n\n\
## Endpoints\n\n\
- [Compact Summary](/api/v1/summary): Token-efficient single-host JSON summary.\n\
- [Full Telemetry](/api/v1/telemetry): Full NodeSnapshot JSON including per-GPU metrics and sensor_errors.\n\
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
    let telemetry_schema = schema_for!(NodeSnapshot);
    let summary_schema = schema_for!(NodeSummary);
    let health_schema = schema_for!(NodeHealth);

    Json(serde_json::json!({
        "openapi": "3.1.1",
        "info": {
            "title": "seebeck-node API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Strictly read-only HTTP GET/HEAD Linux hardware telemetry endpoint."
        },
        "paths": {
            "/api/v1/telemetry": {
                "get": {
                    "summary": "Full hardware telemetry snapshot",
                    "responses": {
                        "200": {
                            "description": "Latest cached NodeSnapshot",
                            "content": { "application/json": { "schema": telemetry_schema } }
                        }
                    }
                }
            },
            "/api/v1/summary": {
                "get": {
                    "summary": "Compact single-host summary",
                    "responses": {
                        "200": {
                            "description": "Token-efficient NodeSummary",
                            "content": { "application/json": { "schema": summary_schema } }
                        }
                    }
                }
            },
            "/health": {
                "get": {
                    "summary": "Node health and readiness",
                    "responses": {
                        "200": {
                            "description": "NodeHealth status",
                            "content": { "application/json": { "schema": health_schema } }
                        }
                    }
                }
            }
        }
    }))
}

fn escape_prom(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ")
}
