//! #195: under `--output json` / `json-compact` every stderr line is JSON.
//! Retry, pagination and other notes are one-line `{"note": ...}` /
//! `{"warning": ...}` objects, and a JSON error comes last. Table mode keeps
//! its plain-text wording, with "1 second" in the singular.
//!
//! Every command runs through the `common` isolation helpers (#196) against
//! a local mock, with CLICKUP_CONFIG inside the temp dir, a fake token and
//! fake IDs. The real ClickUp API is never called.

mod common;

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const JSON_MODES: [&str; 2] = ["json", "json-compact"];

/// A command isolated from the developer's real config and env.
fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = common::clickup_in(dir);
    cmd.env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_195")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0");
    cmd
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Every stderr line parsed as one JSON object; panics on any other line.
fn stderr_lines(stderr: &str) -> Vec<Value> {
    stderr
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l)
                .unwrap_or_else(|e| panic!("stderr line is not JSON ({e}): {l:?}\n{stderr}"));
            assert!(v.is_object(), "stderr line is not an object: {l:?}");
            v
        })
        .collect()
}

/// Run `args` in each JSON mode and return the parsed stderr lines and
/// stdout for each run.
fn run_json_modes(
    dir: &Path,
    server: &MockServer,
    args: &[&str],
    expected_exit: i32,
) -> Vec<(Vec<Value>, String)> {
    JSON_MODES
        .iter()
        .map(|mode| {
            let out = clickup(dir, server)
                .args(["--output", mode])
                .args(args)
                .output()
                .unwrap();
            let stderr = stderr_of(&out);
            assert_eq!(out.status.code(), Some(expected_exit), "{mode}: {stderr}");
            (stderr_lines(&stderr), stdout_of(&out))
        })
        .collect()
}

fn mount_rate_limited(server: &MockServer) -> impl std::future::Future<Output = ()> + '_ {
    // No X-RateLimit-Reset: a 429 waits one second and is retried once.
    Mock::given(method("GET"))
        .and(path("/v2/task/9001"))
        .respond_with(
            ResponseTemplate::new(429).set_body_json(json!({"err": "Rate limit reached"})),
        )
        .mount(server)
}

#[tokio::test]
async fn rate_limit_retry_then_failure_is_json_lines() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_rate_limited(&server).await;

    for (lines, stdout) in run_json_modes(dir.path(), &server, &["task", "get", "9001"], 4) {
        assert!(stdout.is_empty(), "{stdout}");
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0]["note"], json!("rate_limited"));
        assert_eq!(lines[0]["status"], json!(429));
        assert_eq!(lines[0]["retry_after_secs"], json!(1));
        assert_eq!(
            lines[0]["message"],
            json!("Rate limited. Waiting 1 second...")
        );
        // The error object is unchanged and comes last.
        assert_eq!(lines[1]["error"], json!(true));
        assert_eq!(lines[1]["status"], json!(429));
        assert_eq!(lines[1]["exit_code"], json!(4));
        assert!(lines[1]["message"]
            .as_str()
            .unwrap()
            .contains("Rate limit reached"));
    }
}

#[tokio::test]
async fn rate_limit_retry_table_mode_text_is_singular() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_rate_limited(&server).await;

    let out = clickup(dir.path(), &server)
        .args(["task", "get", "9001"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    let stderr = stderr_of(&out);
    assert!(
        stderr.starts_with("Rate limited. Waiting 1 second...\nError: "),
        "{stderr}"
    );
    assert!(!stderr.contains("seconds"), "{stderr}");
    assert!(!stderr.contains('{'), "{stderr}");
}

/// 500 on the first request, then `then` for the rest.
struct FailOnce {
    then: ResponseTemplate,
    sent: std::sync::atomic::AtomicUsize,
}

impl Respond for FailOnce {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        if self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            ResponseTemplate::new(500).set_body_json(json!({"err": "boom"}))
        } else {
            self.then.clone()
        }
    }
}

#[tokio::test]
async fn server_error_retry_on_get_is_json_lines() {
    for mode in JSON_MODES {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/task/9001"))
            .respond_with(FailOnce {
                then: ResponseTemplate::new(404).set_body_json(json!({"err": "Not found"})),
                sent: Default::default(),
            })
            .mount(&server)
            .await;

        let out = clickup(dir.path(), &server)
            .args(["--output", mode, "task", "get", "9001"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3));
        let lines = stderr_lines(&stderr_of(&out));
        assert_eq!(lines.len(), 2, "{mode}: {lines:?}");
        assert_eq!(lines[0]["note"], json!("server_error_retry"));
        assert_eq!(lines[0]["status"], json!(500));
        assert_eq!(lines[0]["retry_after_secs"], json!(1));
        assert_eq!(
            lines[0]["message"],
            json!("Server error (500). Retrying in 1s...")
        );
        assert_eq!(lines[1]["error"], json!(true));
        assert_eq!(lines[1]["status"], json!(404));
    }
}

