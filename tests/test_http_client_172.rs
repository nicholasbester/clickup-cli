//! Regression tests for the HTTP client issues reported in #172: upload
//! error mapping, the uncapped 429 wait, `retry_after`, the real 5xx
//! status, `--timeout 0`, JSON errors under `json-compact`, and retries
//! after transport errors.

use assert_cmd::Command;
use clickup_cli::client::{ClickUpClient, MAX_RATE_LIMIT_WAIT_SECS};
use clickup_cli::error::CliError;
use serde_json::json;
use std::io::Read;
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A client whose retry waits are 1 ms instead of 1 s.
fn fast_client(base_url: &str, timeout_secs: u64) -> ClickUpClient {
    ClickUpClient::new(
        &clickup_cli::auth_token::AuthToken::personal("pk_test_token"),
        timeout_secs,
    )
    .unwrap()
    .with_base_url(base_url)
    .with_retry_unit(Duration::from_millis(1))
}

fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir)
        .env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_OUTPUT")
        .env_remove("CLICKUP_TASK_ID");
    cmd
}

fn upload_fixture() -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "hello").unwrap();
    (dir, file)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

// ── Uploads share the status mapping ─────────────────────────────────────

#[tokio::test]
async fn upload_403_is_forbidden_with_hint() {
    let (_dir, file) = upload_fixture();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/abc/attachment"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"err": "No access"})))
        .expect(1)
        .mount(&server)
        .await;

    let err = fast_client(&server.uri(), 30)
        .upload_file("/v2/task/abc/attachment", &file)
        .await
        .unwrap_err();
    assert!(matches!(err, CliError::Forbidden { .. }), "{err:?}");
    assert_eq!(err.exit_code(), 2);
    assert!(err.hint().is_some());
}

#[tokio::test]
async fn upload_is_retried_once_after_429() {
    let (_dir, file) = upload_fixture();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/abc/attachment"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/task/abc/attachment"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "a1"})))
        .expect(1)
        .mount(&server)
        .await;

    let resp = fast_client(&server.uri(), 30)
        .upload_file("/v2/task/abc/attachment", &file)
        .await
        .unwrap();
    assert_eq!(resp["id"], "a1");
}

#[tokio::test]
async fn upload_error_reads_message_field() {
    let (_dir, file) = upload_fixture();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/abc/attachment"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"message": "File too big"})))
        .mount(&server)
        .await;

    let err = fast_client(&server.uri(), 30)
        .upload_file("/v2/task/abc/attachment", &file)
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "File too big");
    assert_eq!(err.exit_code(), 1);
}

#[tokio::test]
async fn upload_5xx_is_not_retried_and_reports_real_status() {
    let (_dir, file) = upload_fixture();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/abc/attachment"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&server)
        .await;

    let err = fast_client(&server.uri(), 30)
        .upload_file("/v2/task/abc/attachment", &file)
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 5);
    assert_eq!(err.status(), Some(503));
    assert!(err.to_string().contains("not retried"), "{err}");
}

// ── 429 wait cap and retry_after ─────────────────────────────────────────

#[tokio::test]
async fn rate_limit_reset_beyond_cap_fails_without_waiting() {
    let server = MockServer::start().await;
    let reset = now_secs() + 86_400;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(429).insert_header("X-RateLimit-Reset", reset.to_string()),
        )
        .expect(1)
        .mount(&server)
        .await;

    // The default 1-second retry unit: a wait would be noticed.
    let client = ClickUpClient::new(
        &clickup_cli::auth_token::AuthToken::personal("pk_test_token"),
        30,
    )
    .unwrap()
    .with_base_url(&server.uri());
    let started = Instant::now();
    let err = client.get("/v2/user").await.unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(err.exit_code(), 4);
    match &err {
        CliError::RateLimited { retry_after, .. } => {
            let secs = retry_after.expect("retry_after set");
            assert!(secs > MAX_RATE_LIMIT_WAIT_SECS, "{secs}");
        }
        other => panic!("{other:?}"),
    }
    assert!(err.hint().unwrap().contains("Retry after"));
    assert!(err.to_string().contains("not retried"), "{err}");
    // The delay is given once, by the Display suffix.
    assert_eq!(err.to_string().matches(" seconds").count(), 1, "{err}");
}

