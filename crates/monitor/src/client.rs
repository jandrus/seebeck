//! Client for the running monitor over its local socket. The CLI and `seebeck mcp` use
//! it, so they see what the monitor sees and never need the database.

use reqwest::{StatusCode, Url};
use seebeck_protocol::MonitorHealth;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

use crate::net::describe_error;

/// Socket of the system service, in the unit's `RuntimeDirectory`.
pub const SYSTEM_SOCKET: &str = "/run/seebeck/monitor.sock";

#[derive(Debug, Error)]
pub enum ClientError {
    #[error(
        "The Seebeck monitor is not running (nothing answers on {}). Start it with \
         `sudo systemctl start seebeck-monitor`",
        .0.display()
    )]
    NotRunning(PathBuf),
    #[error(
        "You may not talk to the Seebeck monitor ({}). Add yourself to its group with \
         `sudo usermod -aG seebeck $USER`, then sign out and in again",
        .0.display()
    )]
    Denied(PathBuf),
    /// The monitor answered with an error.
    #[error("{message}")]
    Refused { code: String, message: String },
    #[error("The Seebeck monitor did not answer properly: {0}")]
    Broken(String),
}

impl ClientError {
    /// Stable code for `--json` output.
    pub fn code(&self) -> &str {
        match self {
            Self::NotRunning(_) => "monitor_not_running",
            Self::Denied(_) => "permission_denied",
            Self::Refused { code, .. } => code,
            Self::Broken(_) => "bad_answer",
        }
    }
}

/// Where a monitor run by an ordinary user puts its socket.
pub fn user_socket() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
    Some(Path::new(&dir).join("seebeck/monitor.sock"))
}

/// The socket to use when none was chosen: the system service's, else the user's own.
pub fn find_socket() -> PathBuf {
    let system = PathBuf::from(SYSTEM_SOCKET);
    // `exists` is false without access to the directory. Then the user is not in the
    // group, and connecting gives the right message.
    let no_access =
        std::fs::symlink_metadata(&system).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied);
    if system.exists() || no_access {
        return system;
    }
    user_socket().filter(|p| p.exists()).unwrap_or(system)
}

pub struct MonitorClient {
    http: reqwest::Client,
    socket: PathBuf,
}

impl MonitorClient {
    pub fn new(socket: PathBuf) -> Self {
        let http = reqwest::Client::builder()
            .unix_socket(socket.as_path())
            .timeout(Duration::from_secs(30))
            .build()
            .expect("reqwest client builder");
        Self { http, socket }
    }

    /// Reads `/api/v1/<path…>`. Path segments and query values are encoded here.
    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &[&str],
        query: &[(&str, Option<String>)],
    ) -> Result<T, ClientError> {
        let resp = self.send(self.http.get(url(path, query))).await?;
        let status = resp.status();
        let body = body_of(resp).await?;
        if !status.is_success() {
            return Err(refused(status, &body));
        }
        parse(body)
    }

    /// The monitor's own state, which it reports even when it answers 503.
    pub async fn health(&self) -> Result<MonitorHealth, ClientError> {
        let resp = self.send(self.http.get(url(&["health"], &[]))).await?;
        parse(body_of(resp).await?)
    }

    pub async fn mcp(&self, message: &Value) -> Result<Value, ClientError> {
        let request = self.http.post("http://localhost/mcp").json(message);
        let resp = self.send(request).await?;
        let status = resp.status();
        let body = body_of(resp).await?;
        if !status.is_success() {
            return Err(refused(status, &body));
        }
        Ok(body)
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ClientError> {
        request.send().await.map_err(|e| {
            // Connecting again tells why better than the wrapped error does.
            match UnixStream::connect(&self.socket).map_err(|e| e.kind()) {
                Err(ErrorKind::PermissionDenied) => ClientError::Denied(self.socket.clone()),
                Err(_) => ClientError::NotRunning(self.socket.clone()),
                Ok(_) => ClientError::Broken(describe_error(e)),
            }
        })
    }
}

fn url(path: &[&str], query: &[(&str, Option<String>)]) -> Url {
    let mut url = Url::parse("http://localhost/api/v1").expect("valid URL");
    url.path_segments_mut()
        .expect("http URLs have a path")
        .extend(path);
    let given = query.iter().filter_map(|(k, v)| Some((k, v.as_ref()?)));
    if given.clone().next().is_some() {
        url.query_pairs_mut().extend_pairs(given);
    }
    url
}

async fn body_of(resp: reqwest::Response) -> Result<Value, ClientError> {
    resp.json()
        .await
        .map_err(|e| ClientError::Broken(describe_error(e)))
}

fn parse<T: DeserializeOwned>(body: Value) -> Result<T, ClientError> {
    serde_json::from_value(body).map_err(|e| ClientError::Broken(e.to_string()))
}

fn refused(status: StatusCode, body: &Value) -> ClientError {
    let text = |pointer: &str| body.pointer(pointer).and_then(Value::as_str);
    ClientError::Refused {
        code: text("/error/code").unwrap_or("error").into(),
        message: text("/error/message").map_or_else(|| status.to_string(), str::to_string),
    }
}