#[tokio::test]
async fn server_error_retry_then_success_table_mode_unchanged() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/9001"))
        .respond_with(FailOnce {
            then: ResponseTemplate::new(200).set_body_json(json!({"id": "9001", "name": "T"})),
            sent: Default::default(),
        })
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["task", "get", "9001"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stderr_of(&out),
        "Server error (500). Retrying in 1s...\n",
        "table mode wording changed"
    );
}

#[tokio::test]
async fn more_results_note_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/9002/task"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tasks": [{"id": "9003", "name": "A"}],
            "last_page": false,
        })))
        .mount(&server)
        .await;

    let args = ["task", "list", "--list", "9002", "--page", "2"];
    for (lines, stdout) in run_json_modes(dir.path(), &server, &args, 0) {
        assert!(stdout.contains("9003"), "{stdout}");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["note"], json!("more_results"));
        assert_eq!(lines[0]["next"], json!("--page 3"));
        assert_eq!(
            lines[0]["message"],
            json!("more results exist; next page: --page 3 (or --all)")
        );
    }

    let out = clickup(dir.path(), &server)
        .args(args)
        .args(["-q"])
        .output()
        .unwrap();
    assert_eq!(
        stderr_of(&out),
        "note: more results exist; next page: --page 3 (or --all)\n"
    );
}

/// An endless page-style endpoint: every page has one new task.
struct EndlessPages;

impl Respond for EndlessPages {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let page = req
            .url
            .query_pairs()
            .find(|(k, _)| k == "page")
            .map(|(_, v)| v.to_string())
            .unwrap_or_default();
        ResponseTemplate::new(200).set_body_json(json!({
            "tasks": [{"id": format!("9{page}"), "name": "x"}],
            "last_page": false,
        }))
    }
}

#[tokio::test]
async fn page_cap_warning_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/9002/task"))
        .respond_with(EndlessPages)
        .mount(&server)
        .await;

    let args = ["task", "list", "--list", "9002", "--all", "-q"];
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["warning"], json!("page_cap"));
        assert_eq!(lines[0]["pages"], json!(100));
        assert!(
            lines[0]["next"].as_str().unwrap().ends_with(" --all"),
            "{lines:?}"
        );
    }

    let out = clickup(dir.path(), &server).args(args).output().unwrap();
    assert!(
        stderr_of(&out).starts_with("warning: stopped after 100 pages (the --all cap)"),
        "{}",
        stderr_of(&out)
    );
}

/// A config warning is printed as text, unchanged: an invalid output mode
/// from the environment or config falls back to table, so it is never
/// emitted under a JSON mode.
#[tokio::test]
async fn config_output_warning_stays_text_in_table_mode() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "9001", "name": "T"})))
        .mount(&server)
        .await;
    std::fs::write(
        dir.path().join("config.toml"),
        "[defaults]\noutput = \"yaml\"\n",
    )
    .unwrap();

    let out = clickup(dir.path(), &server)
        .args(["task", "get", "9001"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stderr = stderr_of(&out);
    assert!(
        stderr
            .starts_with("warning: ignoring unknown output mode 'yaml' from [defaults] output in "),
        "{stderr}"
    );

    // An explicit --output json skips the config value, so no warning.
    let out = clickup(dir.path(), &server)
        .args(["--output", "json", "task", "get", "9001"])
        .output()
        .unwrap();
    assert_eq!(stderr_of(&out), "");
}

#[tokio::test]
async fn mention_lookup_warning_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .respond_with(
            ResponseTemplate::new(403).set_body_json(json!({"err": "Team not authorized"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/task/9001/comment"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "9004"})))
        .mount(&server)
        .await;

    let args = [
        "comment",
        "create",
        "--task",
        "9001",
        "--text",
        "hi @Ada Lovelace",
    ];
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["warning"], json!("mention_lookup_failed"));
        assert!(lines[0]["message"].as_str().is_some_and(|m| !m.is_empty()));
    }

    let out = clickup(dir.path(), &server).args(args).output().unwrap();
    assert!(
        stderr_of(&out).starts_with("Warning: "),
        "{}",
        stderr_of(&out)
    );
}

#[tokio::test]
async fn dry_run_summary_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;

    let args = [
        "--dry-run",
        "folder",
        "create",
        "--space",
        "9001",
        "--name",
        "F",
    ];
    for (lines, stdout) in run_json_modes(dir.path(), &server, &args, 0) {
        // The plan line stays on stdout.
        let plan: Value = serde_json::from_str(stdout.trim()).unwrap();
        assert_eq!(plan["method"], json!("POST"));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["note"], json!("dry_run"));
        assert_eq!(lines[0]["writes"], json!(1));
    }
    assert!(server.received_requests().await.unwrap().is_empty());

    let out = clickup(dir.path(), &server).args(args).output().unwrap();
    assert_eq!(
        stderr_of(&out),
        "Dry run: 1 write request(s) printed above were not sent (reads still ran).\n"
    );
}

