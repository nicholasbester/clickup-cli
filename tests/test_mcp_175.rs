//! #175: MCP server protocol conformance and argument checks.
//!
//! - an id-less request (a notification) is never executed or answered;
//! - `ping` answers `{}`; `initialize` negotiates `protocolVersion`;
//! - a line with invalid UTF-8 or JSON is a parse error, not the end;
//! - tool arguments are checked against the tool's input schema;
//! - the `safe` profile hides overwrite / escalate / off-host tools;
//! - comment and field tools cover lists, views, folders, spaces and the
//!   workspace;
//! - profile and filter errors carry no "run setup" hint.

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `clickup-cli` isolated from the developer's real config and env: HOME,
/// XDG_CONFIG_HOME and CLICKUP_CONFIG point into `dir`.
fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_175")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .env_remove("CLICKUP_MCP_DRY_RUN")
        .env_remove("CLICKUP_MCP_READ_ONLY")
        .env_remove("CLICKUP_MCP_PROFILE")
        .env_remove("CLICKUP_MCP_GROUPS")
        .env_remove("CLICKUP_MCP_EXCLUDE_GROUPS")
        .env_remove("CLICKUP_MCP_TOOLS")
        .env_remove("CLICKUP_MCP_EXCLUDE_TOOLS");
    cmd
}

/// Feed raw bytes to `mcp serve <extra>`; return (exit code, stdout lines
/// parsed as JSON, stderr).
fn serve_raw(
    dir: &Path,
    server: &MockServer,
    extra: &[&str],
    input: Vec<u8>,
) -> (Option<i32>, Vec<Value>, String) {
    let out = clickup(dir, server)
        .args(["mcp", "serve"])
        .args(extra)
        .write_stdin(input)
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON: {l:?} ({e})")))
        .collect();
    (
        out.status.code(),
        lines,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn serve(dir: &Path, server: &MockServer, extra: &[&str], msgs: &[Value]) -> Vec<Value> {
    let input: String = msgs.iter().map(|m| format!("{m}\n")).collect();
    let (code, lines, stderr) = serve_raw(dir, server, extra, input.into_bytes());
    assert_eq!(code, Some(0), "stderr: {stderr}");
    lines
}

fn call(id: u64, tool: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
           "params": {"name": tool, "arguments": args}})
}

fn ping(id: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "ping"})
}

fn text_of(rpc: &Value) -> String {
    rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text result: {rpc}"))
        .to_string()
}

async fn mount(server: &MockServer, verb: &str, endpoint: &str, reply: Value, times: u64) {
    Mock::given(method(verb))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .expect(times)
        .mount(server)
        .await;
}

async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap_or(Value::Null))
        .collect()
}

// ── Notifications ────────────────────────────────────────────────────────────

#[tokio::test]
async fn id_less_task_delete_is_neither_executed_nor_answered() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "DELETE", "/v2/task/9001", json!({}), 0).await;

    let notification = json!({"jsonrpc": "2.0", "method": "tools/call",
        "params": {"name": "clickup_task_delete", "arguments": {"task_id": "9001"}}});
    let lines = serve(dir.path(), &server, &[], &[notification]);

    assert!(lines.is_empty(), "a notification got an answer: {lines:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn null_id_tool_call_is_rejected_without_running() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "DELETE", "/v2/task/9001", json!({}), 0).await;

    let req = json!({"jsonrpc": "2.0", "id": null, "method": "tools/call",
        "params": {"name": "clickup_task_delete", "arguments": {"task_id": "9001"}}});
    let lines = serve(dir.path(), &server, &[], &[req, ping(2)]);

    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["error"]["code"], json!(-32600), "{lines:?}");
    assert_eq!(lines[1]["id"], json!(2));
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── ping / initialize ────────────────────────────────────────────────────────

#[tokio::test]
async fn ping_returns_empty_result() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let lines = serve(dir.path(), &server, &[], &[ping(7)]);
    assert_eq!(
        lines,
        vec![json!({"jsonrpc": "2.0", "id": 7, "result": {}})]
    );
}

fn initialize(id: u64, version: Option<&str>) -> Value {
    let mut params = json!({"capabilities": {}, "clientInfo": {"name": "t", "version": "1"}});
    if let Some(v) = version {
        params["protocolVersion"] = json!(v);
    }
    json!({"jsonrpc": "2.0", "id": id, "method": "initialize", "params": params})
}

