//! The local socket, with the real client on the other side.

use axum::http::StatusCode;
use seebeck_protocol::{FleetStatus, FleetSummary, HostDetail, MonitorSettingsView};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::net::UnixListener;

use super::*;
use crate::cli::check_exit_code;
use crate::client::{ClientError, MonitorClient};
use crate::http::build_local_router;

async fn listening(b: &Bench) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.sock");
    let listener = UnixListener::bind(&path).unwrap();
    tokio::spawn(axum::serve(listener, build_local_router(b.core.clone())).into_future());
    (dir, path)
}

// D1, SB-17
#[tokio::test]
async fn local_queries_work_without_signing_in() {
    let b = Bench::with_telegram();
    b.core
        .update_access_settings(&AccessSettings {
            allow_anonymous_view: false,
        })
        .unwrap();
    b.add("rig 01");
    b.run("rig 01", 10, |_| {}).await;
    let (_dir, path) = listening(&b).await;
    let client = MonitorClient::new(path);

    let summary: FleetSummary = client.get(&["summary"], &[]).await.unwrap();
    assert_eq!(summary.fleet_status, FleetStatus::Healthy);
    let host: HostDetail = client.get(&["hosts", "rig 01"], &[]).await.unwrap();
    assert_eq!(host.rollup.url.unwrap(), url("rig 01"));
    let settings: MonitorSettingsView = client.get(&["settings"], &[]).await.unwrap();
    let telegram = settings.telegram.unwrap();
    assert!(telegram.token_configured && !format!("{telegram:?}").contains("SUPER_SECRET"));

    let query = [("state", Some("foo".to_string())), ("host", None)];
    let e = client.get::<Value>(&["alerts"], &query).await.unwrap_err();
    assert_eq!(e.code(), "bad_request");
    assert!(e.to_string().contains("firing"), "{e}");
    let e = client.get::<Value>(&["hosts", "nobody"], &[]).await;
    assert_eq!(e.unwrap_err().code(), "not_found");

    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": { "name": "inspect_host", "arguments": { "host": "rig 01" } } });
    let answer = client.mcp(&call).await.unwrap();
    assert_eq!(answer["result"]["structuredContent"]["status"], "online");
}

#[tokio::test]
async fn nothing_can_be_changed_through_the_local_socket() {
    let b = Bench::new();
    let (_dir, path) = listening(&b).await;
    let http = reqwest::Client::builder()
        .unix_socket(path)
        .build()
        .unwrap();
    for (method, target) in [
        ("POST", "nodes"),
        ("POST", "auth/login"),
        ("POST", "auth/bootstrap"),
        ("POST", "silences"),
        ("PUT", "settings/alarms"),
        ("PUT", "settings/telegram"),
        ("PUT", "settings/email"),
        ("POST", "settings/email/test"),
        ("DELETE", "nodes/1"),
        ("GET", "users"),
    ] {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let url = format!("http://localhost/api/v1/{target}");
        let status = http
            .request(method, url)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16();
        let refused = [StatusCode::NOT_FOUND, StatusCode::METHOD_NOT_ALLOWED];
        assert!(
            refused.iter().any(|s| s.as_u16() == status),
            "{target}: {status}"
        );
    }
}

// SB-04, SB-17
#[tokio::test]
async fn a_missing_monitor_and_missing_access_are_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monitor.sock");
    let ask = async |path: &Path| {
        let client = MonitorClient::new(path.into());
        client
            .get::<FleetSummary>(&["summary"], &[])
            .await
            .unwrap_err()
    };
    assert!(matches!(ask(&path).await, ClientError::NotRunning(_)));
    // A socket file left behind by a monitor that was killed
    drop(UnixListener::bind(&path).unwrap());
    let e = ask(&path).await;
    assert!(matches!(e, ClientError::NotRunning(_)));
    assert!(e.to_string().contains("systemctl start"));

    if !nix::unistd::geteuid().is_root() {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let e = ask(&path).await;
        assert!(matches!(e, ClientError::Denied(_)));
        assert!(e.to_string().contains("usermod"));
    }
}

// SB-04
#[test]
fn an_unknown_fleet_is_not_a_success() {
    assert_eq!(check_exit_code(FleetStatus::Healthy, false), 0);
    assert_eq!(check_exit_code(FleetStatus::Unknown, false), 1);
    assert_eq!(check_exit_code(FleetStatus::Unknown, true), 3);
    assert_eq!(check_exit_code(FleetStatus::Critical, false), 11);
    assert_eq!(check_exit_code(FleetStatus::Critical, true), 2);
}

#[test]
fn the_doctor_warns_only_when_no_channel_is_on() {
    let b = Bench::new();
    let checks = || {
        let settings = b.core.settings_view(|_| true).unwrap();
        crate::cli::notification_checks(&settings)
            .into_iter()
            .map(|c| (c.name, c.status == CheckStatus::Warn, c.detail))
            .collect::<Vec<_>>()
    };
    let off = "Telegram and email are off, so alerts are only shown in the web UI";
    assert_eq!(checks(), [("notifications".into(), true, off.into())]);
    b.enable_email(true);
    let email = "on, through smtp.example.com to ops@example.com, boss@example.org";
    assert_eq!(checks(), [("email".into(), false, email.into())]);
    b.enable_telegram(true);
    assert_eq!(
        checks()[0],
        ("telegram".into(), false, "on, chat -100123".into())
    );
}