#[test]
fn json_error_without_notes_is_one_line() {
    // A usage-level error before any request: the whole of stderr is the
    // error object, on one line.
    let dir = TempDir::new().unwrap();
    let out = common::clickup_in(dir.path())
        .env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("CLICKUP_TOKEN", "pk_test_195")
        .env("CLICKUP_API_URL", "http://127.0.0.1:9")
        .args([
            "--output",
            "json-compact",
            "task",
            "list",
            "--list",
            "9002",
            "--cursor",
            "x",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["error"], json!(true));
    assert_eq!(lines[0]["exit_code"], json!(1));
}

// ── Round 2: every converted diagnostic has a JSON-mode test ────────────────

/// The `note`/`warning` codes of the diagnostic lines (every line but an
/// error object), in order. No diagnostic may carry an `error` key, and an
/// error object may only be the last line.
fn codes(lines: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if l.get("error").is_some() {
            assert_eq!(l["error"], json!(true), "{l}");
            assert_eq!(i, lines.len() - 1, "error object is not last: {lines:?}");
            continue;
        }
        let code = l
            .get("note")
            .or_else(|| l.get("warning"))
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("diagnostic without note/warning: {l}"));
        assert!(l["message"].is_string(), "{l}");
        out.push(code.to_string());
    }
    out
}

/// The diagnostic with `code`; panics when absent.
fn find<'a>(lines: &'a [Value], code: &str) -> &'a Value {
    lines
        .iter()
        .find(|l| l.get("note").or_else(|| l.get("warning")) == Some(&json!(code)))
        .unwrap_or_else(|| panic!("no {code} diagnostic in {lines:?}"))
}

#[tokio::test]
async fn transport_retry_is_json() {
    // A dead local port: every GET fails to connect and is retried 3 times
    // (1 + 2 + 4 s), so one JSON mode only.
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .env("CLICKUP_API_URL", "http://127.0.0.1:9")
        .args(["--output", "json-compact", "task", "get", "9001"])
        .output()
        .unwrap();
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        ["transport_retry", "transport_retry", "transport_retry"],
        "{lines:?}"
    );
    assert_eq!(lines[0]["reason"], json!("could not connect"));
    assert_eq!(lines[0]["retry_after_secs"], json!(1));
    assert_eq!(lines[2]["retry_after_secs"], json!(4));
    assert_eq!(lines.last().unwrap()["error"], json!(true));
}

/// Every page holds the same task, with `last_page: false`.
struct SamePage;

impl Respond for SamePage {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "tasks": [{"id": "9003", "name": "x"}],
            "last_page": false,
        }))
    }
}

#[tokio::test]
async fn repeated_page_warning_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/9002/task"))
        .respond_with(SamePage)
        .mount(&server)
        .await;
    let args = ["task", "list", "--list", "9002", "--all", "-q"];
    for (lines, stdout) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(stdout, "9003\n");
        assert_eq!(codes(&lines), ["repeated_page"], "{lines:?}");
        assert!(
            lines[0]["repeated"]
                .as_str()
                .is_some_and(|r| r.starts_with("pages ")),
            "{lines:?}"
        );
    }
}

#[tokio::test]
async fn cursor_more_results_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/9001/docs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "docs": [{"id": "9010", "name": "D"}],
            "next_cursor": "c 2",
        })))
        .mount(&server)
        .await;
    for (lines, _) in run_json_modes(dir.path(), &server, &["doc", "list", "-q"], 0) {
        assert_eq!(codes(&lines), ["more_results"], "{lines:?}");
        assert_eq!(lines[0]["next"], json!("--cursor 'c 2'"));
    }
}

#[tokio::test]
async fn start_id_more_results_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let comments: Vec<Value> = (0..25)
        .map(|i| json!({"id": format!("{}", 9100 + i), "comment_text": "c", "date": format!("{}", 1_700_000_000_000i64 - i)}))
        .collect();
    Mock::given(method("GET"))
        .and(path("/v2/task/9001/comment"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "comments": comments })))
        .mount(&server)
        .await;
    let args = ["comment", "list", "--task", "9001", "-q"];
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(codes(&lines), ["more_results"], "{lines:?}");
        let next = lines[0]["next"].as_str().unwrap();
        assert!(
            next.starts_with("--start ") && next.ends_with(" --start-id 9124"),
            "{next}"
        );
    }
}

const AUDIT: &str = "/v3/workspaces/9001/auditlogs";

fn audit_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut v = vec![
        "audit-log",
        "query",
        "--applicability",
        "user-activity",
        "-q",
    ];
    v.extend_from_slice(extra);
    v
}