#[tokio::test]
async fn initialize_negotiates_protocol_version() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let lines = serve(
        dir.path(),
        &server,
        &[],
        &[
            initialize(1, Some("1999-01-01")),
            initialize(2, Some("2024-11-05")),
            initialize(3, Some("2025-06-18")),
            initialize(4, None),
        ],
    );
    let versions: Vec<&Value> = lines
        .iter()
        .map(|l| &l["result"]["protocolVersion"])
        .collect();
    assert_eq!(
        versions,
        vec![
            &json!("2025-06-18"),
            &json!("2024-11-05"),
            &json!("2025-06-18"),
            &json!("2025-06-18"),
        ]
    );
}

// ── Parse errors ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn invalid_utf8_line_is_a_parse_error_and_server_keeps_running() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\xff\xfe\"}\n".to_vec();
    input.extend_from_slice(b"not json at all\n");
    input.extend_from_slice(format!("{}\n", ping(3)).as_bytes());

    let (code, lines, stderr) = serve_raw(dir.path(), &server, &[], input);

    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert!(!stderr.contains("setup"), "stderr: {stderr}");
    assert_eq!(lines.len(), 3, "{lines:?}");
    for parse_error in &lines[..2] {
        assert_eq!(parse_error["id"], Value::Null, "{parse_error}");
        assert_eq!(parse_error["error"]["code"], json!(-32700), "{parse_error}");
    }
    assert_eq!(lines[2], json!({"jsonrpc": "2.0", "id": 3, "result": {}}));
}

// ── Argument validation ──────────────────────────────────────────────────────

#[tokio::test]
async fn mistyped_arguments_are_rejected_without_a_request() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let cases = [
        // team_id must be a string: a number used to fall back to the
        // default workspace.
        ("clickup_space_list", json!({"team_id": 42}), "team_id"),
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "priority": 2.5}),
            "priority",
        ),
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "priority": "high"}),
            "priority",
        ),
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "due_date": "2025-01-01"}),
            "due_date",
        ),
        // Larger than i64: the handler would drop it, so it is an error.
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "due_date": 18446744073709551615u64}),
            "due_date",
        ),
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "assignees": "7"}),
            "assignees",
        ),
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "assignees": ["seven"]}),
            "assignees[0]",
        ),
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "assignees": [7, true]}),
            "assignees[1]",
        ),
        (
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "assignees": [{"id": 7}]}),
            "assignees[0]",
        ),
        // Nested: a property of an object inside an array.
        (
            "clickup_acl_update",
            json!({"object_type": "list", "object_id": "9001",
                   "entries": [{"kind": "user", "id": 5}]}),
            "entries[0].id",
        ),
        (
            "clickup_task_replace_estimates",
            json!({"task_id": "9001", "estimates": [{"assignee": 9003, "time": "soon"}]}),
            "estimates[0].time",
        ),
        // additionalProperties: every map value must be an integer.
        (
            "clickup_folder_move",
            json!({"folder_id": "9001", "space_id": "9002", "custom_type_map": {"1": "x"}}),
            "custom_type_map.1",
        ),
        ("clickup_task_get", json!({"task_id": true}), "task_id"),
        ("clickup_task_get", json!("9001"), "arguments"),
    ];
    let msgs: Vec<Value> = cases
        .iter()
        .enumerate()
        .map(|(i, (tool, args, _))| call(i as u64 + 1, tool, args.clone()))
        .collect();
    let lines = serve(dir.path(), &server, &[], &msgs);

    assert_eq!(lines.len(), cases.len(), "{lines:?}");
    for (line, (tool, _, field)) in lines.iter().zip(cases.iter()) {
        assert_eq!(line["result"]["isError"], json!(true), "{tool}: {line}");
        let text = text_of(line);
        assert!(text.contains("invalid arguments"), "{tool}: {text}");
        assert!(text.contains(field), "{tool}: {text}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn whole_number_float_is_sent_as_integer() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/list/9001/task",
        json!({"id": "t1"}),
        1,
    )
    .await;

    let lines = serve(
        dir.path(),
        &server,
        &[],
        &[call(
            1,
            "clickup_task_create",
            json!({"list_id": "9001", "name": "n", "priority": 2.0, "due_date": 1735689600000.0}),
        )],
    );
    assert_ne!(lines[0]["result"]["isError"], json!(true), "{lines:?}");
    let body = &bodies(&server).await[0];
    assert_eq!(body["priority"], json!(2), "{body}");
    assert_eq!(body["due_date"], json!(1735689600000i64), "{body}");
}

