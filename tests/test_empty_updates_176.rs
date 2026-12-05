//! Issue #176: updates that send `{}` or a partial body. ClickUp applies a
//! missing required field as a reset (a rename through `space update`
//! turned off multiple assignees), so updates with nothing to change are
//! refused locally, and endpoints that need the full body fetch the
//! current state and merge. Each case is checked for the CLI and its MCP
//! twin against a local mock server.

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
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env("HOME", dir)
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY");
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

/// Mount `GET endpoint` answering `reply`.
async fn get_returns(server: &MockServer, endpoint: &str, reply: Value) {
    Mock::given(method("GET"))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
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

fn tool_error_text(rpc: &Value) -> String {
    rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Methods of every request the server received, in order.
async fn methods(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.method.to_string())
        .collect()
}

async fn no_writes(server: &MockServer) {
    let m = methods(server).await;
    assert!(m.iter().all(|m| m == "GET"), "unexpected writes: {m:?}");
}

// ── space update: fetch and merge, keep multiple_assignees ────────────────

fn space_features() -> Value {
    json!({
        "due_dates": {"enabled": true, "start_date": true,
                      "remap_due_dates": false, "remap_closed_due_date": false},
        "time_tracking": {"enabled": false},
        "multiple_assignees": {"enabled": true},
    })
}

fn current_space() -> Value {
    json!({"id": "9001", "name": "Old", "color": "#7b68ee", "private": false,
           "admin_can_manage": true, "multiple_assignees": true,
           "features": space_features(), "statuses": []})
}

fn merged_space(changes: Value) -> Value {
    let mut body = json!({"name": "Old", "color": "#7b68ee", "private": false,
                          "admin_can_manage": true, "multiple_assignees": true,
                          "features": space_features()});
    for (k, v) in changes.as_object().unwrap() {
        body[k] = v.clone();
    }
    body
}

#[tokio::test]
async fn space_update_rename_keeps_multiple_assignees_and_features() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/space/9001", current_space()).await;
    expect(
        &server,
        "PUT",
        "/v2/space/9001",
        merged_space(json!({"name": "New"})),
        json!({"id": "9001", "name": "New"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["space", "update", "9001", "--name", "New"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_space_update_merges_current_settings() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/space/9001", current_space()).await;
    expect(
        &server,
        "PUT",
        "/v2/space/9001",
        merged_space(json!({"name": "New", "private": true})),
        json!({"id": "9001"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_space_update",
        json!({"space_id": "9001", "name": "New", "private": true}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn space_update_refuses_when_current_settings_are_unreadable() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/space/9001", json!({})).await;
    let out = clickup(dir.path(), &server)
        .args(["space", "update", "9001", "--name", "New"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert!(String::from_utf8_lossy(&out.stderr).contains("multiple_assignees"));
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_space_update",
        json!({"space_id": "9001", "name": "New"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_writes(&server).await;
}

#[tokio::test]
async fn space_update_dry_run_plans_the_merged_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/space/9001", current_space()).await;
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "space", "update", "9001", "--name", "New"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let plan: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(plan["method"], "PUT");
    assert_eq!(plan["body"], merged_space(json!({"name": "New"})));
    no_writes(&server).await;
}

// ── space create --private: applied with a follow-up update ───────────────

#[tokio::test]
async fn space_create_private_applies_privacy_with_an_update() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // ClickUp returns the new space public even with "private": true.
    Mock::given(method("POST"))
        .and(path("/v2/team/9001/space"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": "9001", "private": false})),
        )
        .expect(2)
        .mount(&server)
        .await;
    get_returns(&server, "/v2/space/9001", current_space()).await;
    Mock::given(method("PUT"))
        .and(path("/v2/space/9001"))
        .and(body_json(merged_space(json!({"private": true}))))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": "9001", "private": true})),
        )
        .expect(2)
        .mount(&server)
        .await;
    let out = clickup(dir.path(), &server)
        .args([
            "--output",
            "json",
            "space",
            "create",
            "--name",
            "S",
            "--private",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let space = printed.get(0).unwrap_or(&printed);
    assert_eq!(space["private"], json!(true), "{printed}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_space_create",
        json!({"name": "S", "private": true}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn space_create_without_private_sends_no_follow_up() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/team/9001/space"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": "9001", "private": false})),
        )
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["space", "create", "--name", "S"])
        .assert()
        .success();
    assert_eq!(methods(&server).await, vec!["POST"]);
}

// ── updates with nothing to change are refused, nothing sent ──────────────

#[tokio::test]
async fn cli_updates_without_changes_fail_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let cases: &[&[&str]] = &[
        &["space", "update", "9001"],
        &["list", "update", "9001"],
        &["task", "update", "abc123"],
        &["checklist", "update", "c1"],
        &["goal", "update", "g1"],
        &["user", "update", "9001"],
        &["guest", "update", "9001"],
        &["group", "update", "grp1"],
        &["chat", "channel-update", "ch1"],
        &["time", "update", "te1"],
        &["view", "update", "v1"],
    ];
    for args in cases {
        let out = clickup(dir.path(), &server)
            .args(*args)
            .assert()
            .code(1)
            .get_output()
            .clone();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("nothing to update"),
            "{args:?}: stderr was {stderr}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn mcp_updates_without_changes_fail_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let cases = [
        ("clickup_space_update", json!({"space_id": "9001"})),
        ("clickup_list_update", json!({"list_id": "9001"})),
        ("clickup_task_update", json!({"task_id": "abc123"})),
        ("clickup_checklist_update", json!({"checklist_id": "c1"})),
        ("clickup_goal_update", json!({"goal_id": "g1"})),
        ("clickup_user_update", json!({"user_id": 9001})),
        ("clickup_guest_update", json!({"guest_id": 9001})),
        ("clickup_group_update", json!({"group_id": "grp1"})),
        ("clickup_chat_channel_update", json!({"channel_id": "ch1"})),
        ("clickup_time_update", json!({"timer_id": "te1"})),
    ];
    for (tool, args) in cases {
        let rpc = mcp_call(dir.path(), &server, tool, args);
        assert!(is_tool_error(&rpc), "{tool}: {rpc}");
        assert!(
            tool_error_text(&rpc).contains("nothing to update"),
            "{tool}: {rpc}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── list update: name is required, kept when not renaming ─────────────────

#[tokio::test]
async fn list_update_content_only_sends_current_name() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/list/9001",
        json!({"id": "9001", "name": "Backlog"}),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/v2/list/9001"))
        .and(body_json(
            json!({"name": "Backlog", "markdown_content": "hello"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "9001"})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["list", "update", "9001", "--content", "hello"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_list_update",
        json!({"list_id": "9001", "content": "hello"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn list_update_rename_needs_no_read() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/list/9001",
        json!({"name": "New"}),
        json!({"id": "9001"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["list", "update", "9001", "--name", "New"])
        .assert()
        .success();
    assert_eq!(methods(&server).await, vec!["PUT"]);
}

// ── goal update: every field sent ─────────────────────────────────────────

#[tokio::test]
async fn goal_update_merges_current_goal() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/goal/g1",
        json!({"goal": {"id": "g1", "name": "Ship", "due_date": "1700000000000",
                        "description": "keep me", "color": "#32a852"}}),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/v2/goal/g1"))
        .and(body_json(json!({
            "name": "Renamed", "due_date": 1700000000000_i64, "description": "keep me",
            "color": "#32a852", "add_owners": [], "rem_owners": []
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"goal": {"id": "g1"}})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["goal", "update", "g1", "--name", "Renamed"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_update",
        json!({"goal_id": "g1", "name": "Renamed"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn goal_update_refuses_an_empty_read() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/goal/g1", json!({})).await;
    clickup(dir.path(), &server)
        .args(["goal", "update", "g1", "--color", "#000000"])
        .assert()
        .code(1);
    no_writes(&server).await;
}

// ── user update: username/admin/custom_role_id all sent ───────────────────

#[tokio::test]
async fn user_update_merges_current_member() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/team/9001/user/42",
        json!({"member": {"user": {"id": 42, "username": "Ada", "role": 2,
                                   "custom_role": {"id": 7, "name": "r"}}}}),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/v2/team/9001/user/42"))
        .and(body_json(
            json!({"username": "Ada L", "admin": true, "custom_role_id": 7}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["user", "update", "42", "--username", "Ada L"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_user_update",
        json!({"user_id": 42, "username": "Ada L"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn user_update_member_without_custom_role_omits_it() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/team/9001/user/42",
        json!({"member": {"user": {"id": 42, "username": "Ada", "role": 3,
                                   "custom_role": null}}}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/team/9001/user/42",
        json!({"username": "Ada", "admin": true}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["user", "update", "42", "--admin", "true"])
        .assert()
        .success();
}

#[tokio::test]
async fn user_update_refuses_when_role_is_unknown() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/team/9001/user/42",
        json!({"member": {"user": {"id": 42, "username": "Ada"}}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["user", "update", "42", "--username", "X"])
        .assert()
        .code(1);
    no_writes(&server).await;
}

// ── view update: an empty read no longer merges into name "" ──────────────

#[tokio::test]
async fn view_update_refuses_an_empty_read() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/view/v1", json!({})).await;
    clickup(dir.path(), &server)
        .args(["view", "update", "v1", "--name", "New"])
        .assert()
        .code(1);
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_view_update",
        json!({"view_id": "v1", "name": "New", "type": "list"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_writes(&server).await;
}

// ── webhook create needs at least one event ───────────────────────────────

#[tokio::test]
async fn webhook_create_requires_an_event() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["webhook", "create", "--endpoint", "https://example.test/h"])
        .assert()
        .code(1);
    for events in [json!([]), json!("taskCreated")] {
        let rpc = mcp_call(
            dir.path(),
            &server,
            "clickup_webhook_create",
            json!({"endpoint": "https://example.test/h", "events": events}),
        );
        assert!(is_tool_error(&rpc), "{rpc}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── field set: numeric text for a text field is sent as a string ──────────

const FIELD: &str = "b955c4dc-b8a8-48d8-a0c6-b4200788a683";

async fn mount_task_fields(server: &MockServer) {
    get_returns(
        server,
        "/v2/task/abc123",
        json!({"id": "abc123", "custom_fields": [
            {"id": FIELD, "type": "short_text"},
            {"id": "c0ffee00-0000-4000-8000-000000000000", "type": "number"},
        ]}),
    )
    .await;
}

#[tokio::test]
async fn field_set_numeric_value_on_text_field_is_a_string() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_fields(&server).await;
    Mock::given(method("POST"))
        .and(path(format!("/v2/task/abc123/field/{FIELD}")))
        .and(body_json(json!({"value": "12345"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["field", "set", FIELD, "--value", "12345", "abc123"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_field_set",
        json!({"task_id": "abc123", "field_id": FIELD, "value": 12345}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn field_set_numeric_value_on_number_field_stays_a_number() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_fields(&server).await;
    let number_field = "c0ffee00-0000-4000-8000-000000000000";
    expect(
        &server,
        "POST",
        &format!("/v2/task/abc123/field/{number_field}"),
        json!({"value": 12345}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["field", "set", number_field, "--value", "12345", "abc123"])
        .assert()
        .success();
}

// ── review round 1 ────────────────────────────────────────────────────────

/// Count received requests with this HTTP method.
async fn count(server: &MockServer, verb: &str) -> usize {
    methods(server).await.iter().filter(|m| *m == verb).count()
}

async fn mount_public_create(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/v2/team/9001/space"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": "777", "private": false})),
        )
        .mount(server)
        .await;
}

#[tokio::test]
async fn space_create_private_follow_up_put_forbidden_names_the_space() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_public_create(&server).await;
    get_returns(&server, "/v2/space/777", current_space()).await;
    Mock::given(method("PUT"))
        .and(path("/v2/space/777"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"err": "no", "ECODE": "X"})))
        .mount(&server)
        .await;
    let out = clickup(dir.path(), &server)
        .args(["space", "create", "--name", "S", "--private"])
        .assert()
        .code(2)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("space 777 was created but is NOT private"),
        "{stderr}"
    );
    assert!(stderr.contains("Do not retry"), "{stderr}");
    // --output json carries the id in the message too.
    let out = clickup(dir.path(), &server)
        .args([
            "--output",
            "json",
            "space",
            "create",
            "--name",
            "S",
            "--private",
        ])
        .assert()
        .code(2)
        .get_output()
        .clone();
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert!(err["message"].as_str().unwrap().contains("777"), "{err}");
    assert_eq!(err["exit_code"], json!(2));
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_space_create",
        json!({"name": "S", "private": true}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    assert!(
        tool_error_text(&rpc).contains("space 777 was created"),
        "{rpc}"
    );
    // One POST per call, never repeated.
    assert_eq!(count(&server, "POST").await, 3);
}

#[tokio::test]
async fn space_create_private_follow_up_read_failure_names_the_space() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_public_create(&server).await;
    Mock::given(method("GET"))
        .and(path("/v2/space/777"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"err": "gone"})))
        .mount(&server)
        .await;
    let out = clickup(dir.path(), &server)
        .args(["space", "create", "--name", "S", "--private"])
        .assert()
        .code(3)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("space 777 was created but is NOT private"),
        "{stderr}"
    );
    assert_eq!(count(&server, "POST").await, 1);
    assert_eq!(count(&server, "PUT").await, 0);
}

#[tokio::test]
async fn space_create_private_dry_run_notes_the_follow_up() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "space", "create", "--name", "S", "--private"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("PUT /v2/space/<new id>"), "{stderr}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn space_update_private_flag_merges() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/space/9001", current_space()).await;
    expect(
        &server,
        "PUT",
        "/v2/space/9001",
        merged_space(json!({"private": true})),
        json!({"id": "9001"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["space", "update", "9001", "--private", "true"])
        .assert()
        .success();
}

fn member_with_role() -> Value {
    json!({"member": {"user": {"id": 42, "username": "Ada", "role": 3,
                               "custom_role": {"id": 7, "name": "r"}}}})
}

#[tokio::test]
async fn user_update_admin_change_drops_carried_custom_role() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/team/9001/user/42", member_with_role()).await;
    Mock::given(method("PUT"))
        .and(path("/v2/team/9001/user/42"))
        .and(body_json(json!({"username": "Ada", "admin": true})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["user", "update", "42", "--admin", "true"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_user_update",
        json!({"user_id": 42, "admin": true}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn user_update_with_all_fields_skips_the_read() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/v2/team/9001/user/42"))
        .and(body_json(
            json!({"username": "B", "admin": false, "custom_role_id": 9}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args([
            "user",
            "update",
            "42",
            "--username",
            "B",
            "--admin",
            "false",
        ])
        .args(["--custom-role-id", "9"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_user_update",
        json!({"user_id": 42, "username": "B", "admin": false, "custom_role_id": 9}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert_eq!(methods(&server).await, vec!["PUT", "PUT"]);
}

#[tokio::test]
async fn user_update_pending_invite_with_null_username_still_updates() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/team/9001/user/42",
        json!({"member": {"user": {"id": 42, "username": null, "role": 3,
                                   "custom_role": {"id": 7, "name": "r"}}}}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/team/9001/user/42",
        json!({"admin": false, "custom_role_id": 8}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["user", "update", "42", "--custom-role-id", "8"])
        .assert()
        .success();
}

#[tokio::test]
async fn more_updates_without_changes_fail_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let cli_cases: &[&[&str]] = &[
        &["checklist", "update-item", "c1", "i1"],
        &["acl", "update", "list", "l1"],
        &["acl", "update", "list", "l1", "--body", "{}"],
    ];
    for args in cli_cases {
        let out = clickup(dir.path(), &server)
            .args(*args)
            .assert()
            .code(1)
            .get_output()
            .clone();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("nothing to update"), "{args:?}: {stderr}");
    }
    let mcp_cases = [
        (
            "clickup_checklist_update_item",
            json!({"checklist_id": "c1", "item_id": "i1"}),
        ),
        (
            "clickup_acl_update",
            json!({"object_type": "list", "object_id": "l1"}),
        ),
        (
            "clickup_acl_update",
            json!({"object_type": "list", "object_id": "l1", "entries": []}),
        ),
        (
            "clickup_task_update",
            json!({"task_id": "abc123", "add_assignees": [], "rem_assignees": []}),
        ),
        (
            "clickup_group_update",
            json!({"group_id": "grp1", "add_members": [], "rem_members": []}),
        ),
    ];
    for (tool, args) in mcp_cases {
        let rpc = mcp_call(dir.path(), &server, tool, args);
        assert!(
            tool_error_text(&rpc).contains("nothing to update"),
            "{tool}: {rpc}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn mcp_task_update_one_empty_assignee_list_is_ignored() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/task/abc123",
        json!({"assignees": {"add": [5], "rem": []}}),
        json!({"id": "abc123"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_update",
        json!({"task_id": "abc123", "add_assignees": [5], "rem_assignees": []}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn webhook_create_rejects_blank_events() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for blank in ["", "  "] {
        clickup(dir.path(), &server)
            .args(["webhook", "create", "--endpoint", "https://example.test/h"])
            .args(["--event", "taskCreated", "--event", blank])
            .assert()
            .code(1);
    }
    for events in [json!(["taskCreated", ""]), json!([" "]), json!([1])] {
        let rpc = mcp_call(
            dir.path(),
            &server,
            "clickup_webhook_create",
            json!({"endpoint": "https://example.test/h", "events": events}),
        );
        assert!(is_tool_error(&rpc), "{rpc}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn time_add_tags_matches_existing_colours_case_insensitively() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/team/9001/time_entries/tags",
        json!({"data": [
            {"name": "Billing", "tag_fg": "#111111", "tag_bg": "#222222"},
            {"name": "billing", "tag_fg": "#333333", "tag_bg": "#444444"},
            {"name": "Ops", "tag_fg": "#555555", "tag_bg": "#666666"},
        ]}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/team/9001/time_entries/tags",
        json!({"time_entry_ids": ["te1"], "tags": [
            {"name": "billing", "tag_fg": "#333333", "tag_bg": "#444444"},
            {"name": "OPS", "tag_fg": "#555555", "tag_bg": "#666666"},
        ]}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "add-tags", "--entry-id", "te1"])
        .args(["--tag", "billing", "--tag", "OPS"])
        .assert()
        .success();
}

#[tokio::test]
async fn time_add_tags_fails_closed_when_tags_cannot_be_read() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/time_entries/tags"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({"err": "no"})))
        .mount(&server)
        .await;
    let out = clickup(dir.path(), &server)
        .args(["time", "add-tags", "--entry-id", "te1", "--tag", "a"])
        .assert()
        .code(2)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("time-entry tags"), "{stderr}");
    assert!(stderr.contains("--tag-fg"), "{stderr}");
    assert_eq!(count(&server, "POST").await, 0);
}

#[tokio::test]
async fn field_set_boolean_on_text_field_is_a_string() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_fields(&server).await;
    Mock::given(method("POST"))
        .and(path(format!("/v2/task/abc123/field/{FIELD}")))
        .and(body_json(json!({"value": "true"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["field", "set", FIELD, "--value", "true", "abc123"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_field_set",
        json!({"task_id": "abc123", "field_id": FIELD, "value": true}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn field_set_keeps_raw_cli_text_on_text_field() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_fields(&server).await;
    expect(
        &server,
        "POST",
        &format!("/v2/task/abc123/field/{FIELD}"),
        json!({"value": "1.50"}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["field", "set", FIELD, "--value", "1.50", "abc123"])
        .assert()
        .success();
}

// ── review round 2 ────────────────────────────────────────────────────────

#[tokio::test]
async fn user_update_same_admin_value_keeps_custom_role() {
    // role 3 = member: --admin false matches the current state, so the
    // member's custom role is carried over as before.
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/team/9001/user/42", member_with_role()).await;
    Mock::given(method("PUT"))
        .and(path("/v2/team/9001/user/42"))
        .and(body_json(
            json!({"username": "Ada", "admin": false, "custom_role_id": 7}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["user", "update", "42", "--admin", "false"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_user_update",
        json!({"user_id": 42, "admin": false}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn user_update_admin_revoked_drops_custom_role() {
    // role 2 = admin: --admin false is a change, so the custom role is dropped.
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/team/9001/user/42",
        json!({"member": {"user": {"id": 42, "username": "Ada", "role": 2,
                                   "custom_role": {"id": 7, "name": "r"}}}}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/team/9001/user/42",
        json!({"username": "Ada", "admin": false}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["user", "update", "42", "--admin", "false"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_dry_run_space_create_private_warns_about_follow_up() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["mcp", "serve", "--dry-run"])
        .write_stdin(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": "clickup_space_create",
                              "arguments": {"name": "S", "private": true}}})
            .to_string()
                + "\n",
        )
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let rpc: Value = serde_json::from_slice(&out).unwrap();
    let plan: Value =
        serde_json::from_str(rpc["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(plan["dry_run"], json!(true), "{plan}");
    assert_eq!(plan["requests"][0]["method"], "POST", "{plan}");
    let warning = plan["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("PUT /v2/space/<new id>"), "{plan}");
    assert!(server.received_requests().await.unwrap().is_empty());
}