#[tokio::test]
async fn rate_limited_after_retry_carries_retry_after() {
    let server = MockServer::start().await;
    let reset = now_secs() + 5;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("X-RateLimit-Reset", reset.to_string())
                .set_body_json(json!({"err": "Rate limited"})),
        )
        .expect(2)
        .mount(&server)
        .await;

    let err = fast_client(&server.uri(), 30)
        .get("/v2/user")
        .await
        .unwrap_err();
    let secs = match &err {
        CliError::RateLimited {
            retry_after: Some(s),
            ..
        } => *s,
        other => panic!("{other:?}"),
    };
    // Reset minus now, plus one second of margin (allow a second of drift).
    assert!((5..=6).contains(&secs), "{secs}");
    assert!(err.hint().unwrap().contains("Retry after"));
    // MCP tool errors use Display, which carries the delay too.
    assert!(err.to_string().contains("retry after"), "{err}");
}

// Without X-RateLimit-Reset the client still retries once after 1s, but
// does not invent a retry-after hint.
#[tokio::test]
async fn rate_limited_without_reset_header_has_no_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(429).set_body_json(json!({"err": "Rate limited"})))
        .expect(2)
        .mount(&server)
        .await;

    let err = fast_client(&server.uri(), 30)
        .get("/v2/user")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CliError::RateLimited {
                retry_after: None,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(err.hint().is_none());
}

/// Mount a 429 with the given reset header, then a 200; return how many
/// requests the client made.
async fn requests_for_reset(reset: u64) -> usize {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(429).insert_header("X-RateLimit-Reset", reset.to_string()),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user": {}})))
        .mount(&server)
        .await;
    let _ = fast_client(&server.uri(), 30).get("/v2/user").await;
    server.received_requests().await.unwrap().len()
}

#[tokio::test]
async fn rate_limit_cap_boundary() {
    let now = now_secs();
    // 61s away: wait 62s, within the cap plus skew slack -> retried.
    assert_eq!(requests_for_reset(now + 61).await, 2);
    // 70s away: beyond the cap -> fails at once.
    assert_eq!(requests_for_reset(now + 70).await, 1);
    // Millisecond resets are recognised: 2s away is retried, a day away is not.
    assert_eq!(requests_for_reset((now + 2) * 1000).await, 2);
    assert_eq!(requests_for_reset((now + 86_400) * 1000).await, 1);
}

#[tokio::test]
async fn reset_in_milliseconds_reports_seconds() {
    let server = MockServer::start().await;
    let reset_ms = (now_secs() + 86_400) * 1000;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(429).insert_header("X-RateLimit-Reset", reset_ms.to_string()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let err = fast_client(&server.uri(), 30)
        .get("/v2/user")
        .await
        .unwrap_err();
    match err {
        CliError::RateLimited {
            retry_after: Some(s),
            ..
        } => assert!((86_400..=86_402).contains(&s), "{s}"),
        other => panic!("{other:?}"),
    }
}

// The one 429 retry is available even after the 5xx backoff retries are used.
#[tokio::test]
async fn rate_limit_retry_survives_earlier_5xx_retries() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(3)
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user": {"id": 7}})))
        .expect(1)
        .mount(&server)
        .await;

    let resp = fast_client(&server.uri(), 30)
        .get("/v2/user")
        .await
        .unwrap();
    assert_eq!(resp["user"]["id"], 7);
}

// ── Real 5xx status ──────────────────────────────────────────────────────

#[tokio::test]
async fn server_error_reports_real_status() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/list/1/task"))
        .respond_with(ResponseTemplate::new(502).set_body_json(json!({"err": "Bad gateway"})))
        .expect(2)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args(["api", "POST", "/v2/list/1/task", "--body", "{}"])
        .assert()
        .code(5)
        .stderr(predicates::str::contains("Status:  502"));

    // The JSON error carries the status too; the message has no suffix.
    let out = clickup(dir.path(), &server)
        .args(["--output", "json", "api", "POST", "/v2/list/1/task"])
        .args(["--body", "{}"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5));
    let err: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["status"], 502);
    assert!(!err["message"].as_str().unwrap().contains("(HTTP 502)"));
}

// MCP tool errors are built from Display, which carries the real status.
#[test]
fn server_error_display_carries_status() {
    let err = CliError::ServerError {
        message: "Bad gateway".into(),
        status: Some(502),
    };
    assert_eq!(err.to_string(), "Bad gateway (HTTP 502)");
    assert_eq!(err.message(), "Bad gateway");
    assert!(err.hint().unwrap().contains("server error"));
    let timeout = CliError::ServerError {
        message: "Request failed for /v2/user: timed out".into(),
        status: None,
    };
    assert_eq!(timeout.to_string(), timeout.message());
    let hint = timeout.hint().unwrap();
    assert!(hint.contains("timed out"), "{hint}");
    assert!(!hint.contains("ClickUp server error"), "{hint}");
}