#[tokio::test]
async fn documented_lenient_types_still_pass() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v3/workspaces/9001/chat/channels/direct_message",
        json!({"data": {"id": "dm1"}}),
        1,
    )
    .await;
    mount(
        &server,
        "POST",
        "/v2/team/9001/webhook",
        json!({"id": "w1"}),
        1,
    )
    .await;

    let lines = serve(
        dir.path(),
        &server,
        &[],
        &[
            // chat_dm accepts numeric user ids (#161).
            call(1, "clickup_chat_dm", json!({"user_ids": [7, "8"]})),
            // webhook scope ids accept a number or a numeric string (#161).
            call(
                2,
                "clickup_webhook_create",
                json!({"endpoint": "https://example.invalid/h", "events": ["*"], "space_id": "9002"}),
            ),
            // Null counts as omitted.
            call(
                3,
                "clickup_task_get",
                json!({"task_id": "9001", "subtasks": null}),
            ),
        ],
    );
    assert_ne!(lines[0]["result"]["isError"], json!(true), "{lines:?}");
    assert_ne!(lines[1]["result"]["isError"], json!(true), "{lines:?}");
    // task_get with a null optional argument passes validation (the mock
    // has no task route, so the request itself fails with a 404).
    assert!(
        !text_of(&lines[2]).contains("invalid arguments"),
        "{lines:?}"
    );
    let sent = bodies(&server).await;
    assert_eq!(sent[0]["user_ids"], json!(["7", "8"]));
    assert_eq!(sent[1]["space_id"], json!(9002));
}

// ── safe profile ─────────────────────────────────────────────────────────────

const SAFE_HIDDEN: &[&str] = &[
    "clickup_doc_edit_page",
    "clickup_task_replace_estimates",
    "clickup_acl_update",
    "clickup_user_invite",
    "clickup_user_update",
    "clickup_guest_invite",
    "clickup_guest_update",
    "clickup_guest_share_task",
    "clickup_guest_share_list",
    "clickup_guest_share_folder",
    "clickup_webhook_create",
    "clickup_webhook_update",
    "clickup_attachment_upload",
    "clickup_attachment_entity_upload",
    "clickup_doc_embed_image",
    "clickup_auth_oauth_token",
];

#[tokio::test]
async fn safe_profile_hides_overwrite_escalate_and_off_host_tools() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut msgs = vec![json!({"jsonrpc": "2.0", "id": 0, "method": "tools/list"})];
    msgs.push(call(
        1,
        "clickup_acl_update",
        json!({"object_type": "list", "object_id": "9001", "private": true}),
    ));
    let lines = serve(dir.path(), &server, &["--profile", "safe"], &msgs);

    let names: Vec<&str> = lines[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 109, "safe tool count changed");
    for hidden in SAFE_HIDDEN {
        assert!(!names.contains(hidden), "{hidden} is still in safe");
    }
    // Ordinary writes stay.
    for kept in [
        "clickup_task_create",
        "clickup_task_update",
        "clickup_comment_create",
        "clickup_doc_add_page",
    ] {
        assert!(names.contains(&kept), "{kept} missing from safe");
    }
    assert_eq!(lines[1]["error"]["code"], json!(-32601), "{}", lines[1]);
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── Comment and field parity ─────────────────────────────────────────────────

