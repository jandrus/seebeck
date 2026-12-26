use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use seebeck_protocol::*;
use serde_json::{Value, json};
use std::net::IpAddr;
use std::time::Duration;
use tower::ServiceExt;

use super::*;
use crate::auth::{Actor, LoginThrottle, MIN_PASSWORD_CHARS, hash_password, verify_password};
use crate::http::{MonitorHttpState, build_router};
use crate::storage::StorageError;

const PASSWORD: &str = "correct horse";

/// A web client with its own cookie.
pub struct Web {
    app: Router,
    cookie: Option<String>,
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub text: String,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
}

impl Web {
    pub fn new(b: &Bench) -> Self {
        Self {
            app: build_router(MonitorHttpState::new(b.core.clone()), true),
            cookie: None,
        }
    }

    pub fn anonymous(&self) -> Self {
        Self {
            app: self.app.clone(),
            cookie: None,
        }
    }

    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(cookie) = &self.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = match body {
            Some(json) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let (status, headers) = (resp.status(), resp.headers().clone());
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        Answer {
            status,
            headers,
            text: String::from_utf8_lossy(&bytes).into(),
        }
    }

    pub async fn get(&self, path: &str) -> Answer {
        self.send(Method::GET, path, None, &[]).await
    }

    pub async fn post(&self, path: &str, body: Value) -> Answer {
        self.send(Method::POST, path, Some(body), &[]).await
    }

    pub async fn put(&self, path: &str, body: Value) -> Answer {
        self.send(Method::PUT, path, Some(body), &[]).await
    }

    pub async fn sign_in(&self, username: &str, password: &str) -> Self {
        let credentials = json!({ "username": username, "password": password });
        let answer = self.post("/api/v1/auth/login", credentials).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text);
        Self {
            app: self.app.clone(),
            cookie: Some(cookie_of(&answer)),
        }
    }
}

fn cookie_of(answer: &Answer) -> String {
    let cookie = answer.headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    cookie.split(';').next().unwrap().into()
}

pub async fn add_user(b: &Bench, name: &str, role: UserRole, grant: &[&str]) -> i64 {
    let mut permissions = serde_json::to_value(UserPermissions::viewer_default()).unwrap();
    for g in grant {
        permissions[*g] = json!(true);
    }
    let req = CreateUserRequest {
        username: name.into(),
        password: PASSWORD.into(),
        role,
        permissions: Some(serde_json::from_value(permissions).unwrap()),
    };
    b.core.create_user(Actor::Local, &req).await.unwrap().id
}

pub async fn signed_in(b: &Bench, name: &str, role: UserRole, grant: &[&str]) -> Web {
    add_user(b, name, role, grant).await;
    Web::new(b).sign_in(name, PASSWORD).await
}

// D5
#[tokio::test]
async fn the_first_admin_needs_the_setup_code() {
    let b = Bench::new();
    let web = Web::new(&b);
    let hour = jiff::SignedDuration::from_hours(1);
    let old = b.core.storage.issue_setup_code(b.core.now(), hour).unwrap();
    let code = b.core.storage.issue_setup_code(b.core.now(), hour).unwrap();
    let bootstrap = async |code: &str| {
        let body = json!({ "setup_code": code, "username": "james", "password": PASSWORD });
        web.post("/api/v1/auth/bootstrap", body).await
    };
    assert_eq!(bootstrap("").await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        bootstrap(&old).await.status,
        StatusCode::FORBIDDEN,
        "replaced"
    );
    b.clock.advance(3601);
    assert_eq!(
        bootstrap(&code).await.status,
        StatusCode::FORBIDDEN,
        "expired"
    );

    let code = b.core.storage.issue_setup_code(b.core.now(), hour).unwrap();
    let typed = code.to_lowercase().replace('-', " ");
    let answer = bootstrap(&typed).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{}", answer.text);
    assert_eq!(answer.json()["role"], "admin");
    cookie_of(&answer);
    assert_eq!(bootstrap(&code).await.status, StatusCode::CONFLICT);
    assert!(b.core.storage.issue_setup_code(b.core.now(), hour).is_err());
}

