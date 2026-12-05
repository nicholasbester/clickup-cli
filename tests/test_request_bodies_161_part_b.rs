//! Request bodies, paths and queries checked against ClickUp's OpenAPI spec
//! (issue #161, lower-impact items: time, comment, chat, doc, webhook, view,
//! role).

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "99")
        .env("CLICKUP_GIT_DETECT", "0")
        .env("TZ", "UTC")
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

/// Mount a catch-all `verb endpoint` mock (any query, any body) answered
/// with `reply`; assertions then read `received_requests()`.
async fn any(server: &MockServer, verb: &str, endpoint: &str, reply: Value) {
    Mock::given(method(verb))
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

async fn no_requests(server: &MockServer) {
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// The (path, raw query) of every request the server received, in order.
async fn requested(server: &MockServer) -> Vec<(String, String)> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            (
                r.url.path().to_string(),
                r.url.query().unwrap_or("").to_string(),
            )
        })
        .collect()
}

const NASTY_CURSOR: &str = "a+b&c=d#e";
const NASTY_ENCODED: &str = "a%2Bb%26c%3Dd%23e";

// ── 1. time create: integer start/duration ───────────────────────────────

#[tokio::test]
async fn time_create_sends_integer_start_and_duration() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/time_entries",
        json!({"start": 1798675200000_i64, "duration": 3600000, "billable": false}),
        json!({"data": {"id": "te1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "create", "--start", "1798675200000"])
        .args(["--duration", "3600000"])
        .assert()
        .success();
}

#[tokio::test]
async fn time_create_rejects_non_numeric_start_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["time", "create", "--start", "yesterday"])
        .args(["--duration", "1"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── 2. time add-tags: optional colours ───────────────────────────────────

#[tokio::test]
async fn time_add_tags_applies_colours_to_every_tag() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/time_entries/tags",
        json!({"time_entry_ids": ["te1"], "tags": [
            {"name": "a", "tag_fg": "#FFFFFF", "tag_bg": "#000000"},
            {"name": "b", "tag_fg": "#FFFFFF", "tag_bg": "#000000"},
        ]}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "add-tags", "--entry-id", "te1", "--tag", "a"])
        .args(["--tag", "b", "--tag-fg", "#FFFFFF", "--tag-bg", "#000000"])
        .assert()
        .success();
}

#[tokio::test]
async fn time_add_tags_without_colours_keeps_existing_or_defaults() {
    // #176: the spec requires tag_fg/tag_bg on every tag. An existing tag
    // keeps its colours; a new one gets white on black.
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/team/99/time_entries/tags",
        json!({"data": [{"name": "a", "tag_fg": "#111111", "tag_bg": "#222222"}]}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/team/99/time_entries/tags",
        json!({"time_entry_ids": ["te1"], "tags": [
            {"name": "a", "tag_fg": "#111111", "tag_bg": "#222222"},
            {"name": "new", "tag_fg": "#FFFFFF", "tag_bg": "#000000"},
        ]}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args([
            "time",
            "add-tags",
            "--entry-id",
            "te1",
            "--tag",
            "a",
            "--tag",
            "new",
        ])
        .assert()
        .success();
}

#[tokio::test]
async fn time_add_tags_partial_colour_fills_the_other_and_requires_a_tag() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/team/99/time_entries/tags",
        json!({"data": []}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/team/99/time_entries/tags",
        json!({"time_entry_ids": ["te1", "te2"], "tags": [
            {"name": "a", "tag_fg": "#123456", "tag_bg": "#000000"},
        ]}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_add_tags",
        json!({"entry_ids": ["te1", "te2"], "tag_names": ["a"], "tag_fg": "#123456"}),
    );
    assert!(rpc["result"]["isError"] != json!(true), "{rpc}");
    // No --tag: a usage error, nothing sent.
    clickup(dir.path(), &server)
        .args(["time", "add-tags", "--entry-id", "te1"])
        .assert()
        .code(1);
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_add_tags",
        json!({"entry_ids": ["te1"], "tag_names": []}),
    );
    assert_eq!(rpc["result"]["isError"], json!(true), "{rpc}");
    let posts = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "POST")
        .count();
    assert_eq!(posts, 1);
}

#[tokio::test]
async fn mcp_time_add_tags_applies_colours() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/time_entries/tags",
        json!({"time_entry_ids": ["te1"], "tags": [
            {"name": "a", "tag_fg": "#FFFFFF", "tag_bg": "#000000"},
        ]}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_add_tags",
        json!({"entry_ids": ["te1"], "tag_names": ["a"],
               "tag_fg": "#FFFFFF", "tag_bg": "#000000"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 3. time list: dates parsed to Unix ms ────────────────────────────────

#[tokio::test]
async fn time_list_converts_date_only_bounds_to_whole_local_days() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/team/99/time_entries",
        json!({"data": []}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "list", "--start-date", "2026-12-31"])
        .args(["--end-date", "2026-12-31"])
        .assert()
        .success();
    // TZ=UTC: 2026-12-31T00:00:00Z .. 2026-12-31T23:59:59.999Z
    assert_eq!(
        requested(&server).await,
        vec![(
            "/v2/team/99/time_entries".to_string(),
            "start_date=1798675200000&end_date=1798761599999".to_string()
        )]
    );
}

#[tokio::test]
async fn time_list_passes_ms_and_parses_datetimes() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/team/99/time_entries",
        json!({"data": []}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "list", "--start-date", "1798675200000"])
        .args(["--end-date", "2026-12-31T12:00:00Z"])
        .assert()
        .success();
    assert_eq!(
        requested(&server).await[0].1,
        "start_date=1798675200000&end_date=1798718400000"
    );
}