#[tokio::test]
async fn comment_tools_reach_lists_and_views() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"teams": []})))
        .mount(&server)
        .await;
    let comments = json!({"comments": [{"id": "c1", "comment_text": "hi"}]});
    mount(&server, "GET", "/v2/list/9001/comment", comments.clone(), 1).await;
    mount(&server, "GET", "/v2/view/9002/comment", comments, 1).await;
    mount(
        &server,
        "POST",
        "/v2/list/9001/comment",
        json!({"id": "c2"}),
        1,
    )
    .await;
    mount(
        &server,
        "POST",
        "/v2/view/9002/comment",
        json!({"id": "c3"}),
        1,
    )
    .await;

    let lines = serve(
        dir.path(),
        &server,
        &[],
        &[
            call(1, "clickup_comment_list", json!({"list_id": "9001"})),
            call(2, "clickup_comment_list", json!({"view_id": "9002"})),
            call(
                3,
                "clickup_comment_create",
                json!({"list_id": "9001", "text": "hello", "assignee": 9003}),
            ),
            call(
                4,
                "clickup_comment_create",
                json!({"view_id": "9002", "text": "hello"}),
            ),
            // Not exactly one target / an assignee on a view: refused.
            call(5, "clickup_comment_list", json!({})),
            call(
                6,
                "clickup_comment_list",
                json!({"task_id": "9004", "list_id": "9001"}),
            ),
            call(
                7,
                "clickup_comment_create",
                json!({"view_id": "9002", "text": "x", "assignee": 9003}),
            ),
        ],
    );
    assert_eq!(lines.len(), 7, "{lines:?}");
    for ok in &lines[..4] {
        assert_ne!(ok["result"]["isError"], json!(true), "{ok}");
    }
    for err in &lines[4..] {
        assert_eq!(err["result"]["isError"], json!(true), "{err}");
    }
    let posts: Vec<Value> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0]["assignee"], json!(9003));
    assert_eq!(posts[0]["notify_all"], json!(false));
    assert!(posts[1].get("assignee").is_none(), "{}", posts[1]);
}

#[tokio::test]
async fn field_list_reaches_folder_space_and_workspace() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let fields = json!({"fields": [{"id": "f1", "name": "Points", "type": "number"}]});
    for endpoint in [
        "/v2/list/9001/field",
        "/v2/folder/9002/field",
        "/v2/space/9003/field",
        "/v2/team/9001/field",
    ] {
        mount(&server, "GET", endpoint, fields.clone(), 1).await;
    }

    let lines = serve(
        dir.path(),
        &server,
        &[],
        &[
            call(1, "clickup_field_list", json!({"list_id": "9001"})),
            call(2, "clickup_field_list", json!({"folder_id": "9002"})),
            call(3, "clickup_field_list", json!({"space_id": "9003"})),
            call(4, "clickup_field_list", json!({"workspace_level": true})),
            call(5, "clickup_field_list", json!({})),
            call(
                6,
                "clickup_field_list",
                json!({"list_id": "9001", "space_id": "9003"}),
            ),
        ],
    );
    assert_eq!(lines.len(), 6, "{lines:?}");
    for ok in &lines[..4] {
        assert_ne!(ok["result"]["isError"], json!(true), "{ok}");
        assert!(text_of(ok).contains("f1"), "{ok}");
    }
    for err in &lines[4..] {
        assert_eq!(err["result"]["isError"], json!(true), "{err}");
        assert!(text_of(err).contains("exactly one"), "{err}");
    }
}

// ── Startup errors ───────────────────────────────────────────────────────────

#[tokio::test]
async fn profile_and_filter_errors_have_no_setup_hint() {
    let server = MockServer::start().await;
    for (args, env_read_only) in [
        (vec!["--profile", "bogus"], false),
        (vec!["--groups", "nonsense"], false),
        (vec!["--tools", "clickup_nope"], false),
        (vec!["--profile", "all"], true),
    ] {
        let dir = TempDir::new().unwrap();
        let mut cmd = clickup(dir.path(), &server);
        if env_read_only {
            cmd.env("CLICKUP_READ_ONLY", "1");
        }
        let out = cmd
            .args(["mcp", "serve"])
            .args(&args)
            .write_stdin("")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(!stderr.is_empty(), "{args:?}");
        assert!(!stderr.contains("setup"), "{args:?}: {stderr}");
    }
}

// ── Round 2: coercion, additionalProperties, safe refusals, blank IDs ────────

