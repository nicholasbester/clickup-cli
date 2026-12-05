//! #195: under `--output json` / `json-compact` every stderr line is JSON.
//! Retry, pagination and other notes are one-line `{"note": ...}` /
//! `{"warning": ...}` objects, and a JSON error comes last. Table mode keeps
//! its plain-text wording, with "1 second" in the singular.
//!
//! Every command runs against a local mock with HOME / XDG_CONFIG_HOME /
//! APPDATA / CLICKUP_CONFIG inside a temp dir, a fake token and fake IDs.
//! The real ClickUp API is never called.

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const JSON_MODES: [&str; 2] = ["json", "json-compact"];

/// A command isolated from the developer's real config and env.
fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("APPDATA", dir.join("xdg"))
        .env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_195")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_OAUTH_TOKEN")
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_OUTPUT")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .env_remove("CLICKUP_MCP_DRY_RUN")
        .env_remove("CLICKUP_MCP_READ_ONLY")
        .env_remove("CLICKUP_MCP_PROFILE");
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
    let out = Command::cargo_bin("clickup-cli")
        .unwrap()
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("xdg"))
        .env("APPDATA", dir.path().join("xdg"))
        .env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("CLICKUP_TOKEN", "pk_test_195")
        .env("CLICKUP_API_URL", "http://127.0.0.1:9")
        .env_remove("CLICKUP_OUTPUT")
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