// ── --timeout 0 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn timeout_zero_is_rejected_before_sending() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user": {}})))
        .expect(0)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args(["--timeout", "0", "auth", "whoami"])
        .assert()
        .code(1)
        .stderr(predicates::str::contains("--timeout"));
}

#[test]
fn client_rejects_zero_timeout() {
    let err = ClickUpClient::new(&clickup_cli::auth_token::AuthToken::personal("pk_x"), 0)
        .err()
        .expect("zero timeout rejected");
    assert_eq!(err.exit_code(), 1);
}

// ── JSON output under json-compact ───────────────────────────────────────

#[tokio::test]
async fn json_compact_errors_are_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/nope"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"err": "Task not found"})))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["--output", "json-compact", "task", "get", "nope"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let err: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["error"], true);
    assert_eq!(err["exit_code"], 3);
    assert_eq!(err["message"], "Task not found");
}

#[tokio::test]
async fn json_compact_workspace_plan_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/plan"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"plan_name": "Business", "plan_id": 3})),
        )
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["--output", "json-compact", "workspace", "plan"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    // json-compact is the compact row (#174), not the raw object.
    assert_eq!(body[0]["plan_name"], "Business");
}

#[tokio::test]
async fn json_compact_acl_update_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path("/v3/workspaces/9001/list/l1/acls"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["--output", "json-compact", "acl", "update", "list", "l1"])
        .args(["--private", "true"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["ok"], true);
}

// ── Transport errors ─────────────────────────────────────────────────────

/// A local server that accepts each connection, reads a little, then drops
/// it without answering: the request reached the server, but no response
/// came back. Returns its base URL and the accept count.
fn hang_up_server() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            drop(stream);
        }
    });
    (format!("http://{}", addr), count)
}

/// A base URL on which nothing listens (connection refused).
fn refused_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{}", addr)
}

#[tokio::test]
async fn get_is_retried_after_transport_error() {
    let (url, count) = hang_up_server();
    let err = fast_client(&url, 30).get("/v2/user").await.unwrap_err();
    assert_eq!(count.load(Ordering::SeqCst), 4);
    assert!(err.to_string().contains("after 4 attempts"), "{err}");
    assert!(!err.to_string().contains("not retried"), "{err}");
}

// The request may have reached ClickUp, so a write is not replayed.
#[tokio::test]
async fn write_is_not_retried_after_transport_error_past_connect() {
    let (url, count) = hang_up_server();
    let err = fast_client(&url, 30)
        .post("/v2/list/1/task", &json!({"name": "x"}))
        .await
        .unwrap_err();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(err.to_string().contains("not retried"), "{err}");
}

// Nothing was sent when the connection is refused, so even a write is
// retried, and its error carries no "may have been applied" warning.
#[tokio::test]
async fn connect_refused_is_retried_for_reads_and_writes() {
    let url = refused_url();
    let client = fast_client(&url, 30);
    let read = client.get("/v2/user").await.unwrap_err();
    let write = client
        .post("/v2/list/1/task", &json!({"name": "x"}))
        .await
        .unwrap_err();
    for err in [read, write] {
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("after 4 attempts"), "{err}");
        assert!(!err.to_string().contains("not retried"), "{err}");
    }
}

#[tokio::test]
async fn get_is_retried_after_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"user": {"id": 1}}))
                .set_delay(Duration::from_secs(3)),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user": {"id": 2}})))
        .expect(1)
        .mount(&server)
        .await;

    let resp = fast_client(&server.uri(), 1).get("/v2/user").await.unwrap();
    assert_eq!(resp["user"]["id"], 2);
}

#[tokio::test]
async fn write_timeout_exits_5_without_retry() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/list/1/task"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": "t1"}))
                .set_delay(Duration::from_secs(3)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let err = fast_client(&server.uri(), 1)
        .post("/v2/list/1/task", &json!({"name": "x"}))
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 5);
    assert_eq!(err.status(), None);
    assert!(err.to_string().contains("not retried"), "{err}");
}

// A timeout is retried at most once: each attempt takes the full --timeout.
#[tokio::test]
async fn get_timeout_is_retried_only_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"user": {}}))
                .set_delay(Duration::from_secs(3)),
        )
        .expect(2)
        .mount(&server)
        .await;

    let err = fast_client(&server.uri(), 1)
        .get("/v2/user")
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 5);
    assert!(err.to_string().contains("after 2 attempts"), "{err}");
}