#[tokio::test]
async fn audit_log_notes_are_json() {
    // Rows with an event time: a full single page notes the next timestamp.
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(AUDIT))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id": "9201", "eventTime": 1_700_000_002_000i64},
            {"id": "9202", "eventTime": 1_700_000_001_000i64},
        ]})))
        .mount(&server)
        .await;
    for (lines, _) in run_json_modes(dir.path(), &server, &audit_args(&["--page-rows", "2"]), 0) {
        assert_eq!(codes(&lines), ["more_results"], "{lines:?}");
        assert_eq!(lines[0]["next"], json!("--page-timestamp 1700000001000"));
    }

    // Rows without an event time: no boundary.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(AUDIT))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id": "9201"}, {"id": "9202"},
        ]})))
        .mount(&server)
        .await;
    for (lines, _) in run_json_modes(dir.path(), &server, &audit_args(&["--page-rows", "2"]), 0) {
        assert_eq!(codes(&lines), ["more_results"], "{lines:?}");
        assert_eq!(lines[0]["next"], Value::Null);
    }
    let args = audit_args(&["--page-rows", "2", "--all"]);
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(codes(&lines), ["no_page_boundary"], "{lines:?}");
    }

    // A full page all at the given timestamp: crowded.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(AUDIT))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [
            {"id": "9201", "eventTime": 1_700_000_000_000i64},
            {"id": "9202", "eventTime": 1_700_000_000_000i64},
        ]})))
        .mount(&server)
        .await;
    let args = audit_args(&["--page-rows", "2", "--page-timestamp", "1700000000000"]);
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(codes(&lines), ["crowded_timestamp"], "{lines:?}");
        assert_eq!(lines[0]["timestamp"], json!(1_700_000_000_000i64));
    }
}

#[tokio::test]
async fn auth_logout_notes_are_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let config = dir.path().join("config.toml");

    std::fs::write(&config, "[auth]\ntoken = \"pk_test_195\"\n").unwrap();
    let out = clickup(dir.path(), &server)
        .args(["--output", "json", "auth", "logout"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        ["credentials_removed", "logged_out"],
        "{lines:?}"
    );
    assert_eq!(lines[0]["path"], json!(config.display().to_string()));

    let out = clickup(dir.path(), &server)
        .args(["--output", "json-compact", "auth", "logout"])
        .output()
        .unwrap();
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(codes(&lines), ["no_stored_credentials"], "{lines:?}");

    // A malformed config: a logout_failed warning, then the JSON error.
    std::fs::write(&config, "[auth\ntoken = ").unwrap();
    for mode in JSON_MODES {
        let out = clickup(dir.path(), &server)
            .args(["--output", mode, "auth", "logout"])
            .output()
            .unwrap();
        assert_ne!(out.status.code(), Some(0));
        let lines = stderr_lines(&stderr_of(&out));
        assert_eq!(codes(&lines), ["logout_failed"], "{lines:?}");
        let w = &lines[0];
        assert!(w.get("error").is_none(), "{w}");
        let detail = w["detail"].as_str().expect("detail");
        assert_eq!(w["message"], json!(detail), "{w}");
        assert!(!detail.starts_with("error: "), "{w}");
        assert!(!detail.contains("hint:"), "{w}");
        assert!(w["hint"].as_str().is_some_and(|h| !h.is_empty()), "{w}");
        assert_eq!(w["path"], json!(config.display().to_string()));
        assert_eq!(lines.last().unwrap()["error"], json!(true));
    }

    // Table mode keeps the text lines.
    let out = clickup(dir.path(), &server)
        .args(["auth", "logout"])
        .output()
        .unwrap();
    let stderr = stderr_of(&out);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(stderr.contains("\n  hint: "), "{stderr}");
}

#[tokio::test]
async fn agent_config_notes_are_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;

    let out = clickup(dir.path(), &server)
        .args(["--output", "json", "agent-config", "inject", "AGENTS.md"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(codes(&lines), ["reference_injected"], "{lines:?}");
    assert_eq!(lines[0]["path"], json!("AGENTS.md"));

    let out = clickup(dir.path(), &server)
        .args(["--output", "json-compact", "agent-config", "init", "--mcp"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        [
            "mcp_config_created",
            "mcp_tools",
            "project_config_created",
            "gitignore_hint"
        ],
        "{lines:?}"
    );

    let out = clickup(dir.path(), &server)
        .args(["--output", "json", "agent-config", "init", "--mcp"])
        .output()
        .unwrap();
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        ["mcp_config_updated", "mcp_tools", "project_config_exists"],
        "{lines:?}"
    );
}

#[tokio::test]
async fn field_swap_note_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let uuid = "a0000000-0000-4000-8000-000000009001";
    let args = ["--dry-run", "field", "set", uuid, "--value", "5", "9001"];
    // field set FIELD TASK with a task-like FIELD and a UUID TASK: swapped.
    let args_swapped = ["--dry-run", "field", "set", "9001", "--value", "5", uuid];
    for (lines, stdout) in run_json_modes(dir.path(), &server, &args_swapped, 0) {
        assert!(
            stdout.contains(&format!("/v2/task/9001/field/{uuid}")),
            "{stdout}"
        );
        assert_eq!(codes(&lines), ["arguments_swapped", "dry_run"], "{lines:?}");
        assert_eq!(lines[0]["field_id"], json!(uuid));
        assert_eq!(lines[0]["task_id"], json!("9001"));
    }
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(codes(&lines), ["dry_run"], "{lines:?}");
    }
}