// SB-11
#[tokio::test]
async fn manage_users_does_not_make_an_admin() {
    let b = Bench::new();
    let admin = add_user(&b, "admin", UserRole::Admin, &[]).await;
    let nodes = add_user(&b, "nodes", UserRole::Viewer, &["manage_nodes"]).await;
    let plain = add_user(&b, "plain", UserRole::Viewer, &[]).await;
    let me = add_user(&b, "eve", UserRole::Viewer, &["manage_users"]).await;
    let eve = Web::new(&b).sign_in("eve", PASSWORD).await;
    let user = |id: i64| format!("/api/v1/users/{id}");
    let all = json!(UserPermissions::admin_all());

    for (path, body) in [
        (user(me), json!({ "role": "admin" })),
        (user(me), json!({ "permissions": all })),
        (user(plain), json!({ "role": "admin" })),
        (user(admin), json!({ "password": "taken over" })),
        (user(admin), json!({ "role": "viewer" })),
        // Someone who can do something she cannot
        (user(nodes), json!({ "password": "taken over" })),
        // Lowering their permissions in the same request does not make it allowed
        (
            user(nodes),
            json!({ "password": "taken over", "permissions": UserPermissions::viewer_default() }),
        ),
    ] {
        let answer = eve.put(&path, body.clone()).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{path} {body}");
    }
    for role in ["admin", "viewer"] {
        let body =
            json!({ "username": "x", "password": PASSWORD, "role": role, "permissions": all });
        let answer = eve.post("/api/v1/users", body).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{role}");
    }
    for id in [admin, nodes] {
        let answer = eve.send(Method::DELETE, &user(id), None, &[]).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN);
    }
    // What she may do
    let body = json!({ "password": "a new password" });
    assert_eq!(eve.put(&user(plain), body).await.status, StatusCode::OK);
    let body = json!({ "username": "new", "password": PASSWORD });
    assert_eq!(
        eve.post("/api/v1/users", body).await.status,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn the_last_admin_stays() {
    let b = Bench::new();
    let id = add_user(&b, "admin", UserRole::Admin, &[]).await;
    assert!(matches!(
        b.core.delete_user(Actor::Local, id),
        Err(StorageError::Conflict(_))
    ));
    let demote = UpdateUserRequest {
        role: Some(UserRole::Viewer),
        permissions: None,
        password: None,
    };
    assert!(matches!(
        b.core.update_user(Actor::Local, id, &demote, None).await,
        Err(StorageError::Conflict(_))
    ));
}

// SB-12
#[tokio::test]
async fn a_password_reset_ends_other_sessions() {
    let b = Bench::new();
    let admin = signed_in(&b, "admin", UserRole::Admin, &[]).await;
    let id = add_user(&b, "alice", UserRole::Viewer, &["manage_silences"]).await;
    let stolen = Web::new(&b).sign_in("alice", PASSWORD).await;
    let settings = "/api/v1/settings";
    assert_eq!(stolen.get(settings).await.status, StatusCode::OK);
    let body = json!({ "password": "another password" });
    let answer = admin.put(&format!("/api/v1/users/{id}"), body).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(stolen.get(settings).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(admin.get(settings).await.status, StatusCode::OK);
}

#[tokio::test]
async fn users_can_change_their_own_password() {
    let b = Bench::new();
    let here = signed_in(&b, "alice", UserRole::Viewer, &[]).await;
    let elsewhere = Web::new(&b).sign_in("alice", PASSWORD).await;
    let change =
        |current: &str, new: &str| json!({ "current_password": current, "new_password": new });
    let path = "/api/v1/auth/password";

    let wrong = here.post(path, change("nope", "another password")).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let short = here.post(path, change(PASSWORD, "short")).await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST);
    let ok = here.post(path, change(PASSWORD, "another password")).await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);

    let settings = "/api/v1/settings";
    assert_eq!(
        here.get(settings).await.status,
        StatusCode::OK,
        "stays signed in"
    );
    assert_eq!(
        elsewhere.get(settings).await.status,
        StatusCode::UNAUTHORIZED
    );
    here.anonymous().sign_in("alice", "another password").await;
}