// ── Failures while reading a 2xx body ────────────────────────────────────

/// A local server that answers every connection with a 200, a
/// Content-Length of 100 and only part of the body, then either closes the
/// connection or stalls for `stall`. Returns its base URL and the
/// connection count.
fn partial_body_server(stall: Option<Duration>) -> (String, Arc<AtomicUsize>) {
    use std::io::Write;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            seen.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"id\":",
                );
                let _ = stream.flush();
                if let Some(stall) = stall {
                    std::thread::sleep(stall);
                }
                drop(stream);
            });
        }
    });
    (format!("http://{}", addr), count)
}

#[tokio::test]
async fn get_is_retried_after_body_read_failure() {
    let (url, count) = partial_body_server(None);
    let err = fast_client(&url, 30).get("/v2/user").await.unwrap_err();
    assert_eq!(count.load(Ordering::SeqCst), 4);
    assert_eq!(err.exit_code(), 1);
    assert_ne!(err.status(), Some(200), "{err:?}");
    assert!(err.to_string().contains("after 4 attempts"), "{err}");
}

#[tokio::test]
async fn write_body_read_failure_is_not_retried_and_says_applied() {
    let (url, count) = partial_body_server(None);
    let err = fast_client(&url, 30)
        .post("/v2/list/1/task", &json!({"name": "x"}))
        .await
        .unwrap_err();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // The real 2xx status, not 0: ClickUp accepted the write.
    assert_eq!(err.status(), Some(200), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains("accepted the request"), "{msg}");
    assert!(msg.contains("(HTTP 200)"), "{msg}");
    assert!(msg.contains("the change was applied"), "{msg}");
}

// Even a stalled body (timeout) on a write is reported as applied, not as a
// timeout to retry.
#[tokio::test]
async fn write_body_read_timeout_says_applied() {
    let (url, count) = partial_body_server(Some(Duration::from_secs(3)));
    let err = fast_client(&url, 1)
        .post("/v2/list/1/task", &json!({"name": "x"}))
        .await
        .unwrap_err();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(err.status(), Some(200), "{err:?}");
    assert!(err.to_string().contains("the change was applied"), "{err}");
}

// A transport error has no HTTP status: no "Status: 0" line.
#[test]
fn transport_error_prints_no_status_zero() {
    let (url, _count) = hang_up_server();
    let dir = TempDir::new().unwrap();
    let out = Command::cargo_bin("clickup-cli")
        .unwrap()
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("CLICKUP_API_URL", &url)
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_OUTPUT")
        .args(["api", "POST", "/v2/list/1/task", "--body", "{}"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Request failed"), "{stderr}");
    assert!(!stderr.contains("Status:"), "{stderr}");
}

// The status goes before the write-state warning, not after it.
#[test]
fn write_server_error_display_puts_status_before_warning() {
    let err = CliError::ServerError {
        message: "Bad gateway (the request was not retried: ClickUp may already have applied this change, so check its current state before repeating it)".into(),
        status: Some(502),
    };
    assert!(
        err.to_string()
            .starts_with("Bad gateway (HTTP 502) (the request was not retried"),
        "{err}"
    );
}

#[tokio::test]
async fn body_read_timeout_exits_5_and_is_retried_once() {
    let (url, count) = partial_body_server(Some(Duration::from_secs(3)));
    let err = fast_client(&url, 1).get("/v2/user").await.unwrap_err();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(err.exit_code(), 5);
    assert_eq!(err.status(), None);
}

// ── Upload connect-failure retry (rebuilds the multipart form) ───────────

#[tokio::test]
async fn upload_connect_refused_is_retried() {
    let (_dir, file) = upload_fixture();
    let err = fast_client(&refused_url(), 30)
        .upload_file("/v2/task/abc/attachment", &file)
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("after 4 attempts"), "{err}");
    assert!(!err.to_string().contains("not retried"), "{err}");
}

// After a refused connection, the rebuilt form still carries the file.
#[tokio::test]
async fn upload_retry_resends_the_file() {
    let (_dir, file) = upload_fixture();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/abc/attachment"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/task/abc/attachment"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "a1"})))
        .mount(&server)
        .await;
    fast_client(&server.uri(), 30)
        .upload_file("/v2/task/abc/attachment", &file)
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for r in requests {
        assert!(String::from_utf8_lossy(&r.body).contains("hello"));
    }
}
