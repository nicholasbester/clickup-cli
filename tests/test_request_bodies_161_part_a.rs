//! Request bodies, paths and queries checked against ClickUp's OpenAPI spec
//! (issue #161, lower-impact items: tags, spaces, goals, key results,
//! checklists, users, groups, guests, task link/time-in-status/list/search).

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

/// Mount a catch-all mock that answers every request with `reply`; the test
/// then inspects `server.received_requests()` for the raw path/query/body.
async fn answer_all(server: &MockServer, reply: Value) {
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .mount(server)
        .await;
}

/// Raw (still percent-encoded) path and query of every received request.
async fn raw_requests(server: &MockServer) -> Vec<(String, String, Option<String>)> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            (
                r.method.to_string(),
                r.url.path().to_string(),
                r.url.query().map(str::to_string),
            )
        })
        .collect()
}

async fn only_request_body(server: &MockServer) -> Value {
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1, "expected exactly one request");
    serde_json::from_slice(&reqs[0].body).unwrap()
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

/// Mount `GET endpoint` answering `reply` (updates fetch current state, #176).
async fn get_returns(server: &MockServer, endpoint: &str, reply: Value) {
    Mock::given(method("GET"))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .mount(server)
        .await;
}

const TAG: &str = "a b#c/d";
const TAG_ENC: &str = "a%20b%23c%2Fd";

// ── 1. Tag names are percent-encoded as path segments ──────────────────

#[tokio::test]
async fn tag_delete_encodes_tag_name_cli_and_mcp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({})).await;
    clickup(dir.path(), &server)
        .args(["tag", "delete", "--space", "s1", "--tag", TAG])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_tag_delete",
        json!({"space_id": "s1", "tag_name": TAG}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let want = format!("/v2/space/s1/tag/{}", TAG_ENC);
    assert_eq!(
        raw_requests(&server).await,
        vec![
            ("DELETE".into(), want.clone(), None),
            ("DELETE".into(), want, None)
        ]
    );
}

#[tokio::test]
async fn tag_update_encodes_tag_name_cli_and_mcp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({"tag": {"name": "x"}})).await;
    clickup(dir.path(), &server)
        .args(["tag", "update", "--space", "s1", "--tag", TAG])
        .args(["--fg-color", "#111111", "--bg-color", "#222222"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_tag_update",
        json!({"space_id": "s1", "tag_name": TAG, "tag_fg": "#111111", "tag_bg": "#222222"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let want = format!("/v2/space/s1/tag/{}", TAG_ENC);
    assert_eq!(
        raw_requests(&server).await,
        vec![
            ("PUT".into(), want.clone(), None),
            ("PUT".into(), want, None)
        ]
    );
}

#[tokio::test]
async fn task_add_and_remove_tag_encode_tag_name_cli_and_mcp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({})).await;
    clickup(dir.path(), &server)
        .args(["task", "add-tag", "t1", TAG])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["task", "remove-tag", "PROJ-7", TAG])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_add_tag",
        json!({"task_id": "t1", "tag_name": TAG}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_remove_tag",
        json!({"task_id": "t1", "tag_name": TAG}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let t1 = format!("/v2/task/t1/tag/{}", TAG_ENC);
    assert_eq!(
        raw_requests(&server).await,
        vec![
            ("POST".into(), t1.clone(), None),
            (
                "DELETE".into(),
                format!("/v2/task/PROJ-7/tag/{}", TAG_ENC),
                Some("custom_task_ids=true&team_id=99".into())
            ),
            ("POST".into(), t1.clone(), None),
            ("DELETE".into(), t1, None),
        ]
    );
}

// ── 2. User-supplied query values are encoded ──────────────────────────

#[tokio::test]
async fn task_list_encodes_filters() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({"tasks": [], "last_page": true})).await;
    clickup(dir.path(), &server)
        .args(["task", "list", "--list", "L1"])
        .args(["--status", "in progress", "--assignee", "7&x=1"])
        .args(["--tag", "a&b", "--order-by", "due date"])
        .assert()
        .success();
    let reqs = raw_requests(&server).await;
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, "/v2/list/L1/task");
    assert_eq!(
        reqs[0].2.as_deref(),
        Some(
            "statuses[]=in%20progress&assignees[]=7%26x%3D1&tags[]=a%26b\
             &order_by=due%20date&page=0"
        )
    );
}

