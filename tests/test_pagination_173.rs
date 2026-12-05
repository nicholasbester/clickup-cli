//! Issue #173: pagination must never hide truncation. The 100-page `--all`
//! cap, a discarded `next_cursor`, MCP `limit` truncation and `--limit` /
//! `--page` / `--cursor` on non-paginated lists all used to be silent.

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// A command isolated from the developer's real config and env.
fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_173")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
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
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

async fn requests(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

/// An endless page-style endpoint: every page has one new task and
/// `last_page: false`.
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
            "tasks": [{"id": format!("t{page}"), "name": "x"}],
            "last_page": false,
        }))
    }
}

/// An endless cursor-style endpoint: every page has one new doc and a fresh
/// `next_cursor`.
struct EndlessCursor;

impl Respond for EndlessCursor {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let n: u64 = req
            .url
            .query_pairs()
            .find(|(k, _)| k == "cursor")
            .and_then(|(_, v)| v.strip_prefix('c').and_then(|n| n.parse().ok()))
            .unwrap_or(0);
        ResponseTemplate::new(200).set_body_json(json!({
            "docs": [{"id": format!("d{n}"), "name": "x"}],
            "next_cursor": format!("c{}", n + 1),
        }))
    }
}

// ── The 100-page cap is reported ─────────────────────────────────────────────

#[tokio::test]
async fn all_page_cap_warns_on_stderr_with_resume_flag() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/task"))
        .respond_with(EndlessPages)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["task", "search", "--all", "--output", "json"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 100);
    // stdout keeps its shape: a bare JSON array of 100 tasks.
    let items: Vec<Value> = serde_json::from_str(&stdout_of(&out)).unwrap();
    assert_eq!(items.len(), 100);
    let err = stderr_of(&out);
    assert!(err.contains("stopped after 100 pages"), "stderr: {err}");
    assert!(err.contains("--page 100 --all"), "stderr: {err}");
}

#[tokio::test]
async fn all_cursor_cap_warns_with_next_cursor() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/9001/docs"))
        .respond_with(EndlessCursor)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["doc", "list", "--all", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 100);
    assert_eq!(stdout_of(&out).lines().count(), 100);
    let err = stderr_of(&out);
    assert!(err.contains("stopped after 100 pages"), "stderr: {err}");
    assert!(err.contains("--cursor c100 --all"), "stderr: {err}");
}

#[tokio::test]
async fn all_with_limit_reached_before_cap_is_quiet() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/task"))
        .respond_with(EndlessPages)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["task", "search", "--all", "--limit", "3", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 3);
    assert_eq!(stdout_of(&out), "t0\nt1\nt2\n");
    assert_eq!(stderr_of(&out), "");
}

// ── next_cursor / next page is surfaced ──────────────────────────────────────

#[tokio::test]
async fn single_cursor_page_reports_next_cursor_on_stderr() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/9001/docs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "docs": [{"id": "d1", "name": "Doc"}],
            "next_cursor": "abc=",
        })))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["doc", "list", "--output", "json"])
        .assert()
        .success()
        .get_output()
        .clone();
    // stdout stays a bare array, so existing parsers keep working.
    let items: Vec<Value> = serde_json::from_str(&stdout_of(&out)).unwrap();
    assert_eq!(items.len(), 1);
    let err = stderr_of(&out);
    assert!(
        err.contains("next page: --cursor abc= (or --all)"),
        "stderr: {err}"
    );
}

#[tokio::test]
async fn exhausted_cursor_prints_no_note() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/9001/docs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "docs": [{"id": "d1", "name": "Doc"}],
            "next_cursor": "",
        })))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["doc", "list", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out), "d1\n");
    assert_eq!(stderr_of(&out), "");
}

#[tokio::test]
async fn single_page_reports_next_page_on_stderr() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/55/task"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tasks": [{"id": "t1", "name": "A"}],
            "last_page": false,
        })))
        .expect(1)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["task", "list", "--list", "55", "--page", "2", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out), "t1\n");
    let err = stderr_of(&out);
    assert!(
        err.contains("next page: --page 3 (or --all)"),
        "stderr: {err}"
    );
}

