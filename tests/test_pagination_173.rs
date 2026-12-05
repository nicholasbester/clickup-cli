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
    // One repeated page is tolerated (its duplicates dropped); the second in
    // a row stops the walk.
    assert_eq!(requests(&server).await, 3);
    assert_eq!(stdout_of(&out), "tpl1\ntpl2\n");
    let err = stderr_of(&out);
    assert!(
        err.contains("pages 1 and 2 repeated earlier results"),
        "stderr: {err}"
    );
    assert!(err.contains("results may be incomplete"), "stderr: {err}");
}

#[tokio::test]
async fn repeat_warning_names_actual_page_numbers() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/taskTemplate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "templates": [{"id": "tpl1", "name": "A"}],
        })))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["template", "list", "--page", "5", "--all", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    let err = stderr_of(&out);
    assert!(
        err.contains("pages 6 and 7 repeated earlier results"),
        "stderr: {err}"
    );
}

#[tokio::test]
async fn template_list_without_last_page_prints_no_note() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/taskTemplate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "templates": [{"id": "tpl1", "name": "A"}],
        })))
        .expect(1)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["template", "list", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out), "tpl1\n");
    assert_eq!(stderr_of(&out), "");
}

#[tokio::test]
async fn cursor_walk_stops_on_repeated_pages() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/9001/docs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "docs": [{"id": "d1", "name": "Doc"}],
            "next_cursor": "same",
        })))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["doc", "list", "--all", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 3);
    assert_eq!(stdout_of(&out), "d1\n");
    let err = stderr_of(&out);
    assert!(
        err.contains("requests 2 and 3 repeated earlier results"),
        "stderr: {err}"
    );
    assert!(err.contains("results may be incomplete"), "stderr: {err}");
    // No resume hint: the cursor only leads back into the repeated pages.
    assert!(!err.contains("next page"), "stderr: {err}");
}

#[tokio::test]
async fn cursor_hint_is_shell_quoted() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/9001/docs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "docs": [{"id": "d1"}],
            "next_cursor": "a b;c",
        })))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["doc", "list", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    let err = stderr_of(&out);
    assert!(err.contains("--cursor 'a b;c' (or --all)"), "stderr: {err}");
}

// ── Comment (start-id) and audit-log (body) walkers ──────────────────────────

/// 25 comments (a full page) strictly older than the `start` boundary.
struct CommentPages;

impl Respond for CommentPages {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let start: u64 = req
            .url
            .query_pairs()
            .find(|(k, _)| k == "start")
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(1_000_000);
        let page: Vec<Value> = (1..=25)
            .map(|i| {
                json!({"id": format!("c{}", start - i), "date": format!("{}", start - i),
                            "comment_text": "x"})
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({ "comments": page }))
    }
}

#[tokio::test]
async fn comment_list_full_page_notes_next_boundary() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/abc/comment"))
        .respond_with(CommentPages)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["comment", "list", "--task", "abc", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 1);
    let err = stderr_of(&out);
    assert!(
        err.contains("next page: --start 999975 --start-id c999975 (or --all)"),
        "stderr: {err}"
    );
}

#[tokio::test]
async fn comment_list_all_cap_warns_with_boundary() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/abc/comment"))
        .respond_with(CommentPages)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["comment", "list", "--task", "abc", "--all", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 100);
    let err = stderr_of(&out);
    assert!(err.contains("stopped after 100 pages"), "stderr: {err}");
    // 100 pages of 25: the last boundary is 1_000_000 - 2500.
    assert!(
        err.contains("--start 997500 --start-id c997500 --all"),
        "stderr: {err}"
    );
}

/// Audit-log events, one page of `rows` strictly older than pageTimestamp.
struct AuditPages(u64);

impl Respond for AuditPages {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let ts = body["pagination"]["pageTimestamp"]
            .as_u64()
            .unwrap_or(1_000_000);
        let data: Vec<Value> = (1..=self.0)
            .map(|i| json!({"id": format!("e{}", ts - i), "eventTime": ts - i}))
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
    }
}