// SB-13
#[tokio::test]
async fn mcp_needs_the_same_access_as_the_dashboard() {
    let b = Bench::new();
    b.add("rig-01");
    let user = signed_in(&b, "alice", UserRole::Viewer, &[]).await;
    let web = user.anonymous();
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": { "name": "get_fleet_summary" } });
    assert_eq!(web.post("/mcp", call.clone()).await.status, StatusCode::OK);
    b.core
        .update_access_settings(&AccessSettings {
            allow_anonymous_view: false,
        })
        .unwrap();
    assert_eq!(
        web.get("/api/v1/summary").await.status,
        StatusCode::UNAUTHORIZED
    );
    let denied = web.post("/mcp", call.clone()).await;
    assert_eq!(denied.status, StatusCode::UNAUTHORIZED);
    assert!(!denied.text.contains("rig-01"));
    assert_eq!(user.post("/mcp", call.clone()).await.status, StatusCode::OK);

    for (origin, status) in [
        ("http://localhost:3000", StatusCode::OK),
        ("http://[::1]", StatusCode::OK),
        ("http://localhost.evil.example", StatusCode::FORBIDDEN),
        ("http://127.0.0.1.evil.example", StatusCode::FORBIDDEN),
        ("http://localhost@evil.example", StatusCode::FORBIDDEN),
        ("null", StatusCode::FORBIDDEN),
    ] {
        let answer = user
            .send(
                Method::POST,
                "/mcp",
                Some(call.clone()),
                &[("origin", origin)],
            )
            .await;
        assert_eq!(answer.status, status, "{origin}");
    }
}

// SB-14
#[tokio::test]
async fn settings_are_shown_only_to_those_who_manage_them() {
    let b = Bench::with_telegram();
    b.add("rig-01");
    b.run("rig-01", 10, |_| {}).await;
    let admin = signed_in(&b, "admin", UserRole::Admin, &[]).await;
    let web = admin.anonymous();
    assert_eq!(
        web.get("/api/v1/settings").await.status,
        StatusCode::UNAUTHORIZED
    );

    let viewer = signed_in(&b, "v", UserRole::Viewer, &[]).await;
    assert_eq!(viewer.get("/api/v1/settings").await.json(), json!({}));
    let nodes = signed_in(&b, "n", UserRole::Viewer, &["manage_nodes"]).await;
    let view = nodes.get("/api/v1/settings").await.json();
    assert_eq!(view["nodes"][0]["name"], "rig-01");
    assert_eq!(view.as_object().unwrap().len(), 1);

    let all = admin.get("/api/v1/settings").await;
    assert_eq!(all.json().as_object().unwrap().len(), 6);
    assert_eq!(all.json()["telegram"]["token_hint"], "••••9876");
    assert!(!all.text.contains("SUPER_SECRET"));

    // The public views do not contain private details either.
    for path in ["/api/v1/summary", "/api/v1/hosts", "/api/v1/hosts/rig-01"] {
        let public = web.get(path).await;
        assert_eq!(public.status, StatusCode::OK);
        assert!(!public.text.contains(":9110"), "{path}");
        assert!(!public.text.contains("\"alarms\""), "{path}");
        assert!(admin.get(path).await.text.contains(":9110"), "{path}");
    }
}

#[tokio::test]
async fn an_offline_host_does_not_reveal_its_address() {
    let e = crate::poller::HttpNodeFetcher::new(500)
        .fetch("http://127.0.0.1:1")
        .await
        .unwrap_err();
    assert!(!e.contains("127.0.0.1"), "{e}");
    assert!(e.contains("refused"), "{e}");
}