// ── Repeat-page safety net ───────────────────────────────────────────────────

#[tokio::test]
async fn all_stops_when_a_page_repeats_earlier_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // Task templates carry no `last_page`; a server that ignores `page=`
    // used to loop to the cap.
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/taskTemplate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "templates": [{"id": "tpl1", "name": "A"}, {"id": "tpl2", "name": "B"}],
        })))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["template", "list", "--all", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 2);
    assert_eq!(stdout_of(&out), "tpl1\ntpl2\n");
    let err = stderr_of(&out);
    assert!(
        err.contains("page 2 repeated earlier results"),
        "stderr: {err}"
    );
}

// ── --limit / --page / --cursor on non-paginated lists ───────────────────────

#[tokio::test]
async fn limit_applies_to_non_paginated_lists() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/5/member"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "members": [{"id": 1, "username": "a"}, {"id": 2, "username": "b"}],
        })))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args([
            "member", "list", "--list", "5", "--limit", "1", "--output", "json",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let items: Vec<Value> = serde_json::from_str(&stdout_of(&out)).unwrap();
    assert_eq!(items.len(), 1);

    for mode in ["csv", "tsv"] {
        let out = clickup(dir.path(), &server)
            .args([
                "member",
                "list",
                "--list",
                "5",
                "--limit",
                "1",
                "--no-header",
            ])
            .args(["--output", mode])
            .assert()
            .success()
            .get_output()
            .clone();
        assert_eq!(stdout_of(&out).lines().count(), 1, "{mode}");
    }
}

#[tokio::test]
async fn limit_does_not_hide_a_single_resource() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/space/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "7", "name": "S"})))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["space", "get", "7", "--limit", "0", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out), "7\n");
}

#[tokio::test]
async fn page_and_cursor_rejected_where_they_do_not_apply() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;

    let out = clickup(dir.path(), &server)
        .args(["member", "list", "--list", "5", "--page", "2"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert!(
        stderr_of(&out).contains("--page does not apply to this command"),
        "stderr: {}",
        stderr_of(&out)
    );

    let out = clickup(dir.path(), &server)
        .args(["task", "list", "--list", "5", "--cursor", "abc"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert!(
        stderr_of(&out).contains("--cursor does not apply to this command"),
        "stderr: {}",
        stderr_of(&out)
    );

    let out = clickup(dir.path(), &server)
        .args(["doc", "list", "--page", "1"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert!(stderr_of(&out).contains("--page does not apply"));

    // Rejected before any request is sent.
    assert_eq!(requests(&server).await, 0);
}

// ── MCP: `truncated` is separate from `has_more` ─────────────────────────────

fn mcp_call(dir: &Path, server: &MockServer, tool: &str, args: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": tool, "arguments": args}});
    let out = clickup(dir, server)
        .args(["mcp", "serve"])
        .write_stdin(format!("{req}\n"))
        .assert()
        .success()
        .get_output()
        .clone();
    let line = stdout_of(&out)
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap()
        .to_string();
    let rpc: Value = serde_json::from_str(&line).unwrap();
    let text = rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text: {rpc}"));
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn mcp_limit_truncation_sets_truncated_not_has_more() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/55/task"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tasks": [{"id": "t1"}, {"id": "t2"}, {"id": "t3"}],
            "last_page": true,
        })))
        .mount(&server)
        .await;

    let res = mcp_call(
        dir.path(),
        &server,
        "clickup_task_list",
        json!({"list_id": "55", "limit": 1}),
    );
    assert_eq!(res["items"].as_array().unwrap().len(), 1);
    assert_eq!(res["pagination"]["has_more"], json!(false));
    assert_eq!(res["pagination"]["truncated"], json!(true));

    let res = mcp_call(
        dir.path(),
        &server,
        "clickup_task_list",
        json!({"list_id": "55", "limit": 5}),
    );
    assert_eq!(res["items"].as_array().unwrap().len(), 3);
    assert_eq!(res["pagination"]["truncated"], json!(false));
}