#[tokio::test]
async fn space_create_private_dry_run_note_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let args = ["--dry-run", "space", "create", "--name", "S", "--private"];
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(codes(&lines), ["dry_run_followup", "dry_run"], "{lines:?}");
        assert_eq!(lines[0]["method"], json!("PUT"));
    }
}

#[tokio::test]
async fn unresolved_invite_note_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/team/9001/user"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"team": {"members": [
                {"user": {"id": 9301, "email": "a@example.test", "role": 3}},
                {"user": {"id": 9302, "email": "b@example.test", "role": 3}},
            ]}})),
        )
        .mount(&server)
        .await;
    let args = ["-q", "user", "invite", "--email", "c@example.test"];
    for (lines, stdout) in run_json_modes(dir.path(), &server, &args, 0) {
        assert!(stdout.is_empty(), "{stdout}");
        assert_eq!(codes(&lines), ["unresolved_result"], "{lines:?}");
    }
}

#[tokio::test]
async fn embed_failure_hint_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/9001/attachment"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": "9401", "url": "https://example.test/i.png"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/v3/workspaces/9001/docs/9010/pages/9011"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({"err": "bad"})))
        .mount(&server)
        .await;
    let img = dir.path().join("i.png");
    std::fs::write(&img, b"\x89PNG").unwrap();
    let img = img.display().to_string();
    let args = [
        "doc",
        "embed-image",
        "9010",
        "9011",
        &img,
        "--via-task",
        "9001",
    ];
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 1) {
        assert_eq!(codes(&lines), ["embed_failed"], "{lines:?}");
        assert_eq!(lines[0]["url"], json!("https://example.test/i.png"));
        assert_eq!(lines.last().unwrap()["error"], json!(true));
    }
}

#[tokio::test]
async fn oauth_token_base_url_warning_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "fake_tok"})))
        .mount(&server)
        .await;
    let args = [
        "auth",
        "oauth-token",
        "--client-id",
        "id9001",
        "--client-secret",
        "secret9001",
        "--code",
        "code9001",
    ];
    for (lines, _) in run_json_modes(dir.path(), &server, &args, 0) {
        assert_eq!(codes(&lines), ["non_default_api_url"], "{lines:?}");
        assert!(lines[0]["origin"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1"));
    }
}

async fn mock_identity(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"user": {"id": 9501, "username": "fixture", "email": "f@example.test"}}),
        ))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"teams": [{"id": "9001", "name": "Fixture"}]})),
        )
        .mount(server)
        .await;
}

#[tokio::test]
async fn setup_token_notes_are_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    let config = dir.path().join("config.toml");

    // A malformed config is backed up and replaced.
    std::fs::write(&config, "[auth\n").unwrap();
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_WORKSPACE")
        .args(["--output", "json", "setup", "--token", "pk_test_195"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        [
            "authenticated",
            "workspace_selected",
            "config_replaced",
            "config_saved"
        ],
        "{lines:?}"
    );
    assert_eq!(lines[0]["username"], json!("fixture"));
    assert_eq!(lines[1]["workspace_id"], json!("9001"));
    assert_eq!(lines[1]["reason"], json!("only_workspace"));
    assert_eq!(lines[1]["message"].as_str().unwrap().lines().count(), 2);
    assert_eq!(lines[3]["path"], json!(config.display().to_string()));

    // A valid config: nothing to replace.
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_WORKSPACE")
        .args([
            "--output",
            "json-compact",
            "setup",
            "--token",
            "pk_test_195",
        ])
        .output()
        .unwrap();
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        ["authenticated", "workspace_selected", "config_saved"],
        "{lines:?}"
    );
    assert_eq!(lines[1]["reason"], json!("only_workspace"));
}

