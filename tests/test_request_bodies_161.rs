//! Request bodies checked against ClickUp's OpenAPI spec (issue #161,
//! "Request bodies that don't match the spec", high-impact items).

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "99")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_TASK_ID");
    cmd
}

/// Mount a mock that only matches `verb endpoint` with exactly `body`.
async fn expect(server: &MockServer, verb: &str, endpoint: &str, body: Value, reply: Value) {
    Mock::given(method(verb))
        .and(path(endpoint))
        .and(body_json(body))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .expect(1)
        .mount(server)
        .await;
}

/// Call one MCP tool and return the JSON-RPC response.
fn mcp_call(dir: &Path, server: &MockServer, tool: &str, args: Value) -> Value {
    let out = clickup(dir, server)
        .args(["mcp", "serve"])
        .write_stdin(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": tool, "arguments": args}})
            .to_string()
                + "\n",
        )
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&out).unwrap()
}

fn is_tool_error(rpc: &Value) -> bool {
    rpc["result"]["isError"] == json!(true) || rpc.get("error").is_some()
}

async fn no_requests(server: &MockServer) {
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── time_estimates_by_user PATCH ────────────────────────────────────────

#[tokio::test]
async fn set_estimate_assignee_sends_spec_array() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/tasks/abc/time_estimates_by_user",
        json!([{"assignee": "unassigned", "time": 60000}]),
        json!({"data": {"total_time_estimate": 60000, "updated_estimates": {}}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["task", "set-estimate", "--id", "abc", "--time", "60000"])
        .args(["--assignee", "unassigned"])
        .assert()
        .success();
}

#[tokio::test]
async fn set_estimate_rejects_non_numeric_assignee_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["task", "set-estimate", "--id", "abc", "--time", "1"])
        .args(["--assignee", "alice"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_set_estimate_user_sends_spec_array() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/tasks/abc/time_estimates_by_user",
        json!([{"assignee": 7, "time": 900000}]),
        json!({"data": {}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_set_estimate",
        json!({"task_id": "abc", "user_id": 7, "time_estimate": 900000}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_set_estimate_accepts_unassigned_and_numeric_string() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/tasks/abc/time_estimates_by_user",
        json!([{"assignee": "unassigned", "time": 60000}]),
        json!({"data": {}}),
    )
    .await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/tasks/def/time_estimates_by_user",
        json!([{"assignee": 7, "time": 60000}]),
        json!({"data": {}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_set_estimate",
        json!({"task_id": "abc", "user_id": "unassigned", "time_estimate": 60000}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_set_estimate",
        json!({"task_id": "def", "user_id": "7", "time_estimate": 60000}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_set_estimate_rejects_bad_user_id_without_falling_back() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for bad in [json!("alice"), json!(1.5), json!(true)] {
        let rpc = mcp_call(
            dir.path(),
            &server,
            "clickup_task_set_estimate",
            json!({"task_id": "abc", "user_id": bad, "time_estimate": 60000}),
        );
        assert!(is_tool_error(&rpc), "{bad}: {rpc}");
    }
    // In particular, no v2 task-level PUT was sent instead.
    no_requests(&server).await;
}

// ── time update ─────────────────────────────────────────────────────────

#[tokio::test]
async fn time_update_always_sends_tags() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/team/99/time_entries/te1",
        json!({"tags": [], "tag_action": "add", "description": "x"}),
        json!({"data": {"id": "te1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "update", "te1", "--description", "x"])
        .assert()
        .success();
}

#[tokio::test]
async fn time_update_start_requires_end() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["time", "update", "te1", "--start", "1700000000000"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_time_update_sends_integer_start_end_and_tags() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/team/99/time_entries/te1",
        json!({"tags": [], "tag_action": "add", "start": 1, "end": 2}),
        json!({"data": {"id": "te1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_update",
        json!({"timer_id": "te1", "start": 1, "end": 2}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");

    // start without end fails before any request.
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_update",
        json!({"timer_id": "te1", "start": 1}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

// ── ACL revoke ──────────────────────────────────────────────────────────

#[tokio::test]
async fn acl_revoke_sends_null_permission_level() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/list/l1/acls",
        json!({"entries": [
            {"kind": "user", "id": "5", "permission_level": 4},
            {"kind": "group", "id": "g1", "permission_level": null}
        ]}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["acl", "update", "list", "l1"])
        .args(["--grant-user", "5:edit", "--revoke-group", "g1"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_acl_maps_legacy_zero_to_null_and_rejects_bad_levels() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/list/l1/acls",
        json!({"entries": [
            {"kind": "user", "id": "5", "permission_level": null},
            {"kind": "user", "id": "6", "permission_level": null}
        ]}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_acl_update",
        json!({"object_type": "list", "object_id": "l1", "entries": [
            {"kind": "user", "id": "5", "permission_level": 0},
            {"kind": "user", "id": "6", "permission_level": null}
        ]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");

    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_acl_update",
        json!({"object_type": "list", "object_id": "l1", "entries": [
            {"kind": "user", "id": "5", "permission_level": 2}
        ]}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

// ── audit-log query ─────────────────────────────────────────────────────

#[tokio::test]
async fn audit_log_normalises_to_spec_values() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/auditlogs",
        json!({
            "applicability": "auth-and-security",
            "filter": {"eventType": "USER_LOGIN", "eventStatus": "success"},
            "pagination": {"pageRows": 10, "pageDirection": "before"}
        }),
        json!({"data": []}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["audit-log", "query", "--applicability", "AUTH_AND_SECURITY"])
        .args(["--event-type", "user_login", "--event-status", "SUCCESS"])
        .args(["--page-rows", "10", "--page-direction", "PREVIOUS"])
        .assert()
        .success();
}

#[tokio::test]
async fn audit_log_rejects_unknown_applicability_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["audit-log", "query", "--applicability", "WORKSPACE"])
        .assert()
        .code(1)
        .stderr(predicates::str::contains("auth-and-security"));
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_audit_log_maps_next_to_after() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/auditlogs",
        json!({
            "applicability": "user-activity",
            "pagination": {"pageDirection": "after"}
        }),
        json!({"data": []}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_audit_log_query",
        json!({"applicability": "user-activity", "page_direction": "NEXT"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── task move ───────────────────────────────────────────────────────────

#[tokio::test]
async fn task_move_plain_still_sends_empty_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v3/workspaces/99/tasks/abc/home_list/l2",
        json!({}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["task", "move", "abc", "--list", "l2"])
        .assert()
        .success();
}

#[tokio::test]
async fn task_move_sends_status_mappings_and_custom_fields() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v3/workspaces/99/tasks/abc/home_list/l2",
        json!({
            "move_custom_fields": true,
            "custom_fields_to_move": ["cf1", "cf2"],
            "status_mappings": [
                {"source_status_id": "s1", "destination_status_id": "d1"},
                {"source_status_id": "s2", "destination_status_id": "d2"}
            ]
        }),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["task", "move", "abc", "--list", "l2"])
        .args(["--status-map", "s1:d1", "--status-map", "s2:d2"])
        .args(["--custom-field", "cf1", "--custom-field", "cf2"])
        .assert()
        .success();
}

#[tokio::test]
async fn task_move_rejects_malformed_status_map() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["task", "move", "abc", "--list", "l2", "--status-map", "s1"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_task_move_sends_status_mappings() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v3/workspaces/99/tasks/abc/home_list/l2",
        json!({
            "move_custom_fields": true,
            "status_mappings": [{"source_status_id": "s1", "destination_status_id": "d1"}]
        }),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_move",
        json!({"task_id": "abc", "list_id": "l2", "move_custom_fields": true,
               "status_mappings": [{"source_status_id": "s1", "destination_status_id": "d1"}]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── chat reply-send ─────────────────────────────────────────────────────

#[tokio::test]
async fn chat_reply_send_includes_type() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/messages/m1/replies",
        json!({"content": "hi", "type": "message"}),
        json!({"id": "r1"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["chat", "reply-send", "m1", "--text", "hi"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_chat_reply_send_includes_type() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/messages/m1/replies",
        json!({"content": "hi", "type": "post"}),
        json!({"id": "r1"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_reply_send",
        json!({"message_id": "m1", "text": "hi", "type": "post"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn chat_reply_send_rejects_unknown_type_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["chat", "reply-send", "m1", "--text", "hi", "--type", "pst"])
        .assert()
        .code(1);
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_reply_send",
        json!({"message_id": "m1", "text": "hi", "type": "pst"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

// ── comment create --list / --view ──────────────────────────────────────

#[tokio::test]
async fn list_comment_sends_assignee_and_notify_all() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/list/l1/comment",
        json!({"comment_text": "hi", "notify_all": true, "assignee": 42}),
        json!({"id": "c1"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["comment", "create", "--list", "l1", "--text", "hi"])
        .args(["--assignee", "42", "--notify-all"])
        .assert()
        .success();
}

#[tokio::test]
async fn view_comment_sends_notify_all_and_refuses_assignee() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/view/v1/comment",
        json!({"comment_text": "hi", "notify_all": true}),
        json!({"id": "c1"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args([
            "comment",
            "create",
            "--view",
            "v1",
            "--text",
            "hi",
            "--notify-all",
        ])
        .assert()
        .success();

    // View comments have no assignee field: refuse instead of dropping it.
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["comment", "create", "--view", "v1", "--text", "hi"])
        .args(["--assignee", "42"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── view update ─────────────────────────────────────────────────────────

fn current_view() -> Value {
    json!({"view": {
        "id": "v1",
        "name": "Old",
        "type": "board",
        "parent": {"id": "l1", "type": 6},
        "grouping": {"field": "status", "dir": 1, "collapsed": [], "ignore": false},
        "divide": {"field": null, "dir": null, "collapsed": []},
        "sorting": {"fields": [{"field": "dueDate", "dir": 1, "idx": 0}]},
        "filters": {"op": "AND", "fields": [], "search": "bug", "show_closed": true},
        "columns": {"fields": []},
        "team_sidebar": {"assignees": [], "assigned_comments": false, "unassigned_tasks": false},
        "settings": {"show_subtasks": 1},
        "date_created": "1700000000000",
        "creator": 1
    }})
}

fn expected_view_put(name: &str, view_type: &str) -> Value {
    let mut body = current_view()["view"].clone();
    let obj = body.as_object_mut().unwrap();
    for k in ["id", "date_created", "creator"] {
        obj.remove(k);
    }
    obj.insert("name".into(), json!(name));
    obj.insert("type".into(), json!(view_type));
    body
}

#[tokio::test]
async fn view_update_sends_full_view() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/view/v1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(current_view()))
        .expect(1)
        .mount(&server)
        .await;
    expect(
        &server,
        "PUT",
        "/v2/view/v1",
        expected_view_put("New", "board"),
        json!({"view": {"id": "v1", "name": "New", "type": "board"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["view", "update", "v1", "--name", "New"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_view_update_sends_full_view() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/view/v1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(current_view()))
        .expect(1)
        .mount(&server)
        .await;
    expect(
        &server,
        "PUT",
        "/v2/view/v1",
        expected_view_put("New", "list"),
        json!({"view": {"id": "v1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_view_update",
        json!({"view_id": "v1", "name": "New", "type": "list"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}