#[tokio::test]
async fn every_write_needs_its_own_permission() {
    let b = Bench::new();
    b.add("rig-01");
    let web = signed_in(&b, "v", UserRole::Viewer, &[]).await;
    for (method, path, body) in [
        (
            Method::PUT,
            "/api/v1/settings/alarms",
            json!(b.core.alarm_defaults().unwrap()),
        ),
        (
            Method::PUT,
            "/api/v1/nodes/1/alarms",
            json!({ "revision": "", "policy": AlarmPolicy::default() }),
        ),
        (
            Method::PUT,
            "/api/v1/settings/access",
            json!({ "allow_anonymous_view": true }),
        ),
        (Method::POST, "/api/v1/settings/telegram/test", json!({})),
        (Method::PUT, "/api/v1/settings/email", json!(mailbox())),
        (Method::POST, "/api/v1/settings/email/test", json!({})),
        (Method::POST, "/api/v1/nodes", json!(node("x"))),
        (Method::DELETE, "/api/v1/nodes/1", json!({})),
        (
            Method::POST,
            "/api/v1/nodes/probe",
            json!({ "url": "http://x" }),
        ),
        (
            Method::POST,
            "/api/v1/silences",
            json!({ "reason": "", "duration_minutes": 5 }),
        ),
        (Method::GET, "/api/v1/users", json!({})),
    ] {
        let anonymous = web.anonymous();
        let answer = anonymous
            .send(method.clone(), path, Some(body.clone()), &[])
            .await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{method} {path}");
        let answer = web.send(method.clone(), path, Some(body), &[]).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn cross_site_requests_are_rejected() {
    let b = Bench::new();
    let admin = signed_in(&b, "admin", UserRole::Admin, &[]).await;
    let body = json!({ "allow_anonymous_view": true });
    let answer = admin
        .send(
            Method::PUT,
            "/api/v1/settings/access",
            Some(body),
            &[("sec-fetch-site", "cross-site")],
        )
        .await;
    assert_eq!(answer.status, StatusCode::FORBIDDEN);
}

// SB-15
#[tokio::test]
async fn guessing_passwords_is_slowed_down() {
    let b = Bench::new();
    add_user(&b, "alice", UserRole::Viewer, &[]).await;
    let web = Web::new(&b);
    let login = async |password: &str| {
        let body = json!({ "username": "alice", "password": password });
        web.post("/api/v1/auth/login", body).await
    };
    for _ in 0..LoginThrottle::FREE_ATTEMPTS {
        assert_eq!(login("wrong").await.status, StatusCode::UNAUTHORIZED);
    }
    let blocked = login(PASSWORD).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = blocked.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    b.clock.advance(wait);
    assert_eq!(login(PASSWORD).await.status, StatusCode::OK);
    assert_eq!(
        login("wrong").await.status,
        StatusCode::UNAUTHORIZED,
        "forgiven"
    );
}

#[test]
fn the_wait_grows_and_counts_attempts_that_have_not_finished() {
    let throttle = LoginThrottle::default();
    let now = Instant::now();
    let (a, other): (IpAddr, IpAddr) = ("10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap());
    for _ in 0..LoginThrottle::FREE_ATTEMPTS {
        throttle.begin(a, "x", now).unwrap();
    }
    let first = throttle.begin(a, "x", now).unwrap_err();
    assert_eq!(throttle.begin(other, "x", now), Ok(()));
    throttle.begin(a, "x", now + first).unwrap();
    assert!(throttle.begin(a, "x", now + first).unwrap_err() > first);
    assert_eq!(
        throttle.begin(a, "x", now + Duration::from_secs(3600)),
        Ok(())
    );
}

#[test]
fn passwords_have_limits_and_unknown_users_take_as_long() {
    assert!(hash_password(&"x".repeat(MIN_PASSWORD_CHARS - 1)).is_err());
    assert!(hash_password(&"x".repeat(2000)).is_err());
    let hash = hash_password(PASSWORD).unwrap();
    assert!(verify_password(PASSWORD, Some(&hash)));
    assert!(!verify_password("wrong", Some(&hash)));
    assert!(!verify_password("unknown user", None));

    let time = |hash: Option<&str>| {
        let start = Instant::now();
        verify_password("wrong", hash);
        start.elapsed()
    };
    let (known, unknown) = (time(Some(&hash)), time(None));
    assert!(unknown > known / 4, "known {known:?}, unknown {unknown:?}");
}

// SB-15
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_logins_do_not_block_the_monitor() {
    let b = Bench::new();
    add_user(&b, "alice", UserRole::Viewer, &[]).await;
    let logins: Vec<_> = (0..12)
        .map(|_| {
            let core = b.core.clone();
            tokio::spawn(async move { core.login("alice", "wrong").await.unwrap() })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let start = Instant::now();
    b.core.health();
    let waited = start.elapsed();
    assert!(
        logins.iter().any(|l| !l.is_finished()),
        "the logins were still running"
    );
    let one = Instant::now();
    verify_password("wrong", None);
    assert!(waited < one.elapsed(), "health took {waited:?}");
    for l in logins {
        assert!(l.await.unwrap().is_none());
    }
}

// SB-33
#[tokio::test]
async fn pages_have_security_headers_and_errors_are_json() {
    let b = Bench::new();
    let web = Web::new(&b);
    for path in ["/", "/api/v1/summary"] {
        let headers = web.get(path).await.headers;
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("default-src 'none'")
        );
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
    for path in [
        "/api/v1/nope",
        "/api/v1/alerts?state=foo",
        "/api/v1/alerts?limit=x",
        "/api/v1/gpus?vendor=foo",
        "/api/v1/hosts/nobody",
        "/api/v1/hosts/nobody/history?metric=cpu_pct",
    ] {
        let answer = web.get(path).await;
        assert!(answer.status.is_client_error(), "{path}: {}", answer.status);
        assert!(answer.json()["error"]["message"].is_string(), "{path}");
    }
    let body = json!({ "username": 5 });
    let answer = web.post("/api/v1/auth/login", body).await;
    assert!(answer.json()["error"]["message"].is_string());
}

#[tokio::test]
async fn the_page_has_a_logo_and_a_tab_icon() {
    let b = Bench::new();
    let web = Web::new(&b);
    let page = web.get("/").await.text;
    assert!(page.contains(r#"<link rel="icon" type="image/svg+xml" href="/logo.svg""#));
    assert!(page.contains(r#"<img src="/logo.svg""#));
    let logo = web.get("/logo.svg").await;
    assert_eq!(logo.headers[header::CONTENT_TYPE], "image/svg+xml");
    assert!(logo.text.starts_with("<svg "));
}

// SB-04
#[tokio::test]
async fn health_answers_503_when_polling_has_stopped() {
    let b = Bench::new();
    let web = Web::new(&b);
    assert_eq!(web.get("/api/v1/health").await.status, StatusCode::OK);
    b.clock.advance(120);
    let answer = web.get("/api/v1/health").await;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer.json()["problems"][0]["code"], "polling_stopped");
}

#[tokio::test]
async fn signing_in_does_not_forgive_guesses_at_another_account() {
    let b = Bench::new();
    add_user(&b, "boss", UserRole::Admin, &[]).await;
    add_user(&b, "alice", UserRole::Viewer, &[]).await;
    let web = Web::new(&b);
    let mut guesses = 0;
    for _ in 0..5 {
        for _ in 0..4 {
            let body = json!({ "username": " Boss", "password": "a wrong guess" });
            let answer = web.post("/api/v1/auth/login", body).await;
            guesses += usize::from(answer.status == StatusCode::UNAUTHORIZED);
        }
        let body = json!({ "username": "alice", "password": PASSWORD });
        web.post("/api/v1/auth/login", body).await;
    }
    assert!(
        guesses <= LoginThrottle::FREE_ATTEMPTS as usize,
        "{guesses}"
    );
}

#[tokio::test]
async fn an_admin_made_a_viewer_can_no_longer_manage_anything() {
    let b = Bench::new();
    let boss = signed_in(&b, "boss", UserRole::Admin, &[]).await;
    let id = add_user(&b, "carol", UserRole::Admin, &[]).await;
    // What the web UI sends.
    let path = format!("/api/v1/users/{id}");
    let answer = boss.put(&path, json!({ "role": "viewer" })).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text);
    let expected = serde_json::to_value(UserPermissions::viewer_default()).unwrap();
    assert_eq!(answer.json()["permissions"], expected);
}

#[tokio::test]
async fn account_names_are_not_shown_to_anonymous_visitors() {
    let b = Bench::new();
    let boss = signed_in(&b, "boss", UserRole::Admin, &[]).await;
    let silence = json!({ "duration_minutes": 60, "reason": "maintenance" });
    let made = boss.post("/api/v1/silences", silence).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text);
    let seen = boss.get("/api/v1/silences").await.text;
    assert!(seen.contains("boss"), "{seen}");
    let seen = boss.anonymous().get("/api/v1/silences").await.text;
    assert!(
        seen.contains("maintenance") && !seen.contains("boss"),
        "{seen}"
    );
}