#[tokio::test]
async fn task_search_encodes_filters() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({"tasks": [], "last_page": true})).await;
    clickup(dir.path(), &server)
        .args(["task", "search", "--space", "s&1", "--folder", "f 1"])
        .args(["--list", "l#1", "--status", "to do", "--assignee", "7?"])
        .args(["--tag", "x/y"])
        .assert()
        .success();
    let reqs = raw_requests(&server).await;
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].1, "/v2/team/99/task");
    assert_eq!(
        reqs[0].2.as_deref(),
        Some(
            "space_ids[]=s%261&project_ids[]=f%201&list_ids[]=l%231\
             &statuses[]=to%20do&assignees[]=7%3F&tags[]=x%2Fy&page=0"
        )
    );
}

#[tokio::test]
async fn mcp_task_list_encodes_filters_and_accepts_tags() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({"tasks": [], "last_page": true})).await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_list",
        json!({"list_id": "L1", "statuses": ["in progress"], "assignees": ["7&x"],
               "tags": ["a&b", "c d"]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let reqs = raw_requests(&server).await;
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].2.as_deref(),
        Some("page=0&statuses[]=in%20progress&assignees[]=7%26x&tags[]=a%26b&tags[]=c%20d")
    );
}

#[tokio::test]
async fn mcp_group_list_encodes_group_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({"groups": []})).await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_group_list",
        json!({"group_ids": ["g&1", "g 2"]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let reqs = raw_requests(&server).await;
    assert_eq!(
        reqs[0].2.as_deref(),
        Some("team_id=99&group_ids[]=g%261&group_ids[]=g%202")
    );
}

// ── 3./4. Space create sends the full features object ──────────────────

fn spec_features() -> Value {
    json!({
        "due_dates": {
            "enabled": true,
            "start_date": false,
            "remap_due_dates": false,
            "remap_closed_due_date": false
        },
        "time_tracking": {"enabled": true},
        "tags": {"enabled": true},
        "time_estimates": {"enabled": true},
        "checklists": {"enabled": true},
        "custom_fields": {"enabled": true},
        "remap_dependencies": {"enabled": true},
        "dependency_warning": {"enabled": true},
        "portfolios": {"enabled": true},
        "priorities": {"enabled": true}
    })
}

#[tokio::test]
async fn space_create_sends_spec_features_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/space",
        json!({"name": "S", "multiple_assignees": true, "features": spec_features(),
               "private": false}),
        json!({"id": "1"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["space", "create", "--name", "S", "--multiple-assignees"])
        .assert()
        .success();
}

#[tokio::test]
async fn space_create_sends_spec_features_mcp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/space",
        json!({"name": "S", "multiple_assignees": false, "features": spec_features()}),
        json!({"id": "1"}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/team/99/space",
        json!({"name": "P", "multiple_assignees": true, "features": spec_features(),
               "private": true}),
        json!({"id": "2", "private": true}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_space_create",
        json!({"name": "S"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_space_create",
        json!({"name": "P", "private": true, "multiple_assignees": true}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_space_update_sends_color() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(
        &server,
        "/v2/space/s1",
        json!({"id": "s1", "name": "S", "private": false, "multiple_assignees": true,
               "features": spec_features()}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/space/s1",
        json!({"name": "S", "color": "#123456", "private": false,
               "multiple_assignees": true, "features": spec_features()}),
        json!({"id": "s1"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_space_update",
        json!({"space_id": "s1", "color": "#123456"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 5. Tag create always sends tag_fg/tag_bg ───────────────────────────

#[tokio::test]
async fn tag_create_defaults_colours_cli_and_mcp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/space/s1/tag",
        json!({"tag": {"name": "t", "tag_fg": "#FFFFFF", "tag_bg": "#7C68EE"}}),
        json!({}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/space/s1/tag",
        json!({"tag": {"name": "m", "tag_fg": "#000000", "tag_bg": "#7C68EE"}}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["tag", "create", "--space", "s1", "--name", "t"])
        .assert()
        .success();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_tag_create",
        json!({"space_id": "s1", "name": "m", "tag_fg": "#000000"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 6. Tag update always sends name, fg_color, bg_color ────────────────

async fn mount_tag_list(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/space/s1/tag"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tags": [
                {"name": "other", "tag_fg": "#999999", "tag_bg": "#888888"},
                {"name": "old", "tag_fg": "#aaaaaa", "tag_bg": "#bbbbbb"}
            ]
        })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn tag_update_fills_missing_fields_from_current_tag_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_tag_list(&server).await;
    expect(
        &server,
        "PUT",
        "/v2/space/s1/tag/old",
        json!({"tag": {"name": "old", "fg_color": "#aaaaaa", "bg_color": "#cccccc"}}),
        json!({"tag": {"name": "old"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["tag", "update", "--space", "s1", "--tag", "old"])
        .args(["--bg-color", "#cccccc"])
        .assert()
        .success();
}

#[tokio::test]
async fn tag_update_unknown_tag_fails_instead_of_recolouring_mcp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_tag_list(&server).await;
    // Case-insensitive match keeps the tag's real colours and stored name,
    // and the PUT path uses the stored spelling.
    expect(
        &server,
        "PUT",
        "/v2/space/s1/tag/old",
        json!({"tag": {"name": "old", "fg_color": "#aaaaaa", "bg_color": "#bbbbbb"}}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_tag_update",
        json!({"space_id": "s1", "tag_name": "OLD"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    // An unknown tag is an error; no PUT with default colours is sent.
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_tag_update",
        json!({"space_id": "s1", "tag_name": "missing", "name": "renamed"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    let puts = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "PUT")
        .count();
    assert_eq!(puts, 1);
}

#[tokio::test]
async fn tag_update_prefers_exact_name_match() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/space/s1/tag"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tags": [
                {"name": "Bug", "tag_fg": "#111111", "tag_bg": "#222222"},
                {"name": "bug", "tag_fg": "#333333", "tag_bg": "#444444"}
            ]
        })))
        .mount(&server)
        .await;
    expect(
        &server,
        "PUT",
        "/v2/space/s1/tag/bug",
        json!({"tag": {"name": "bug", "fg_color": "#ffffff", "bg_color": "#444444"}}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["tag", "update", "--space", "s1", "--tag", "bug"])
        .args(["--fg-color", "#ffffff"])
        .assert()
        .success();
}

#[tokio::test]
async fn tag_update_case_insensitive_match_uses_stored_name_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_tag_list(&server).await;
    expect(
        &server,
        "PUT",
        "/v2/space/s1/tag/old",
        json!({"tag": {"name": "old", "fg_color": "#aaaaaa", "bg_color": "#bbbbbb"}}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["tag", "update", "--space", "s1", "--tag", "OLD"])
        .assert()
        .success();
}

#[tokio::test]
async fn tag_update_unknown_tag_fails_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_tag_list(&server).await;
    clickup(dir.path(), &server)
        .args(["tag", "update", "--space", "s1", "--tag", "missing"])
        .args(["--name", "renamed"])
        .assert()
        .code(1);
    let puts = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "PUT")
        .count();
    assert_eq!(puts, 0);
}

#[tokio::test]
async fn tag_update_with_both_colours_skips_lookup() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/space/s1/tag/old",
        json!({"tag": {"name": "new", "fg_color": "#111111", "bg_color": "#222222"}}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args([
            "tag", "update", "--space", "s1", "--tag", "old", "--name", "new",
        ])
        .args(["--fg-color", "#111111", "--bg-color", "#222222"])
        .assert()
        .success();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

// ── 7./8. Task assignees ───────────────────────────────────────────────

#[tokio::test]
async fn task_update_always_sends_add_and_rem() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/task/t1",
        json!({"assignees": {"add": [7], "rem": []}}),
        json!({"id": "t1"}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/task/t2",
        json!({"assignees": {"add": [], "rem": [8, 9]}}),
        json!({"id": "t2"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["task", "update", "t1", "--add-assignee", "7"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args([
            "task",
            "update",
            "t2",
            "--rem-assignee",
            "8",
            "--rem-assignee",
            "9",
        ])
        .assert()
        .success();
}

#[tokio::test]
async fn task_create_and_update_reject_non_numeric_assignee() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args([
            "task",
            "create",
            "--list",
            "L1",
            "--name",
            "n",
            "--assignee",
            "alice",
        ])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args([
            "task",
            "update",
            "t1",
            "--add-assignee",
            "7",
            "--rem-assignee",
            "bob",
        ])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn task_create_sends_integer_assignees() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/list/L1/task",
        json!({"name": "n", "assignees": [7, 8]}),
        json!({"id": "t"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["task", "create", "--list", "L1", "--name", "n"])
        .args(["--assignee", "7", "--assignee", "8"])
        .assert()
        .success();
}

// ── 9. Task link/unlink normalise explicit ids ─────────────────────────

#[tokio::test]
async fn task_link_and_unlink_parse_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({})).await;
    clickup(dir.path(), &server)
        .args(["task", "link", "CU-abc", "CU-def"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["task", "unlink", "PROJ-1", "PROJ-2"])
        .assert()
        .success();
    assert_eq!(
        raw_requests(&server).await,
        vec![
            ("POST".into(), "/v2/task/abc/link/def".into(), None),
            (
                "DELETE".into(),
                "/v2/task/PROJ-1/link/PROJ-2".into(),
                Some("custom_task_ids=true&team_id=99".into())
            ),
        ]
    );
}

#[tokio::test]
async fn task_link_encodes_path_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({})).await;
    clickup(dir.path(), &server)
        .args(["task", "link", "a#b", "c/d"])
        .assert()
        .success();
    assert_eq!(
        raw_requests(&server).await,
        vec![("POST".into(), "/v2/task/a%23b/link/c%2Fd".into(), None)]
    );
}

#[tokio::test]
async fn mcp_task_link_and_unlink_parse_links_to_like_the_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({})).await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_link",
        json!({"task_id": "CU-abc", "links_to": "CU-def"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_unlink",
        json!({"task_id": "PROJ-1", "links_to": "PROJ-2"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert_eq!(
        raw_requests(&server).await,
        vec![
            ("POST".into(), "/v2/task/abc/link/def".into(), None),
            (
                "DELETE".into(),
                "/v2/task/PROJ-1/link/PROJ-2".into(),
                Some("custom_task_ids=true&team_id=99".into())
            ),
        ]
    );

    // A custom/regular mix is a tool error and sends nothing.
    let server2 = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server2,
        "clickup_task_link",
        json!({"task_id": "PROJ-1", "links_to": "abc"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server2).await;
}

#[tokio::test]
async fn task_link_rejects_mixed_custom_and_regular_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["task", "link", "PROJ-1", "abc"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── 10. time-in-status normalises explicit ids ─────────────────────────

#[tokio::test]
async fn time_in_status_single_ids_are_parsed() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({})).await;
    clickup(dir.path(), &server)
        .args(["task", "time-in-status", "CU-abc"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["task", "time-in-status", "PROJ-42"])
        .assert()
        .success();
    assert_eq!(
        raw_requests(&server).await,
        vec![
            ("GET".into(), "/v2/task/abc/time_in_status".into(), None),
            (
                "GET".into(),
                "/v2/task/PROJ-42/time_in_status".into(),
                Some("custom_task_ids=true&team_id=99".into())
            ),
        ]
    );
}

#[tokio::test]
async fn time_in_status_bulk_ids_are_parsed_and_encoded() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({})).await;
    clickup(dir.path(), &server)
        .args(["task", "time-in-status", "CU-abc", "d&e"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["task", "time-in-status", "PROJ-1", "PROJ-2"])
        .assert()
        .success();
    let bulk = "/v2/task/bulk_time_in_status/task_ids".to_string();
    assert_eq!(
        raw_requests(&server).await,
        vec![
            (
                "GET".into(),
                bulk.clone(),
                Some("task_ids=abc&task_ids=d%26e".into())
            ),
            (
                "GET".into(),
                bulk,
                Some("task_ids=PROJ-1&task_ids=PROJ-2&custom_task_ids=true&team_id=99".into())
            ),
        ]
    );
}

#[tokio::test]
async fn time_in_status_bulk_rejects_mixed_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["task", "time-in-status", "PROJ-1", "abc"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── 11./12. Goals ──────────────────────────────────────────────────────

#[tokio::test]
async fn goal_create_sends_spec_body_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/goal",
        json!({"name": "G", "due_date": 1735689600000_i64, "description": "",
               "multiple_owners": false, "owners": [], "color": "#32a852"}),
        json!({"goal": {"id": "g1"}}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/team/99/goal",
        json!({"name": "H", "due_date": 1735689600000_i64, "description": "d",
               "multiple_owners": true, "owners": [7, 8], "color": "#000000"}),
        json!({"goal": {"id": "g2"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args([
            "goal",
            "create",
            "--name",
            "G",
            "--due-date",
            "1735689600000",
        ])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args([
            "goal",
            "create",
            "--name",
            "H",
            "--due-date",
            "1735689600000",
        ])
        .args(["--description", "d", "--color", "#000000"])
        .args(["--owner", "7", "--owner", "8"])
        .assert()
        .success();
}

#[tokio::test]
async fn goal_create_and_update_reject_bad_input_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args([
            "goal",
            "create",
            "--name",
            "G",
            "--due-date",
            "1735689600000",
        ])
        .args(["--owner", "alice"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args(["goal", "create", "--name", "G", "--due-date", "next week"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args(["goal", "update", "g1", "--add-owner", "bob"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args(["goal", "update", "g1", "--due-date", "soon"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

/// A goal as GET /v2/goal/{id} returns it (due_date is a string).
fn current_goal() -> Value {
    json!({"goal": {"id": "g1", "name": "G", "due_date": "1700000000000",
                    "description": "d", "color": "#32a852", "owners": []}})
}

#[tokio::test]
async fn goal_update_sends_integers_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/goal/g1", current_goal()).await;
    expect(
        &server,
        "PUT",
        "/v2/goal/g1",
        json!({"name": "G", "due_date": 1735689600000_i64, "description": "d",
               "color": "#32a852", "add_owners": [7], "rem_owners": [8, 9]}),
        json!({"goal": {"id": "g1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["goal", "update", "g1", "--due-date", "1735689600000"])
        .args(["--add-owner", "7", "--rem-owner", "8", "--rem-owner", "9"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_goal_create_defaults_required_fields() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/goal",
        json!({"name": "G", "due_date": 1, "description": "", "multiple_owners": false,
               "owners": [], "color": "#32a852"}),
        json!({"goal": {"id": "g1"}}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/team/99/goal",
        json!({"name": "H", "due_date": 1, "description": "d", "multiple_owners": true,
               "owners": [7, 8], "color": "#abcdef"}),
        json!({"goal": {"id": "g2"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_create",
        json!({"name": "G", "due_date": 1}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_create",
        json!({"name": "H", "due_date": 1, "description": "d", "color": "#abcdef",
               "owner_ids": [7, 8]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_goal_create_and_update_kr_require_spec_fields() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_create",
        json!({"name": "G"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_update_kr",
        json!({"kr_id": "k1", "note": "n"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_goal_update_sends_color_and_owners() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    get_returns(&server, "/v2/goal/g1", current_goal()).await;
    expect(
        &server,
        "PUT",
        "/v2/goal/g1",
        json!({"name": "G", "due_date": 1700000000000_i64, "description": "d",
               "color": "#abcdef", "add_owners": [7], "rem_owners": [8]}),
        json!({"goal": {"id": "g1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_update",
        json!({"goal_id": "g1", "color": "#abcdef", "add_owners": [7], "rem_owners": [8]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 13./14. Key results ────────────────────────────────────────────────

#[tokio::test]
async fn key_result_create_sends_spec_body_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/goal/g1/key_result",
        json!({"name": "K", "owners": [], "type": "number", "steps_start": 0,
               "steps_end": 10, "unit": "", "task_ids": [], "list_ids": []}),
        json!({"key_result": {"id": "k1"}}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/goal/g1/key_result",
        json!({"name": "A", "owners": [7, 8], "type": "automatic", "steps_start": 0,
               "steps_end": 1, "unit": "tasks", "task_ids": ["t1", "t2"],
               "list_ids": ["l1"]}),
        json!({"key_result": {"id": "k2"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["goal", "add-kr", "g1", "--name", "K", "--type", "number"])
        .args(["--steps-start", "0", "--steps-end", "10"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["goal", "add-kr", "g1", "--name", "A", "--type", "automatic"])
        .args(["--steps-start", "0", "--steps-end", "1", "--unit", "tasks"])
        .args(["--owner", "7", "--owner", "8"])
        .args(["--task-id", "t1", "--task-id", "t2", "--list-id", "l1"])
        .assert()
        .success();
}

#[tokio::test]
async fn key_result_create_rejects_non_numeric_owner() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["goal", "add-kr", "g1", "--name", "K", "--type", "number"])
        .args([
            "--steps-start",
            "0",
            "--steps-end",
            "10",
            "--owner",
            "alice",
        ])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_key_result_create_sends_integer_steps_and_defaults() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/goal/g1/key_result",
        json!({"name": "K", "owners": [], "type": "number", "steps_start": 0,
               "steps_end": 10, "unit": "", "task_ids": [], "list_ids": []}),
        json!({"key_result": {"id": "k1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_add_kr",
        json!({"goal_id": "g1", "name": "K", "type": "number", "steps_start": 0,
               "steps_end": 10.0}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let reqs = server.received_requests().await.unwrap();
    // Serialised as integers, not 0.0 / 10.0.
    let raw = String::from_utf8(reqs[0].body.clone()).unwrap();
    assert!(
        raw.contains("\"steps_end\":10") && !raw.contains("10.0"),
        "{raw}"
    );
}

#[tokio::test]
async fn mcp_key_result_create_rejects_fractional_steps() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_add_kr",
        json!({"goal_id": "g1", "name": "K", "type": "number", "steps_start": 0,
               "steps_end": 1.5}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

#[tokio::test]
async fn key_result_update_always_sends_note_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/key_result/k1",
        json!({"steps_current": 5, "note": ""}),
        json!({"key_result": {"id": "k1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["goal", "update-kr", "k1", "--steps-current", "5"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_key_result_update_sends_integer_and_note() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/key_result/k1",
        json!({"steps_current": 5, "note": "halfway"}),
        json!({"key_result": {"id": "k1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_goal_update_kr",
        json!({"kr_id": "k1", "steps_current": 5.0, "note": "halfway"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let raw = String::from_utf8(server.received_requests().await.unwrap()[0].body.clone()).unwrap();
    assert!(
        raw.contains("\"steps_current\":5") && !raw.contains("5.0"),
        "{raw}"
    );

    let server2 = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server2,
        "clickup_goal_update_kr",
        json!({"kr_id": "k1", "steps_current": 2.5}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server2).await;
}

// ── 15. Checklist update-item ──────────────────────────────────────────

#[tokio::test]
async fn checklist_update_item_can_send_resolved_false() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    answer_all(&server, json!({"checklist": {"id": "c1"}})).await;
    clickup(dir.path(), &server)
        .args(["checklist", "update-item", "c1", "i1", "--resolved=false"])
        .assert()
        .success();
    assert_eq!(only_request_body(&server).await, json!({"resolved": false}));

    // A bare --resolved before the positionals must not swallow the id.
    let server = MockServer::start().await;
    answer_all(&server, json!({"checklist": {"id": "c1"}})).await;
    clickup(dir.path(), &server)
        .args(["checklist", "update-item", "--resolved", "c1", "i1"])
        .assert()
        .success();
    assert_eq!(only_request_body(&server).await, json!({"resolved": true}));

    let server = MockServer::start().await;
    answer_all(&server, json!({"checklist": {"id": "c1"}})).await;
    clickup(dir.path(), &server)
        .args(["checklist", "update-item", "c1", "i1", "--resolved"])
        .assert()
        .success();
    assert_eq!(only_request_body(&server).await, json!({"resolved": true}));

    let server = MockServer::start().await;
    answer_all(&server, json!({"checklist": {"id": "c1"}})).await;
    clickup(dir.path(), &server)
        .args(["checklist", "update-item", "c1", "i1", "--name", "n"])
        .assert()
        .success();
    assert_eq!(only_request_body(&server).await, json!({"name": "n"}));
}

#[tokio::test]
async fn mcp_checklist_update_item_sends_parent() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/checklist/c1/checklist_item/i1",
        json!({"parent": "i0", "resolved": false}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_checklist_update_item",
        json!({"checklist_id": "c1", "item_id": "i1", "parent": "i0", "resolved": false}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 16. Users ──────────────────────────────────────────────────────────

/// A member as GET /v2/team/{ws}/user/{id} returns it (role 3 = member).
fn current_user() -> Value {
    json!({"member": {"user": {"id": 1, "username": "U", "role": 3,
                               "custom_role": {"id": 42, "name": "r"}}}})
}

#[tokio::test]
async fn user_invite_and_update_send_integer_custom_role_cli() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/user",
        json!({"email": "a@b.c", "admin": false, "custom_role_id": 42}),
        json!({"member": {"user": {"id": 1}}}),
    )
    .await;
    get_returns(&server, "/v2/team/99/user/1", current_user()).await;
    expect(
        &server,
        "PUT",
        "/v2/team/99/user/1",
        json!({"username": "U", "admin": false, "custom_role_id": 43}),
        json!({"member": {"user": {"id": 1}}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args([
            "user",
            "invite",
            "--email",
            "a@b.c",
            "--custom-role-id",
            "42",
        ])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["user", "update", "1", "--custom-role-id", "43"])
        .assert()
        .success();
}

#[tokio::test]
async fn user_invite_rejects_non_numeric_custom_role() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args([
            "user",
            "invite",
            "--email",
            "a@b.c",
            "--custom-role-id",
            "admin",
        ])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_user_invite_defaults_admin_and_sends_custom_role() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/user",
        json!({"email": "a@b.c", "admin": false}),
        json!({"member": {"user": {"id": 1}}}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/team/99/user",
        json!({"email": "d@e.f", "admin": true, "custom_role_id": 42}),
        json!({"member": {"user": {"id": 2}}}),
    )
    .await;
    get_returns(&server, "/v2/team/99/user/1", current_user()).await;
    expect(
        &server,
        "PUT",
        "/v2/team/99/user/1",
        json!({"username": "U", "admin": false, "custom_role_id": 43}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_user_invite",
        json!({"email": "a@b.c"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_user_invite",
        json!({"email": "d@e.f", "admin": true, "custom_role_id": 42}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_user_update",
        json!({"user_id": 1, "custom_role_id": 43}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 17. Group create ───────────────────────────────────────────────────

#[tokio::test]
async fn mcp_group_create_always_sends_members() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/group",
        json!({"name": "G", "members": []}),
        json!({"id": "g1"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_group_create",
        json!({"name": "G"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 18. Guests ─────────────────────────────────────────────────────────

#[tokio::test]
async fn mcp_guest_invite_and_update_send_custom_role() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/guest",
        json!({"email": "a@b.c", "custom_role_id": 42}),
        json!({"guest": {"user": {"id": 1}}}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/team/99/guest/1",
        json!({"custom_role_id": 43}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_guest_invite",
        json!({"email": "a@b.c", "custom_role_id": 42}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_guest_update",
        json!({"guest_id": 1, "custom_role_id": 43}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let server2 = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server2,
        "clickup_guest_update",
        json!({"guest_id": 1, "custom_role_id": "admin"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server2).await;
}