#[tokio::test]
async fn time_list_rejects_bad_date_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["time", "list", "--start-date", "last tuesday"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── 4. custom task IDs on time create / start / list ─────────────────────

#[tokio::test]
async fn time_create_custom_task_id_adds_query() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/team/99/time_entries"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "99"))
        .and(body_json(
            json!({"start": 1, "duration": 2, "billable": false, "tid": "PROJ-42"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["time", "create", "--start", "1", "--duration", "2"])
        .args(["--task", "PROJ-42"])
        .assert()
        .success();
}

#[tokio::test]
async fn time_start_custom_and_regular_task_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "POST",
        "/v2/team/99/time_entries/start",
        json!({"data": {}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "start", "--task", "PROJ-42"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["time", "start", "--task", "CU-abc"])
        .assert()
        .success();
    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs[0].url.query(), Some("custom_task_ids=true&team_id=99"));
    assert_eq!(
        reqs[0].body_json::<Value>().unwrap(),
        json!({"billable": false, "tid": "PROJ-42"})
    );
    assert_eq!(reqs[1].url.query(), None);
    assert_eq!(
        reqs[1].body_json::<Value>().unwrap(),
        json!({"billable": false, "tid": "abc"})
    );
}

#[tokio::test]
async fn time_list_custom_task_id_adds_query() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/team/99/time_entries",
        json!({"data": []}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["time", "list", "--task", "PROJ-42"])
        .assert()
        .success();
    assert_eq!(
        requested(&server).await[0].1,
        "task_id=PROJ-42&custom_task_ids=true&team_id=99"
    );
}

#[tokio::test]
async fn mcp_time_create_start_list_resolve_task_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "POST",
        "/v2/team/99/time_entries",
        json!({"data": {}}),
    )
    .await;
    any(
        &server,
        "POST",
        "/v2/team/99/time_entries/start",
        json!({"data": {}}),
    )
    .await;
    any(
        &server,
        "GET",
        "/v2/team/99/time_entries",
        json!({"data": []}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_create",
        json!({"start": 1, "duration": 2, "task_id": "PROJ-42"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_start",
        json!({"task_id": "CU-abc"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_time_list",
        json!({"task_id": "PROJ-42"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");

    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs[0].url.path(), "/v2/team/99/time_entries");
    assert_eq!(reqs[0].url.query(), Some("custom_task_ids=true&team_id=99"));
    assert_eq!(
        reqs[0].body_json::<Value>().unwrap(),
        json!({"start": 1, "duration": 2, "tid": "PROJ-42"})
    );
    assert_eq!(reqs[1].url.path(), "/v2/team/99/time_entries/start");
    assert_eq!(reqs[1].url.query(), None);
    assert_eq!(reqs[1].body_json::<Value>().unwrap(), json!({"tid": "abc"}));
    assert_eq!(
        reqs[2].url.query(),
        Some("task_id=PROJ-42&custom_task_ids=true&team_id=99")
    );
}

// ── 5. comment reply: notify_all ─────────────────────────────────────────

#[tokio::test]
async fn comment_reply_always_sends_notify_all() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/comment/c1/reply",
        json!({"comment_text": "hi", "notify_all": false}),
        json!({"id": "r1"}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/comment/c2/reply",
        json!({"comment_text": "hi", "notify_all": true}),
        json!({"id": "r2"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["comment", "reply", "c1", "--text", "hi"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["comment", "reply", "c2", "--text", "hi", "--notify-all"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_comment_reply_sends_notify_all() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/comment/c1/reply",
        json!({"comment_text": "hi", "notify_all": false}),
        json!({"id": "r1"}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v2/comment/c2/reply",
        json!({"comment_text": "hi", "notify_all": true}),
        json!({"id": "r2"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_comment_reply",
        json!({"comment_id": "c1", "text": "hi"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_comment_reply",
        json!({"comment_id": "c2", "text": "hi", "notify_all": true}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 6. comment update: --resolved[=true|false] ───────────────────────────

#[tokio::test]
async fn comment_update_resolved_accepts_optional_value() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/comment/c1",
        json!({"comment_text": "x", "resolved": true}),
        json!({}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/comment/c2",
        json!({"comment_text": "x", "resolved": false}),
        json!({}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/comment/c3",
        json!({"comment_text": "x"}),
        json!({}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/comment/c4",
        json!({"comment_text": "x", "resolved": true}),
        json!({}),
    )
    .await;
    expect(
        &server,
        "PUT",
        "/v2/comment/c5",
        json!({"comment_text": "x", "resolved": true}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["comment", "update", "c1", "--text", "x", "--resolved"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["comment", "update", "c2", "--text", "x", "--resolved=false"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["comment", "update", "c3", "--text", "x"])
        .assert()
        .success();
    // A bare --resolved followed by another flag still means true.
    clickup(dir.path(), &server)
        .args(["comment", "update", "c4", "--resolved", "--text", "x"])
        .assert()
        .success();
    // ...and before the positional id it does not swallow the id.
    clickup(dir.path(), &server)
        .args(["comment", "update", "--resolved", "c5", "--text", "x"])
        .assert()
        .success();
}

#[tokio::test]
async fn comment_update_resolved_rejects_non_bool() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["comment", "update", "c1", "--text", "x", "--resolved=maybe"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── 7. comment list / replies: encoded start_id ──────────────────────────

#[tokio::test]
async fn comment_list_and_replies_encode_start_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/task/t1/comment",
        json!({"comments": []}),
    )
    .await;
    any(
        &server,
        "GET",
        "/v2/comment/c1/reply",
        json!({"comments": []}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["comment", "list", "--task", "t1", "--start", "5"])
        .args(["--start-id", NASTY_CURSOR])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["comment", "replies", "c1", "--start", "5"])
        .args(["--start-id", NASTY_CURSOR])
        .assert()
        .success();
    let expected = format!("start=5&start_id={}", NASTY_ENCODED);
    let reqs = requested(&server).await;
    assert_eq!(reqs[0].1, expected);
    assert_eq!(reqs[1].1, expected);
}

#[tokio::test]
async fn mcp_comment_list_and_replies_encode_start_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/task/t1/comment",
        json!({"comments": []}),
    )
    .await;
    any(
        &server,
        "GET",
        "/v2/comment/c1/reply",
        json!({"comments": []}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_comment_list",
        json!({"task_id": "t1", "start": 5, "start_id": NASTY_CURSOR}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_comment_replies",
        json!({"comment_id": "c1", "start": 5, "start_id": NASTY_CURSOR}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let expected = format!("start=5&start_id={}", NASTY_ENCODED);
    let reqs = requested(&server).await;
    assert_eq!(reqs[0].1, expected);
    assert_eq!(reqs[1].1, expected);
}

// ── 8 + 9. chat channel topic + visibility ───────────────────────────────

#[tokio::test]
async fn chat_channel_create_sends_topic_and_uppercase_visibility() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels",
        json!({"name": "eng", "topic": "builds", "description": "CI chatter", "visibility": "PRIVATE"}),
        json!({"data": {"id": "ch1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args([
            "chat",
            "channel-create",
            "--name",
            "eng",
            "--topic",
            "builds",
        ])
        .args(["--visibility", "private", "--description", "CI chatter"])
        .assert()
        .success();
}

#[tokio::test]
async fn chat_channel_description_reads_from_file() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("desc.md"), "from a file").unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels",
        json!({"name": "eng", "description": "from a file"}),
        json!({"data": {"id": "ch1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["chat", "channel-create", "--name", "eng"])
        .args(["--description", "@desc.md"])
        .assert()
        .success();
}

#[tokio::test]
async fn chat_channel_update_sends_uppercase_visibility() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/chat/channels/ch1",
        json!({"topic": "t", "description": "d", "visibility": "PUBLIC"}),
        json!({"data": {"id": "ch1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["chat", "channel-update", "ch1", "--topic", "t"])
        .args(["--visibility", "Public", "--description", "d"])
        .assert()
        .success();
}

#[tokio::test]
async fn chat_channel_visibility_rejects_unknown_values() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["chat", "channel-create", "--name", "eng"])
        .args(["--visibility", "secret"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args(["chat", "channel-update", "ch1", "--visibility", "secret"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_chat_channel_create_and_update_send_topic_and_visibility() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels",
        json!({"name": "eng", "topic": "builds", "description": "d", "visibility": "PRIVATE"}),
        json!({"data": {"id": "ch1"}}),
    )
    .await;
    expect(
        &server,
        "PATCH",
        "/v3/workspaces/99/chat/channels/ch1",
        json!({"topic": "t2", "visibility": "PUBLIC"}),
        json!({"data": {"id": "ch1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_channel_create",
        json!({"name": "eng", "topic": "builds", "description": "d", "visibility": "private"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_channel_update",
        json!({"channel_id": "ch1", "topic": "t2", "visibility": "public"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_chat_channel_visibility_rejects_unknown_values() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_channel_create",
        json!({"name": "eng", "visibility": "secret"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_channel_update",
        json!({"channel_id": "ch1", "visibility": "secret"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

// ── 10. chat dm: user_ids are strings ────────────────────────────────────

#[tokio::test]
async fn mcp_chat_dm_sends_string_user_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels/direct_message",
        json!({"user_ids": ["7", "8"]}),
        json!({"data": {"id": "dm1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_dm",
        json!({"user_ids": [7, "8"]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_chat_dm_rejects_non_scalar_user_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_dm",
        json!({"user_ids": [{"id": 7}]}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

// ── 11. chat message-send: type enum ─────────────────────────────────────

#[tokio::test]
async fn chat_message_send_validates_type() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["chat", "message-send", "--channel", "ch1", "--text", "hi"])
        .args(["--type", "memo"])
        .assert()
        .code(1);
    no_requests(&server).await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels/ch1/messages",
        json!({"content": "hi", "type": "post"}),
        json!({"id": "m1"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["chat", "message-send", "--channel", "ch1", "--text", "hi"])
        .args(["--type", "post"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_chat_message_send_validates_type() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_message_send",
        json!({"channel_id": "ch1", "content": "hi", "type": "memo"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels/ch1/messages",
        json!({"content": "hi", "type": "message"}),
        json!({"id": "m1"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_message_send",
        json!({"channel_id": "ch1", "content": "hi"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 12. doc create: parent pair + visibility ─────────────────────────────

#[tokio::test]
async fn doc_create_sends_parent_pair_and_uppercase_visibility() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/docs",
        json!({"name": "Spec", "visibility": "HIDDEN", "parent": {"id": "123", "type": 4}}),
        json!({"id": "d1"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["doc", "create", "--name", "Spec", "--visibility", "hidden"])
        .args(["--parent-type", "space", "--parent-id", "123"])
        .assert()
        .success();
}

#[tokio::test]
async fn doc_create_numeric_parent_type_is_accepted() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/docs",
        json!({"name": "Spec", "parent": {"id": "9", "type": 12}}),
        json!({"id": "d1"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["doc", "create", "--name", "Spec"])
        .args(["--parent-type", "12", "--parent-id", "9"])
        .assert()
        .success();
}

#[tokio::test]
async fn doc_create_rejects_partial_parent_and_bad_visibility() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for extra in [
        vec!["--parent-type", "SPACE"],
        vec!["--parent-id", "123"],
        vec!["--parent-type", "galaxy", "--parent-id", "1"],
        vec!["--visibility", "everyone"],
    ] {
        clickup(dir.path(), &server)
            .args(["doc", "create", "--name", "Spec"])
            .args(&extra)
            .assert()
            .code(1);
    }
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_doc_create_validates_parent_and_visibility() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for args in [
        json!({"name": "Spec", "parent": {"id": "1"}}),
        json!({"name": "Spec", "parent": {"type": 4}}),
        json!({"name": "Spec", "parent": {"id": "1", "type": "SPACE"}}),
        json!({"name": "Spec", "parent": "123"}),
        json!({"name": "Spec", "visibility": "everyone"}),
    ] {
        let rpc = mcp_call(dir.path(), &server, "clickup_doc_create", args.clone());
        assert!(is_tool_error(&rpc), "{args} -> {rpc}");
    }
    no_requests(&server).await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/docs",
        json!({"name": "Spec", "parent": {"id": "1", "type": 5}, "visibility": "PRIVATE"}),
        json!({"id": "d1"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_doc_create",
        json!({"name": "Spec", "parent": {"id": "1", "type": 5}, "visibility": "private"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

// ── 13. doc edit-page: mode enum ─────────────────────────────────────────

#[tokio::test]
async fn doc_edit_page_rejects_unknown_mode() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["doc", "edit-page", "d1", "p1", "--content", "x"])
        .args(["--mode", "overwrite"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── 14. doc pages: endpoint + spec params ────────────────────────────────

#[tokio::test]
async fn doc_pages_uses_listing_or_pages_endpoint() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/docs/d1/page_listing",
        json!([]),
    )
    .await;
    any(&server, "GET", "/v3/workspaces/99/docs/d1/pages", json!([])).await;
    clickup(dir.path(), &server)
        .args(["doc", "pages", "d1"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["doc", "pages", "d1", "--max-depth", "2"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["doc", "pages", "d1", "--content"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["doc", "pages", "d1", "--content", "--max-depth", "1"])
        .assert()
        .success();
    let listing = "/v3/workspaces/99/docs/d1/page_listing".to_string();
    let pages = "/v3/workspaces/99/docs/d1/pages".to_string();
    assert_eq!(
        requested(&server).await,
        vec![
            (listing.clone(), String::new()),
            (listing, "max_page_depth=2".to_string()),
            (pages.clone(), String::new()),
            (pages, "max_page_depth=1".to_string()),
        ]
    );
}

#[tokio::test]
async fn mcp_doc_pages_uses_listing_or_pages_endpoint() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/docs/d1/page_listing",
        json!([{"id": "p1", "name": "One"}]),
    )
    .await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/docs/d1/pages",
        json!([{"id": "p2", "name": "Two"}]),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_doc_pages",
        json!({"doc_id": "d1"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert!(rpc.to_string().contains("p1"), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_doc_pages",
        json!({"doc_id": "d1", "content": true}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert!(rpc.to_string().contains("p2"), "{rpc}");
    assert_eq!(
        requested(&server).await,
        vec![
            (
                "/v3/workspaces/99/docs/d1/page_listing".to_string(),
                "max_page_depth=-1".to_string()
            ),
            (
                "/v3/workspaces/99/docs/d1/pages".to_string(),
                "max_page_depth=-1&content_format=text/md".to_string()
            ),
        ]
    );
}

// ── 15 + 16. webhook create integer scopes, update needs an event ────────

#[tokio::test]
async fn webhook_create_sends_integer_scope_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/webhook",
        json!({"endpoint": "https://x.test", "events": ["taskCreated"],
               "space_id": 1, "folder_id": 2, "list_id": 3, "task_id": "abc"}),
        json!({"id": "w1", "webhook": {"id": "w1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["webhook", "create", "--endpoint", "https://x.test"])
        .args(["--event", "taskCreated", "--space", "1", "--folder", "2"])
        .args(["--list", "3", "--task", "abc"])
        .assert()
        .success();
}

#[tokio::test]
async fn webhook_create_rejects_non_numeric_scope_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["webhook", "create", "--endpoint", "https://x.test"])
        .args(["--event", "taskCreated", "--list", "abc"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_webhook_create_sends_integer_scope_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/team/99/webhook",
        json!({"endpoint": "https://x.test", "events": ["*"],
               "space_id": 1, "list_id": 3, "task_id": "abc"}),
        json!({"id": "w1", "webhook": {"id": "w1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_webhook_create",
        json!({"endpoint": "https://x.test", "events": ["*"],
               "space_id": "1", "list_id": 3, "task_id": "abc"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_webhook_create_rejects_non_numeric_scope_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_webhook_create",
        json!({"endpoint": "https://x.test", "events": ["*"], "folder_id": "abc"}),
    );
    assert!(is_tool_error(&rpc), "{rpc}");
    no_requests(&server).await;
}

#[tokio::test]
async fn webhook_update_requires_an_event() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["webhook", "update", "w1", "--endpoint", "https://x.test"])
        .assert()
        .code(1);
    no_requests(&server).await;
    expect(
        &server,
        "PUT",
        "/v2/webhook/w1",
        json!({"endpoint": "https://x.test", "events": ["*"], "status": "active"}),
        json!({"id": "w1", "webhook": {"id": "w1"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["webhook", "update", "w1", "--endpoint", "https://x.test"])
        .args(["--event", "*"])
        .assert()
        .success();
}

// ── 17. MCP view create: scope allow-list ────────────────────────────────

#[tokio::test]
async fn mcp_view_create_rejects_unknown_scope() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for scope in ["task", "../team", "space/1/x"] {
        let rpc = mcp_call(
            dir.path(),
            &server,
            "clickup_view_create",
            json!({"scope": scope, "scope_id": "1", "name": "V", "type": "list"}),
        );
        assert!(is_tool_error(&rpc), "{scope}: {rpc}");
    }
    no_requests(&server).await;
}

// ── 18. v3 cursors are query-encoded ─────────────────────────────────────

#[tokio::test]
async fn cli_cursor_is_encoded_for_doc_and_chat_lists() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/docs",
        json!({"docs": []}),
    )
    .await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/chat/channels/ch1/messages",
        json!({"data": []}),
    )
    .await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/chat/channels",
        json!({"data": []}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["doc", "list", "--cursor", NASTY_CURSOR])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["chat", "message-list", "--channel", "ch1"])
        .args(["--cursor", NASTY_CURSOR])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["chat", "channel-list", "--include-closed"])
        .args(["--cursor", NASTY_CURSOR])
        .assert()
        .success();
    let reqs = requested(&server).await;
    let expected = format!("cursor={}", NASTY_ENCODED);
    assert_eq!(reqs[0].1, expected);
    assert_eq!(reqs[1].1, expected);
    assert_eq!(reqs[2].1, format!("include_closed=true&{}", expected));
}

#[tokio::test]
async fn cli_cursor_walk_encodes_server_cursors() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/99/docs"))
        .and(query_param("cursor", NASTY_CURSOR))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"docs": [{"id": "2"}]})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/99/docs"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"docs": [{"id": "1"}], "next_cursor": NASTY_CURSOR})),
        )
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["doc", "list", "--all"])
        .assert()
        .success();
    let reqs = requested(&server).await;
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[1].1, format!("cursor={}", NASTY_ENCODED));
}

#[tokio::test]
async fn mcp_cursor_is_encoded_for_doc_and_chat_lists() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/docs",
        json!({"docs": []}),
    )
    .await;
    any(
        &server,
        "GET",
        "/v3/workspaces/99/chat/channels/ch1/messages",
        json!({"data": []}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_doc_list",
        json!({"cursor": NASTY_CURSOR}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_message_list",
        json!({"channel_id": "ch1", "cursor": NASTY_CURSOR}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let reqs = requested(&server).await;
    let expected = format!("cursor={}", NASTY_ENCODED);
    assert_eq!(reqs[0].1, expected);
    assert_eq!(reqs[1].1, expected);
}

// ── 19. view list/create scope flags vs global --workspace ───────────────

#[tokio::test]
async fn view_list_and_create_accept_global_workspace_flag() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(&server, "GET", "/v2/space/1/view", json!({"views": []})).await;
    any(&server, "POST", "/v2/list/3/view", json!({"id": "v1"})).await;
    clickup(dir.path(), &server)
        .args(["view", "list", "--space", "1", "--workspace", "2"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["--workspace", "2", "view", "create", "--name", "V"])
        .args(["--type", "list", "--list", "3"])
        .assert()
        .success();
    // The old `--view-type` spelling keeps working as an alias.
    clickup(dir.path(), &server)
        .args(["view", "create", "--name", "V"])
        .args(["--view-type", "list", "--list", "3"])
        .assert()
        .success();
    let reqs = requested(&server).await;
    assert_eq!(reqs[0].0, "/v2/space/1/view");
    assert_eq!(reqs[1].0, "/v2/list/3/view");
    assert_eq!(reqs[2].0, "/v2/list/3/view");
}

#[tokio::test]
async fn view_list_scope_flags_still_conflict() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["view", "list", "--workspace-level", "--space", "1"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args(["view", "list", "--space", "1", "--list", "2"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

// ── 20. MCP role list reads custom_roles ─────────────────────────────────

#[tokio::test]
async fn mcp_role_list_reads_custom_roles() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    any(
        &server,
        "GET",
        "/v2/team/99/customroles",
        json!({"custom_roles": [{"id": 5, "name": "Reviewer"}]}),
    )
    .await;
    let rpc = mcp_call(dir.path(), &server, "clickup_role_list", json!({}));
    assert!(!is_tool_error(&rpc), "{rpc}");
    let items: Value =
        serde_json::from_str(rpc["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(items, json!([{"id": "5", "name": "Reviewer"}]));
}