#[tokio::test]
async fn numeric_strings_and_integers_are_coerced_losslessly() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/list/9001/task",
        json!({"id": "t1"}),
        1,
    )
    .await;
    mount(
        &server,
        "GET",
        "/v2/team/9001/task",
        json!({"tasks": [], "last_page": true}),
        1,
    )
    .await;
    mount(
        &server,
        "PUT",
        "/v2/folder/9004/position",
        json!({"id": "9004"}),
        1,
    )
    .await;

    let lines = serve(
        dir.path(),
        &server,
        &[],
        &[
            // Integer slots: a digit-only string is sent as an integer.
            call(
                1,
                "clickup_task_create",
                json!({"list_id": "9001", "name": "n", "assignees": ["812", 813], "priority": "2"}),
            ),
            // String-ID arrays: an integer is sent as a string.
            call(
                2,
                "clickup_task_search",
                json!({"assignees": [9003, "9005"]}),
            ),
            // additionalProperties normalises a whole float too.
            call(
                3,
                "clickup_folder_move",
                json!({"folder_id": "9004", "space_id": "9002", "custom_type_map": {"1": 2.0}}),
            ),
        ],
    );
    for line in &lines {
        assert_ne!(line["result"]["isError"], json!(true), "{line}");
    }
    let requests = server.received_requests().await.unwrap();
    let create = requests
        .iter()
        .find(|r| r.method.as_str() == "POST")
        .unwrap();
    let body: Value = serde_json::from_slice(&create.body).unwrap();
    assert_eq!(body["assignees"], json!([812, 813]), "{body}");
    assert_eq!(body["priority"], json!(2), "{body}");

    let search = requests
        .iter()
        .find(|r| r.method.as_str() == "GET")
        .unwrap();
    let assignees: Vec<String> = search
        .url
        .query_pairs()
        .filter(|(k, _)| k == "assignees[]")
        .map(|(_, v)| v.into_owned())
        .collect();
    assert_eq!(assignees, vec!["9003", "9005"], "{}", search.url);

    let mv = requests
        .iter()
        .find(|r| r.method.as_str() == "PUT")
        .unwrap();
    let body: Value = serde_json::from_slice(&mv.body).unwrap();
    assert_eq!(body["custom_type_map"], json!({"1": 2}), "{body}");
}

fn safe_refused_calls() -> Vec<Value> {
    vec![
        call(
            1,
            "clickup_space_update",
            json!({"space_id": "9001", "private": true}),
        ),
        call(
            2,
            "clickup_chat_channel_update",
            json!({"channel_id": "9002", "visibility": "public"}),
        ),
        call(
            3,
            "clickup_chat_channel_create",
            json!({"name": "c", "visibility": "PUBLIC"}),
        ),
        call(
            4,
            "clickup_chat_channel_create_location",
            json!({"location_type": "list", "location_id": "9003", "visibility": "PUBLIC"}),
        ),
        call(
            5,
            "clickup_chat_channel_create_location",
            json!({"location_type": "list", "location_id": "9003", "user_ids": [9004]}),
        ),
        call(
            6,
            "clickup_doc_create",
            json!({"name": "d", "visibility": "PUBLIC"}),
        ),
        call(
            7,
            "clickup_doc_create",
            json!({"name": "d", "visibility": "HIDDEN"}),
        ),
    ]
}

#[tokio::test]
async fn safe_profile_refuses_access_widening_arguments() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let lines = serve(
        dir.path(),
        &server,
        &["--profile", "safe"],
        &safe_refused_calls(),
    );
    assert_eq!(lines.len(), 7, "{lines:?}");
    for line in &lines {
        assert_eq!(line["result"]["isError"], json!(true), "{line}");
        assert!(text_of(line).contains("safe profile"), "{line}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn safe_profile_keeps_ordinary_edits_and_all_allows_widening() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let space = json!({"id": "9001", "name": "S", "private": false, "multiple_assignees": true,
                       "features": {}, "admin_can_manage": true, "color": "#000000"});
    Mock::given(method("GET"))
        .and(path("/v2/space/9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(space.clone()))
        .mount(&server)
        .await;
    mount(&server, "PUT", "/v2/space/9001", space, 2).await;

    // Renaming under safe is allowed.
    let safe = serve(
        dir.path(),
        &server,
        &["--profile", "safe"],
        &[call(
            1,
            "clickup_space_update",
            json!({"space_id": "9001", "name": "T"}),
        )],
    );
    assert_ne!(safe[0]["result"]["isError"], json!(true), "{safe:?}");
    // The refused call goes through under the default profile.
    let all = serve(
        dir.path(),
        &server,
        &[],
        &[call(
            1,
            "clickup_space_update",
            json!({"space_id": "9001", "private": true}),
        )],
    );
    assert_ne!(all[0]["result"]["isError"], json!(true), "{all:?}");
    let puts: Vec<Value> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "PUT")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[1]["private"], json!(true), "{}", puts[1]);
}