#[tokio::test]
async fn audit_log_all_cap_warns_with_page_timestamp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v3/workspaces/9001/auditlogs"))
        .respond_with(AuditPages(2))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["audit-log", "query", "--applicability", "auth-and-security"])
        .args(["--all", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(requests(&server).await, 100);
    let err = stderr_of(&out);
    assert!(err.contains("stopped after 100 pages"), "stderr: {err}");
    assert!(
        err.contains("--page-timestamp 999800 --all"),
        "stderr: {err}"
    );
}

#[tokio::test]
async fn audit_log_full_page_notes_next_page_timestamp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v3/workspaces/9001/auditlogs"))
        .respond_with(AuditPages(2))
        .mount(&server)
        .await;

    // A full page (2 of --page-rows 2): note the next boundary.
    let out = clickup(dir.path(), &server)
        .args(["audit-log", "query", "--applicability", "auth-and-security"])
        .args(["--page-rows", "2", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();
    let err = stderr_of(&out);
    assert!(
        err.contains("next page: --page-direction before --page-timestamp 999998 (or --all)"),
        "stderr: {err}"
    );

    // A short page (2 of --page-rows 5), or no --page-rows: no note.
    for extra in [&["--page-rows", "5"][..], &[][..]] {
        let out = clickup(dir.path(), &server)
            .args(["audit-log", "query", "--applicability", "auth-and-security"])
            .args(extra)
            .arg("-q")
            .assert()
            .success()
            .get_output()
            .clone();
        assert_eq!(stderr_of(&out), "", "{extra:?}");
    }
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

#[tokio::test]
async fn cursor_accepted_on_attachment_entity_list_and_chat_lists() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [], "next_cursor": "",
        })))
        .mount(&server)
        .await;

    for args in [
        &["attachment", "entity-list", "--task", "abc"][..],
        &["chat", "channel-list"][..],
    ] {
        clickup(dir.path(), &server)
            .args(args)
            .args(["--cursor", "cur1", "-q"])
            .assert()
            .success();
    }
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 2);
    for r in reqs {
        assert!(
            r.url
                .query_pairs()
                .any(|(k, v)| k == "cursor" && v == "cur1"),
            "{}",
            r.url
        );
    }
}

#[tokio::test]
async fn limit_does_not_blank_one_row_summaries() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/shared"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "shared": {"tasks": [{"id": "t"}], "lists": [], "folders": []},
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/seats"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "members": {"filled_members_seats": 3, "total_member_seats": 5,
                        "empty_member_seats": 2},
            "guests": {"filled_guest_seats": 0, "total_guest_seats": 1,
                       "empty_guest_seats": 1},
        })))
        .mount(&server)
        .await;

    for args in [&["shared", "list"][..], &["workspace", "seats"][..]] {
        let out = clickup(dir.path(), &server)
            .args(args)
            .args(["--limit", "0", "--output", "csv", "--no-header"])
            .assert()
            .success()
            .get_output()
            .clone();
        assert_eq!(stdout_of(&out).lines().count(), 1, "{args:?}");
    }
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

#[tokio::test]
async fn mcp_repeat_stop_sets_truncated() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/taskTemplate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "templates": [{"id": "tpl1", "name": "A"}],
        })))
        .mount(&server)
        .await;

    let res = mcp_call(
        dir.path(),
        &server,
        "clickup_template_list",
        json!({"all": true}),
    );
    assert_eq!(requests(&server).await, 3);
    assert_eq!(res["items"].as_array().unwrap().len(), 1);
    assert_eq!(res["pagination"]["truncated"], json!(true));
    assert_eq!(res["pagination"]["stopped_on_repeat"], json!(true));
    // The server's own signal is kept, not rewritten to last_page: true.
    assert_eq!(res["pagination"]["last_page"], json!(false));
}

#[tokio::test]
async fn mcp_non_paginated_limit_returns_envelope_with_truncated() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/5/member"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "members": [{"id": 1, "username": "a"}, {"id": 2, "username": "b"}],
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/list_template"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "templates": [{"id": "l1", "name": "A"}, {"id": "l2", "name": "B"}],
        })))
        .mount(&server)
        .await;

    let res = mcp_call(
        dir.path(),
        &server,
        "clickup_member_list",
        json!({"list_id": "5", "limit": 1}),
    );
    assert_eq!(res["items"].as_array().unwrap().len(), 1);
    assert_eq!(res["pagination"]["truncated"], json!(true));
    assert_eq!(res["pagination"]["has_more"], json!(false));

    // Without `limit` the bare array is unchanged.
    let res = mcp_call(
        dir.path(),
        &server,
        "clickup_member_list",
        json!({"list_id": "5"}),
    );
    assert_eq!(res.as_array().unwrap().len(), 2);

    let res = mcp_call(
        dir.path(),
        &server,
        "clickup_template_list",
        json!({"type": "list", "limit": 1}),
    );
    assert_eq!(res["items"].as_array().unwrap().len(), 1);
    assert_eq!(res["pagination"]["truncated"], json!(true));

    let res = mcp_call(
        dir.path(),
        &server,
        "clickup_template_list",
        json!({"type": "list", "limit": 2}),
    );
    assert_eq!(res["pagination"]["truncated"], json!(false));
}