#[tokio::test]
async fn setup_project_override_note_is_json() {
    // No CLICKUP_CONFIG, so the project .clickup.toml in the working
    // directory is found; the global config lands under the temp HOME.
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[auth]\ntoken = \"pk_project_195\"\n\n[defaults]\nworkspace_id = \"9002\"\n",
    )
    .unwrap();
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_CONFIG")
        .env_remove("CLICKUP_WORKSPACE")
        .args(["--output", "json", "setup", "--token", "pk_test_195"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    let c = codes(&lines);
    assert_eq!(
        &c[c.len() - 2..],
        ["project_override", "project_override"],
        "{lines:?}"
    );
    let n = lines.len();
    assert_eq!(lines[n - 2]["setting"], json!("token"));
    assert_eq!(lines[n - 1]["setting"], json!("workspace_id"));
    assert_eq!(lines[n - 1]["workspace_id"], json!("9002"));

    // A project file that cannot be parsed: a warning naming it.
    std::fs::write(dir.path().join(".clickup.toml"), "[auth\n").unwrap();
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_CONFIG")
        .env_remove("CLICKUP_WORKSPACE")
        .args([
            "--output",
            "json-compact",
            "setup",
            "--token",
            "pk_test_195",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines).last().map(String::as_str),
        Some("project_config_unreadable"),
        "{lines:?}"
    );
}

#[tokio::test]
async fn agent_config_wrapper_entry_note_is_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    std::fs::write(
        dir.path().join(".mcp.json"),
        r#"{"mcpServers": {"clickup-cli": {"command": "docker", "args": ["run", "x"]}}}"#,
    )
    .unwrap();
    let out = clickup(dir.path(), &server)
        .args(["--output", "json", "agent-config", "init", "--mcp"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines)[..2],
        ["mcp_config_unchanged", "mcp_tools"],
        "{lines:?}"
    );
}

#[tokio::test]
async fn auth_login_notes_are_json() {
    use std::io::BufRead;
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    Mock::given(method("POST"))
        .and(path("/v2/oauth/token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"access_token": "oauth_tok_195"})),
        )
        .mount(&server)
        .await;

    // A saved default workspace that is still authorized is kept.
    std::fs::write(
        dir.path().join("config.toml"),
        "[defaults]\nworkspace_id = \"9001\"\n",
    )
    .unwrap();
    let mut cmd = common::std_command_in("clickup-cli", dir.path());
    cmd.env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_OAUTH_CLIENT_SECRET", "secret9001");
    cmd.args(["--output", "json", "auth", "login", "--no-browser"])
        .args(["--redirect-port", "0", "--login-timeout", "20"])
        .args(["--client-id", "id9001"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut all = String::new();
        for line in std::io::BufReader::new(stderr).lines() {
            let line = line.unwrap();
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if v["note"] == json!("authorize_url") {
                    let _ = tx.send(v["url"].as_str().unwrap_or_default().to_string());
                }
            }
            all.push_str(&line);
            all.push('\n');
        }
        all
    });
    let url = match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(url) => url,
        Err(_) => {
            let _ = child.kill();
            panic!("no authorize_url note: {}", reader.join().unwrap());
        }
    };
    let url = url::Url::parse(&url).unwrap();
    let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    let callback = format!(
        "{}?code=code9001&state={}",
        pairs["redirect_uri"], pairs["state"]
    );
    let response = reqwest::get(callback).await.unwrap();
    assert_eq!(response.status(), 200);
    let status = tokio::task::spawn_blocking(move || child.wait().unwrap())
        .await
        .unwrap();
    let stderr = reader.join().unwrap();
    assert!(status.success(), "{stderr}");
    let lines = stderr_lines(&stderr);
    let c = codes(&lines);
    assert_eq!(
        &c[..2],
        ["authorize_url", "waiting_for_callback"],
        "{lines:?}"
    );
    assert!(c.contains(&"non_default_api_url".to_string()), "{c:?}");
    assert!(c.contains(&"authenticated".to_string()), "{c:?}");
    assert!(c.contains(&"oauth_saved".to_string()), "{c:?}");
    assert!(c.contains(&"override_hint".to_string()), "{c:?}");
    let waiting = find(&lines, "waiting_for_callback");
    assert_eq!(waiting["timeout_secs"], json!(20));
    assert_eq!(find(&lines, "oauth_saved")["storage"], json!("file"));
    let selected = find(&lines, "workspace_selected");
    assert_eq!(selected["reason"], json!("configured_default"));
    assert_eq!(selected["workspace_id"], json!("9001"));
}