#[tokio::test]
async fn blank_ids_count_as_missing() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v2/list/9001/comment",
        json!({"comments": []}),
        1,
    )
    .await;
    mount(
        &server,
        "GET",
        "/v2/space/9003/field",
        json!({"fields": []}),
        1,
    )
    .await;

    let lines = serve(
        dir.path(),
        &server,
        &[],
        &[
            call(
                1,
                "clickup_comment_list",
                json!({"task_id": "  ", "list_id": "9001"}),
            ),
            call(2, "clickup_comment_list", json!({"list_id": " "})),
            call(
                3,
                "clickup_comment_create",
                json!({"view_id": "", "text": "x"}),
            ),
            call(
                4,
                "clickup_field_list",
                json!({"list_id": "", "space_id": "9003"}),
            ),
            call(5, "clickup_field_list", json!({"folder_id": "   "})),
        ],
    );
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_ne!(lines[0]["result"]["isError"], json!(true), "{}", lines[0]);
    assert_ne!(lines[3]["result"]["isError"], json!(true), "{}", lines[3]);
    for i in [1, 2, 4] {
        assert_eq!(lines[i]["result"]["isError"], json!(true), "{}", lines[i]);
        assert!(text_of(&lines[i]).contains("exactly one"), "{}", lines[i]);
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

// ── Batches ──────────────────────────────────────────────────────────────────

/// One stdin line per entry: a single message or a batch array.
fn lines_of(entries: &[Value]) -> Vec<u8> {
    entries
        .iter()
        .map(|m| format!("{m}\n"))
        .collect::<String>()
        .into_bytes()
}

#[tokio::test]
async fn batches_work_under_2025_03_26() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "DELETE", "/v2/task/9001", json!({}), 0).await;
    let delete_notification = json!({"jsonrpc": "2.0", "method": "tools/call",
        "params": {"name": "clickup_task_delete", "arguments": {"task_id": "9001"}}});
    let input = lines_of(&[
        initialize(1, Some("2025-03-26")),
        // Mixed: a request, an id-less delete, a mistyped call, an unknown
        // method.
        json!([
            ping(2),
            delete_notification.clone(),
            call(3, "clickup_space_list", json!({"team_id": 42})),
            {"jsonrpc": "2.0", "id": 4, "method": "nope"}
        ]),
        // Only notifications: no output line at all.
        json!([
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            delete_notification
        ]),
        json!([]),
        // initialize inside a batch is refused for that member only.
        json!([initialize(5, Some("2025-03-26")), ping(6)]),
        ping(7),
    ]);
    let (code, lines, stderr) = serve_raw(dir.path(), &server, &[], input);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(lines[0]["result"]["protocolVersion"], json!("2025-03-26"));

    let mixed = lines[1]
        .as_array()
        .unwrap_or_else(|| panic!("{}", lines[1]));
    let ids: Vec<&Value> = mixed.iter().map(|r| &r["id"]).collect();
    assert_eq!(ids, vec![&json!(2), &json!(3), &json!(4)], "{}", lines[1]);
    assert_eq!(mixed[0]["result"], json!({}));
    assert_eq!(mixed[1]["result"]["isError"], json!(true));
    assert_eq!(mixed[2]["error"]["code"], json!(-32601));

    // The notifications-only batch printed nothing; next is the empty batch.
    assert_eq!(lines[2]["id"], Value::Null, "{}", lines[2]);
    assert_eq!(lines[2]["error"]["code"], json!(-32600), "{}", lines[2]);

    let with_init = lines[3]
        .as_array()
        .unwrap_or_else(|| panic!("{}", lines[3]));
    assert_eq!(with_init.len(), 2, "{}", lines[3]);
    assert_eq!(with_init[0]["id"], json!(5));
    assert_eq!(with_init[0]["error"]["code"], json!(-32600));
    assert_eq!(
        with_init[1],
        json!({"jsonrpc": "2.0", "id": 6, "result": {}})
    );

    assert_eq!(lines[4]["id"], json!(7));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn batches_are_rejected_outside_2025_03_26() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let batch = json!([ping(2), ping(3)]);
    let input = lines_of(&[
        // Before initialize.
        batch.clone(),
        initialize(1, Some("2025-06-18")),
        batch,
    ]);
    let (code, lines, stderr) = serve_raw(dir.path(), &server, &[], input);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(lines.len(), 3, "{lines:?}");
    for rejected in [&lines[0], &lines[2]] {
        assert!(rejected.is_object(), "one error, not an array: {rejected}");
        assert_eq!(rejected["id"], Value::Null, "{rejected}");
        assert_eq!(rejected["error"]["code"], json!(-32600), "{rejected}");
    }
}