#[test]
fn usage_errors_are_one_json_line() {
    let dir = TempDir::new().unwrap();
    let base = |cmd: &mut Command| {
        cmd.env("CLICKUP_CONFIG", dir.path().join("config.toml"))
            .env("CLICKUP_TOKEN", "pk_test_195")
            .env("CLICKUP_API_URL", "http://127.0.0.1:9");
    };
    let mut cmd = common::clickup_in(dir.path());
    base(&mut cmd);
    let out = cmd
        .args(["--output", "json", "task", "get", "--bogus"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["error"], json!(true));
    assert_eq!(lines[0]["exit_code"], json!(1));
    // The message is clap's first line only; tip, usage and help are the hint.
    assert_eq!(
        lines[0]["message"],
        json!("unexpected argument '--bogus' found")
    );
    let hint = lines[0]["hint"].as_str().unwrap();
    // clap names the binary as invoked (`clickup-cli.exe` on Windows).
    assert!(hint.contains("Usage: clickup-cli"), "{hint}");
    assert!(hint.contains(" task get"), "{hint}");
    assert!(hint.contains("--help"), "{hint}");

    let mut cmd = common::clickup_in(dir.path());
    base(&mut cmd);
    let out = cmd.args(["--output", "json", "task"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(lines.len(), 1, "{lines:?}");
    let message = lines[0]["message"].as_str().unwrap();
    assert!(message.contains("requires a subcommand"), "{message}");
    assert!(!message.contains('\n'), "{message}");
    assert!(!message.starts_with("error: "), "{message}");
    assert!(
        lines[0]["hint"].as_str().unwrap().contains("Usage:"),
        "{lines:?}"
    );

    let mut cmd = common::clickup_in(dir.path());
    base(&mut cmd);
    let out = cmd
        .env("CLICKUP_OUTPUT", "json-compact")
        .args(["task", "create", "--name", "x"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(lines.len(), 1, "{lines:?}");
    // The first paragraph, with its indented argument list, is the message
    // (newlines escaped inside the one JSON line); usage and help are the hint.
    assert_eq!(
        lines[0]["message"],
        json!("the following required arguments were not provided:\n  --list <LIST>")
    );
    let hint = lines[0]["hint"].as_str().unwrap();
    // clap names the binary as invoked (`clickup-cli.exe` on Windows).
    assert!(hint.starts_with("Usage: clickup-cli"), "{hint}");
    assert!(hint.contains(" task create"), "{hint}");
    assert!(!hint.contains("required arguments"), "{hint}");
    assert_eq!(stderr_of(&out).lines().count(), 1);

    // --output=MODE spelling, and an invalid --output under CLICKUP_OUTPUT.
    let mut cmd = common::clickup_in(dir.path());
    base(&mut cmd);
    let out = cmd
        .args(["--output=json", "task", "bogus"])
        .output()
        .unwrap();
    assert_eq!(stderr_lines(&stderr_of(&out)).len(), 1);
    let mut cmd = common::clickup_in(dir.path());
    base(&mut cmd);
    let out = cmd
        .env("CLICKUP_OUTPUT", "json")
        .args(["--output", "jsn", "task", "get", "9001"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0]["message"].as_str().unwrap().contains("jsn"));

    // Text mode and --help/--version are unchanged.
    let mut cmd = common::clickup_in(dir.path());
    base(&mut cmd);
    let out = cmd.args(["task", "get", "--bogus"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).starts_with("error: "),
        "{}",
        stderr_of(&out)
    );
    let mut cmd = common::clickup_in(dir.path());
    base(&mut cmd);
    let out = cmd
        .args(["--output", "json", "--version"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout_of(&out).starts_with("clickup-cli "));
    assert!(stderr_of(&out).is_empty());
}

#[tokio::test]
async fn mcp_serve_keeps_text_stderr_under_json_output() {
    use std::io::{BufRead, Write};
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/9001"))
        .respond_with(FailOnce {
            then: ResponseTemplate::new(200).set_body_json(json!({"id": "9001", "name": "T"})),
            sent: Default::default(),
        })
        .mount(&server)
        .await;
    let mut cmd = common::std_command_in("clickup-cli", dir.path());
    cmd.env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_195")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env("CLICKUP_OUTPUT", "json")
        .args(["mcp", "serve"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "clickup_task_get", "arguments": {"task_id": "9001"}}}),
    ];
    let reader = tokio::task::spawn_blocking(move || {
        let mut lines = std::io::BufReader::new(stdout).lines();
        let mut got = Vec::new();
        while got.len() < 2 {
            match lines.next() {
                Some(Ok(l)) => got.push(l),
                _ => break,
            }
        }
        got
    });
    for r in &requests {
        writeln!(stdin, "{r}").unwrap();
    }
    stdin.flush().unwrap();
    let got = reader.await.unwrap();
    drop(stdin);
    let out = tokio::task::spawn_blocking(move || child.wait_with_output().unwrap())
        .await
        .unwrap();
    // Stdout is only the protocol.
    assert_eq!(got.len(), 2, "{got:?}");
    for l in &got {
        let v: Value = serde_json::from_str(l).unwrap();
        assert_eq!(v["jsonrpc"], json!("2.0"));
    }
    let stderr = stderr_of(&out);
    // The 5xx retry note is the plain-text line, not a JSON object.
    assert!(
        stderr.contains("Server error (500). Retrying in 1s...\n"),
        "{stderr}"
    );
    assert!(!stderr.contains("server_error_retry"), "{stderr}");
}

#[test]
fn diagnostic_fields_cannot_shadow_reserved_keys() {
    use clickup_cli::output::diagnostic_json;
    let ok = diagnostic_json("note", "x", "note: hello", json!({"next": "--page 2"}));
    let v: Value = serde_json::from_str(&ok).unwrap();
    assert_eq!(
        v,
        json!({"note": "x", "message": "hello", "next": "--page 2"})
    );
    for key in ["note", "warning", "message", "error"] {
        let fields = json!({ key: "spoof", "keep": 1 });
        let r =
            std::panic::catch_unwind(|| diagnostic_json("warning", "w", "text", fields.clone()));
        if cfg!(debug_assertions) {
            assert!(r.is_err(), "{key} accepted");
        } else {
            let v: Value = serde_json::from_str(&r.unwrap()).unwrap();
            assert_eq!(v["warning"], json!("w"));
            assert_eq!(v["message"], json!("text"));
            assert!(v.get("error").is_none());
            assert_eq!(v["keep"], json!(1));
        }
    }
}

/// Two workspaces for the picker.
async fn mock_two_workspaces(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"user": {"id": 9501, "username": "fixture"}})),
        )
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"teams": [
            {"id": "9001", "name": "First"},
            {"id": "9002", "name": "Second"},
        ]})))
        .mount(server)
        .await;
}

const NO_WORKSPACE: &str =
    "No workspace selected: stdin is closed. Pass --workspace ID or set CLICKUP_WORKSPACE";

#[tokio::test]
async fn workspace_picker_without_terminal_lists_choices_then_errors() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_two_workspaces(&server).await;

    for mode in JSON_MODES {
        let out = clickup(dir.path(), &server)
            .env_remove("CLICKUP_WORKSPACE")
            .args(["--output", mode, "setup", "--token", "pk_test_195"])
            .write_stdin("")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let lines = stderr_lines(&stderr_of(&out));
        assert_eq!(
            codes(&lines),
            ["authenticated", "workspace_choices"],
            "{lines:?}"
        );
        assert_eq!(
            lines[1]["workspaces"],
            json!([{"id": "9001", "name": "First"}, {"id": "9002", "name": "Second"}])
        );
        let error = lines.last().unwrap();
        assert_eq!(error["error"], json!(true));
        assert_eq!(error["message"], json!(NO_WORKSPACE));
    }
    assert!(!dir.path().join("config.toml").exists());

    // Table mode: the list as before, no prompt, the error on its own line.
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_WORKSPACE")
        .args(["setup", "--token", "pk_test_195"])
        .write_stdin("")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains(
            "\nFetching workspaces...\n  [1] First (ID: 9001)\n  [2] Second (ID: 9002)\n"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("Select workspace"), "{stderr}");
    assert!(
        stderr.contains(&format!("\nError: {NO_WORKSPACE}\n")),
        "{stderr}"
    );
}

#[tokio::test]
async fn setup_without_token_on_closed_stdin_prints_no_prompt() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for mode in JSON_MODES {
        let out = clickup(dir.path(), &server)
            .env_remove("CLICKUP_TOKEN")
            .args(["--output", mode, "setup"])
            .write_stdin("")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let lines = stderr_lines(&stderr_of(&out));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["error"], json!(true));
        assert_eq!(lines[0]["message"], json!("No token provided"));
    }
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_TOKEN")
        .args(["setup"])
        .write_stdin("")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = stderr_of(&out);
    assert!(stderr.starts_with("Error: No token provided\n"), "{stderr}");
    assert!(!stderr.contains("API Token"), "{stderr}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn piped_workspace_choice_is_still_read_without_a_prompt() {
    let server = MockServer::start().await;
    mock_two_workspaces(&server).await;

    // JSON mode: the choices note, then the saved config; no prompt.
    let dir = TempDir::new().unwrap();
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_WORKSPACE")
        .args(["--output", "json", "setup", "--token", "pk_test_195"])
        .write_stdin("2\n")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        ["authenticated", "workspace_choices", "config_saved"],
        "{lines:?}"
    );
    let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    assert!(saved.contains("workspace_id = \"9002\""), "{saved}");

    // Table mode: the list, no prompt, then the saved line.
    let dir = TempDir::new().unwrap();
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_WORKSPACE")
        .args(["setup", "--token", "pk_test_195"])
        .write_stdin("2\n")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("  [2] Second (ID: 9002)\nConfig saved to "),
        "{stderr}"
    );
    assert!(!stderr.contains("Select workspace"), "{stderr}");
    let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    assert!(saved.contains("workspace_id = \"9002\""), "{saved}");

    // An out-of-range number: the error on its own line, nothing saved.
    let dir = TempDir::new().unwrap();
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_WORKSPACE")
        .args(["--output", "json", "setup", "--token", "pk_test_195"])
        .write_stdin("9\n")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let lines = stderr_lines(&stderr_of(&out));
    assert_eq!(
        codes(&lines),
        ["authenticated", "workspace_choices"],
        "{lines:?}"
    );
    assert_eq!(
        lines.last().unwrap()["message"],
        json!("Selection must be between 1 and 2")
    );
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_WORKSPACE")
        .args(["setup", "--token", "pk_test_195"])
        .write_stdin("9\n")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr_of(&out).contains("\nError: Selection must be between 1 and 2\n"),
        "{}",
        stderr_of(&out)
    );
    assert!(!dir.path().join("config.toml").exists());
}
