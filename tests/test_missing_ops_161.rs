//! The 13 ClickUp operations the CLI was missing (issue #161), each as a CLI
//! command and an MCP tool: method, path, query and exact JSON body are
//! checked against ClickUp's OpenAPI spec, plus local validation failures.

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
        .env("HOME", dir)
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_CLIENT_SECRET");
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

/// Mount a body-less `verb endpoint` mock expected exactly once.
async fn expect_once(server: &MockServer, verb: &str, endpoint: &str, reply: Value) {
    Mock::given(method(verb))
        .and(path(endpoint))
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

fn tool_text(rpc: &Value) -> Value {
    serde_json::from_str(rpc["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

async fn no_requests(server: &MockServer) {
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// Raw query strings of every request received, in order.
async fn queries(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.url.query().unwrap_or("").to_string())
        .collect()
}

// ── 1. auth oauth-token: POST /v2/oauth/token ─────────────────────────────

#[tokio::test]
async fn oauth_token_posts_spec_body_without_token_and_hides_secret() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/oauth/token",
        json!({"client_id": "cid", "client_secret": "s3cr3t", "code": "abc"}),
        json!({"access_token": "tok_1"}),
    )
    .await;
    let out = clickup(dir.path(), &server)
        .env_remove("CLICKUP_TOKEN")
        .args(["-q", "auth", "oauth-token", "--client-id", "cid"])
        .args(["--client-secret", "s3cr3t", "--code", "abc"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.trim(), "tok_1");
    assert!(!stdout.contains("s3cr3t"));
    assert!(!String::from_utf8(out.stderr).unwrap().contains("s3cr3t"));
    let reqs = server.received_requests().await.unwrap();
    assert!(reqs[0].headers.get("authorization").is_none());
}

#[tokio::test]
async fn oauth_token_reads_secret_from_env_and_file() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/oauth/token"))
        .and(body_json(
            json!({"client_id": "cid", "client_secret": "from-env", "code": "c"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "t"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/oauth/token"))
        .and(body_json(
            json!({"client_id": "cid", "client_secret": "from-file", "code": "c"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "t"})))
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .env("CLICKUP_CLIENT_SECRET", "from-env")
        .args(["auth", "oauth-token", "--client-id", "cid", "--code", "c"])
        .assert()
        .success();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "from-file\n").unwrap();
    clickup(dir.path(), &server)
        .args(["auth", "oauth-token", "--client-id", "cid", "--code", "c"])
        .arg("--client-secret")
        .arg(format!("@{}", secret.display()))
        .assert()
        .success();
}

#[tokio::test]
async fn oauth_token_requires_a_secret_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["auth", "oauth-token", "--client-id", "cid", "--code", "c"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args([
            "auth",
            "oauth-token",
            "--client-id",
            "cid",
            "--client-secret",
            "s",
        ])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_oauth_token_posts_spec_body_without_token() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/oauth/token",
        json!({"client_id": "cid", "client_secret": "s", "code": "abc"}),
        json!({"access_token": "tok_1"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_auth_oauth_token",
        json!({"client_id": "cid", "client_secret": "s", "code": "abc"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert_eq!(tool_text(&rpc), json!({"access_token": "tok_1"}));
    let reqs = server.received_requests().await.unwrap();
    assert!(reqs[0].headers.get("authorization").is_none());
}

#[tokio::test]
async fn mcp_oauth_token_rejects_missing_code() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_auth_oauth_token",
        json!({"client_id": "cid", "client_secret": "s"}),
    );
    assert!(is_tool_error(&rpc));
    no_requests(&server).await;
}

// ── 2. folder move: PUT /v2/folder/{id}/position ──────────────────────────

#[tokio::test]
async fn folder_move_into_parent_sends_spec_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/folder/f1/position",
        json!({"parent_folder_id": "f2", "position": 3, "custom_type_map": {"1001": 1002}}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["folder", "move", "f1", "--parent", "f2", "--position", "3"])
        .args(["--type-map", "1001:1002"])
        .assert()
        .success()
        .stdout(predicates::str::contains("Folder f1 moved"));
    assert_eq!(queries(&server).await, vec![String::new()]);
}

#[tokio::test]
async fn folder_move_to_space_sends_only_space_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/folder/f1/position",
        json!({"space_id": "s9"}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["folder", "move", "f1", "--space", "s9"])
        .assert()
        .success();
}

#[tokio::test]
async fn folder_move_validates_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for args in [
        vec!["folder", "move", "f1"],
        vec!["folder", "move", "f1", "--parent", "f2", "--space", "s9"],
        vec![
            "folder",
            "move",
            "f1",
            "--space",
            "s9",
            "--type-map",
            "1001",
        ],
        vec!["folder", "move", "f1", "--space", "s9", "--type-map", "a:b"],
        vec!["folder", "move", "f1", "--position", "-1"],
    ] {
        clickup(dir.path(), &server).args(&args).assert().code(1);
    }
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_folder_move_sends_spec_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/folder/f1/position",
        json!({"space_id": "s9", "position": 0, "custom_type_map": {"1001": 1002}}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_folder_move",
        json!({"folder_id": "f1", "space_id": "s9", "position": 0,
               "custom_type_map": {"1001": 1002}}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
}

#[tokio::test]
async fn mcp_folder_move_validates_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for args in [
        json!({"folder_id": "f1"}),
        json!({"folder_id": "f1", "parent_folder_id": "f2", "space_id": "s9"}),
        json!({"folder_id": "f1", "space_id": "s9", "custom_type_map": {"1001": "x"}}),
        json!({"folder_id": "f1", "space_id": "s9", "position": 1.5}),
    ] {
        let rpc = mcp_call(dir.path(), &server, "clickup_folder_move", args);
        assert!(is_tool_error(&rpc), "{rpc}");
    }
    no_requests(&server).await;
}

// ── 3. task merge: POST /v2/task/{id}/merge ───────────────────────────────

#[tokio::test]
async fn task_merge_sends_source_task_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/task/t1/merge",
        json!({"source_task_ids": ["t2", "t3"]}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args([
            "task", "merge", "CU-t1", "--source", "t2", "--source", "CU-t3",
        ])
        .assert()
        .success();
    assert_eq!(queries(&server).await, vec![String::new()]);
}

#[tokio::test]
async fn task_merge_validates_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for args in [
        vec!["task", "merge", "t1"],
        vec!["task", "merge", "PROJ-1", "--source", "t2"],
        vec!["task", "merge", "t1", "--source", "PROJ-2"],
        vec!["task", "merge", "t1", "--source", "t1"],
    ] {
        clickup(dir.path(), &server).args(&args).assert().code(1);
    }
    // No auto-detect: a task id in the environment is not used as the target.
    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t9")
        .args(["task", "merge", "--source", "t2"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_task_merge_sends_source_task_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/task/t1/merge",
        json!({"source_task_ids": ["t2"]}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_merge",
        json!({"task_id": "t1", "source_task_ids": ["t2"]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    for args in [
        json!({"task_id": "t1"}),
        json!({"task_id": "t1", "source_task_ids": ["PROJ-2"]}),
        json!({"task_id": "PROJ-1", "source_task_ids": ["t2"]}),
    ] {
        let rpc = mcp_call(dir.path(), &server, "clickup_task_merge", args);
        assert!(is_tool_error(&rpc), "{rpc}");
    }
}

// ── 4–7. legacy task time tracking ────────────────────────────────────────

fn tracked_time_reply() -> Value {
    json!({"data": [{
        "user": {"id": 7, "username": "Ada"},
        "time": 3600000,
        "intervals": [
            {"id": "i1", "start": "1000", "end": "2000", "time": "1000",
             "source": "clickup", "date_added": "1"},
            {"id": "i2", "start": "3000", "end": "5000", "time": "2000",
             "source": "clickup", "date_added": "2"}
        ]
    }]})
}

#[tokio::test]
async fn task_time_list_flattens_intervals() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(&server, "GET", "/v2/task/t1/time", tracked_time_reply()).await;
    clickup(dir.path(), &server)
        .args(["-q", "task", "time-list", "t1"])
        .assert()
        .success()
        .stdout("i1\ni2\n");
    assert_eq!(queries(&server).await, vec![String::new()]);
}

#[tokio::test]
async fn task_time_list_default_columns_include_user_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(&server, "GET", "/v2/task/t1/time", tracked_time_reply()).await;
    let out = clickup(dir.path(), &server)
        .args(["--output", "csv", "task", "time-list", "t1"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(
        out.lines().next().unwrap(),
        "id,user,user_id,start,end,time,source"
    );
    assert!(out.lines().nth(1).unwrap().contains(",7,"), "{out}");
}

#[tokio::test]
async fn task_time_list_custom_id_and_env_task() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/PROJ-42/time"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "99"))
        .respond_with(ResponseTemplate::new(200).set_body_json(tracked_time_reply()))
        .expect(1)
        .mount(&server)
        .await;
    expect_once(&server, "GET", "/v2/task/t5/time", json!({"data": []})).await;
    clickup(dir.path(), &server)
        .args(["task", "time-list", "PROJ-42"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t5")
        .args(["task", "time-list"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_task_time_list_returns_interval_rows() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/PROJ-42/time"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "99"))
        .respond_with(ResponseTemplate::new(200).set_body_json(tracked_time_reply()))
        .expect(1)
        .mount(&server)
        .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_time_list",
        json!({"task_id": "PROJ-42"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rows = tool_text(&rpc);
    assert_eq!(rows[0]["id"], json!("i1"));
    assert_eq!(rows[0]["user"], json!("Ada"));
    assert_eq!(rows[1]["id"], json!("i2"));
}

#[tokio::test]
async fn task_time_add_sends_required_integers() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/task/t1/time",
        json!({"start": 1798675200000_i64, "end": 1798678800000_i64, "time": 3600000}),
        json!({"id": "i9"}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["-q", "task", "time-add", "t1", "--start", "1798675200000"])
        .args(["--end", "1798678800000"])
        .assert()
        .success()
        .stdout("i9\n");
}

#[tokio::test]
async fn task_time_add_custom_id_and_explicit_time() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/PROJ-42/time"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "99"))
        .and(body_json(json!({"start": 1000, "end": 5000, "time": 1500})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "i9"})))
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args([
            "task", "time-add", "PROJ-42", "--start", "1000", "--end", "5000",
        ])
        .args(["--time", "1500"])
        .assert()
        .success();
}

#[tokio::test]
async fn task_time_add_validates_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for args in [
        vec!["task", "time-add", "t1", "--start", "5000", "--end", "1000"],
        vec!["task", "time-add", "t1", "--start", "1000"],
        vec!["task", "time-add", "t1", "--start", "x", "--end", "1"],
        vec![
            "task", "time-add", "t1", "--start", "1", "--end", "2", "--time", "-1",
        ],
    ] {
        clickup(dir.path(), &server).args(&args).assert().code(1);
    }
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_task_time_add_sends_required_integers() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v2/task/t1/time",
        json!({"start": 1000, "end": 4000, "time": 3000}),
        json!({"id": "i9"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_time_add",
        json!({"task_id": "t1", "start": 1000, "end": 4000}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert_eq!(tool_text(&rpc), json!({"id": "i9"}));
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_time_add",
        json!({"task_id": "t1", "start": 1000}),
    );
    assert!(is_tool_error(&rpc));
}

#[tokio::test]
async fn task_time_update_sends_spec_body_and_encodes_interval() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/task/t1/time/i%2F1",
        json!({"start": 1000, "end": 3000, "time": 2000}),
        json!({}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["task", "time-update", "t1", "i/1", "--start", "1000"])
        .args(["--end", "3000"])
        .assert()
        .success();
}

#[tokio::test]
async fn task_time_update_custom_id_adds_query() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/v2/task/PROJ-42/time/i1"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "99"))
        .and(body_json(json!({"start": 1, "end": 2, "time": 1})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args([
            "task",
            "time-update",
            "PROJ-42",
            "i1",
            "--start",
            "1",
            "--end",
            "2",
        ])
        .assert()
        .success();
}

#[tokio::test]
async fn task_time_update_and_delete_never_auto_detect() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t5")
        .args(["task", "time-update", "i1", "--start", "1", "--end", "2"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t5")
        .args(["task", "time-delete", "i1"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_task_time_update_sends_spec_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "PUT",
        "/v2/task/t1/time/i1",
        json!({"start": 1000, "end": 3000, "time": 500}),
        json!({}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_time_update",
        json!({"task_id": "t1", "interval_id": "i1", "start": 1000, "end": 3000, "time": 500}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_time_update",
        json!({"task_id": "t1", "start": 1000, "end": 3000}),
    );
    assert!(is_tool_error(&rpc));
}

#[tokio::test]
async fn task_time_delete_hits_interval_path() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(&server, "DELETE", "/v2/task/t1/time/i1", json!({})).await;
    Mock::given(method("DELETE"))
        .and(path("/v2/task/PROJ-42/time/i2"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "99"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["task", "time-delete", "t1", "i1"])
        .assert()
        .success();
    clickup(dir.path(), &server)
        .args(["task", "time-delete", "PROJ-42", "i2"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_task_time_delete_hits_interval_path() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(&server, "DELETE", "/v2/task/t1/time/i1", json!({})).await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_time_delete",
        json!({"task_id": "t1", "interval_id": "i1"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_task_time_delete",
        json!({"task_id": "t1"}),
    );
    assert!(is_tool_error(&rpc));
}

// ── 8–9. template list --type list|folder ─────────────────────────────────

#[tokio::test]
async fn template_list_types_hit_their_endpoints() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v2/team/99/list_template",
        json!({"templates": [{"id": "t-1", "name": "L"}, {"id": "t-2", "name": "M"}]}),
    )
    .await;
    expect_once(
        &server,
        "GET",
        "/v2/team/99/folder_template",
        json!({"templates": [{"id": "t-3", "name": "F"}]}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["-q", "--limit", "1", "template", "list", "--type", "list"])
        .assert()
        .success()
        .stdout("t-1\n");
    clickup(dir.path(), &server)
        .args(["-q", "template", "list", "--type", "folder"])
        .assert()
        .success()
        .stdout("t-3\n");
    assert_eq!(queries(&server).await, vec![String::new(), String::new()]);
}

#[tokio::test]
async fn template_list_default_is_still_paged_task_templates() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/99/taskTemplate"))
        .and(query_param("page", "0"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"templates": [{"id": "t", "name": "T"}]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args(["-q", "template", "list"])
        .assert()
        .success()
        .stdout("t\n");
}

#[tokio::test]
async fn template_list_validates_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["--page", "1", "template", "list", "--type", "list"])
        .assert()
        .code(1);
    clickup(dir.path(), &server)
        .args(["template", "list", "--type", "space"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_template_list_types_hit_their_endpoints() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v2/team/99/list_template",
        json!({"templates": [{"id": "t-1", "name": "L"}]}),
    )
    .await;
    expect_once(
        &server,
        "GET",
        "/v2/team/99/folder_template",
        json!({"templates": [{"id": "t-3", "name": "F"}]}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_template_list",
        json!({"type": "list"}),
    );
    assert_eq!(tool_text(&rpc), json!([{"id": "t-1", "name": "L"}]));
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_template_list",
        json!({"type": "folder"}),
    );
    assert_eq!(tool_text(&rpc), json!([{"id": "t-3", "name": "F"}]));
    for args in [json!({"type": "space"}), json!({"type": "list", "page": 1})] {
        let rpc = mcp_call(dir.path(), &server, "clickup_template_list", args);
        assert!(is_tool_error(&rpc), "{rpc}");
    }
}

// ── 10. chat channel-create-location ──────────────────────────────────────

#[tokio::test]
async fn chat_channel_create_location_sends_spec_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels/location",
        json!({
            "location": {"id": "l1", "type": "list"},
            "topic": "T",
            "description": "D",
            "visibility": "PRIVATE",
            "user_ids": ["1", "2"]
        }),
        json!({"data": {"id": "ch1", "name": "x"}}),
    )
    .await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels/location",
        json!({"location": {"id": "s1", "type": "space"}}),
        json!({"data": {"id": "ch2"}}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["-q", "chat", "channel-create-location", "--list", "l1"])
        .args([
            "--topic",
            "T",
            "--description",
            "D",
            "--visibility",
            "private",
        ])
        .args(["--user", "1", "--user", "2", "--user", "1"])
        .assert()
        .success()
        .stdout("ch1\n");
    clickup(dir.path(), &server)
        .args(["chat", "channel-create-location", "--space", "s1"])
        .assert()
        .success();
}

#[tokio::test]
async fn chat_channel_create_location_validates_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for args in [
        vec!["chat", "channel-create-location"],
        vec![
            "chat",
            "channel-create-location",
            "--space",
            "s",
            "--list",
            "l",
        ],
        vec![
            "chat",
            "channel-create-location",
            "--folder",
            "f",
            "--visibility",
            "open",
        ],
    ] {
        clickup(dir.path(), &server).args(&args).assert().code(1);
    }
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_chat_channel_create_location_sends_spec_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect(
        &server,
        "POST",
        "/v3/workspaces/99/chat/channels/location",
        json!({"location": {"id": "f1", "type": "folder"}, "visibility": "PUBLIC",
               "user_ids": ["5"]}),
        json!({"data": {"id": "ch1"}}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_chat_channel_create_location",
        json!({"location_type": "folder", "location_id": "f1", "visibility": "public",
               "user_ids": ["5"]}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    for args in [
        json!({"location_type": "task", "location_id": "t1"}),
        json!({"location_id": "f1"}),
        json!({"location_type": "list", "location_id": "l1", "user_ids": [5]}),
    ] {
        let rpc = mcp_call(
            dir.path(),
            &server,
            "clickup_chat_channel_create_location",
            args,
        );
        assert!(is_tool_error(&rpc), "{rpc}");
    }
}

// ── 11–12. v3 entity attachments ──────────────────────────────────────────

#[tokio::test]
async fn attachment_entity_list_walks_cursor_on_tasks_entity() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/99/tasks/t1/attachments"))
        .and(query_param("cursor", "a+b"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"data": [{"id": "a2", "title": "two"}], "next_cursor": ""})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/99/tasks/t1/attachments"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"data": [{"id": "a1", "title": "one"}], "next_cursor": "a+b"}),
            ),
        )
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path(), &server)
        .args([
            "-q",
            "--all",
            "attachment",
            "entity-list",
            "--task",
            "CU-t1",
        ])
        .assert()
        .success()
        .stdout("a1\na2\n");
    assert_eq!(
        queries(&server).await,
        vec![String::new(), "cursor=a%2Bb".to_string()]
    );
}

#[tokio::test]
async fn attachment_entity_list_manual_cursor_is_encoded_once() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v3/workspaces/99/tasks/t1/attachments",
        json!({"data": [], "next_cursor": ""}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["attachment", "entity-list", "--task", "t1"])
        .args(["--cursor", "a+b/c=="])
        .assert()
        .success();
    assert_eq!(queries(&server).await, vec!["cursor=a%2Bb%2Fc%3D%3D"]);

    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v3/workspaces/99/tasks/t1/attachments",
        json!({"data": [], "next_cursor": ""}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_attachment_entity_list",
        json!({"task_id": "t1", "cursor": "a+b/c=="}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert_eq!(queries(&server).await, vec!["cursor=a%2Bb%2Fc%3D%3D"]);
}

#[tokio::test]
async fn attachment_entity_list_custom_field_entity() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v3/workspaces/99/custom_fields/cf1/attachments",
        json!({"data": [], "next_cursor": ""}),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["attachment", "entity-list", "--custom-field", "cf1"])
        .assert()
        .success();
}

#[tokio::test]
async fn attachment_entity_commands_validate_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let file = dir.path().join("f.txt");
    std::fs::write(&file, "x").unwrap();
    let file = file.to_str().unwrap().to_string();
    for args in [
        vec!["attachment", "entity-list", "--task", "PROJ-1"],
        vec![
            "attachment",
            "entity-list",
            "--task",
            "t",
            "--custom-field",
            "c",
        ],
        vec!["attachment", "entity-list"],
        vec!["attachment", "entity-upload", &file, "--task", "PROJ-1"],
        vec!["attachment", "entity-upload", &file],
    ] {
        clickup(dir.path(), &server).args(&args).assert().code(1);
    }
    no_requests(&server).await;
}

#[tokio::test]
async fn attachment_entity_upload_posts_multipart_with_filename() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "POST",
        "/v3/workspaces/99/tasks/t1/attachments",
        json!({"id": "a1", "title": "renamed.txt"}),
    )
    .await;
    expect_once(
        &server,
        "POST",
        "/v3/workspaces/99/custom_fields/cf1/attachments",
        json!({"id": "a2"}),
    )
    .await;
    let file = dir.path().join("report.txt");
    std::fs::write(&file, "hello-attachment").unwrap();
    clickup(dir.path(), &server)
        .args(["-q", "attachment", "entity-upload"])
        .arg(&file)
        .args(["--task", "t1", "--filename", "renamed.txt"])
        .assert()
        .success()
        .stdout("a1\n");
    clickup(dir.path(), &server)
        .args(["attachment", "entity-upload"])
        .arg(&file)
        .args(["--custom-field", "cf1"])
        .assert()
        .success();
    let reqs = server.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&reqs[0].body).to_string();
    assert!(
        body.contains("name=\"attachment\"; filename=\"report.txt\""),
        "{body}"
    );
    assert!(body.contains("hello-attachment"));
    assert!(
        body.contains("name=\"filename\"\r\n\r\nrenamed.txt"),
        "{body}"
    );
    let body = String::from_utf8_lossy(&reqs[1].body).to_string();
    assert!(!body.contains("name=\"filename\""), "{body}");
}

#[tokio::test]
async fn mcp_attachment_entity_list_and_upload() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v3/workspaces/99/custom_fields/cf1/attachments",
        json!({"data": [{"id": "a1", "title": "one"}], "next_cursor": "n"}),
    )
    .await;
    expect_once(
        &server,
        "POST",
        "/v3/workspaces/99/tasks/t1/attachments",
        json!({"id": "a2", "title": "x"}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_attachment_entity_list",
        json!({"custom_field_id": "cf1"}),
    );
    assert_eq!(tool_text(&rpc)[0]["id"], json!("a1"));
    let file = dir.path().join("f.txt");
    std::fs::write(&file, "x").unwrap();
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_attachment_entity_upload",
        json!({"task_id": "t1", "file_path": file, "filename": "y.txt"}),
    );
    assert!(!is_tool_error(&rpc), "{rpc}");
    assert_eq!(tool_text(&rpc)[0]["id"], json!("a2"));
    let reqs = server.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&reqs[1].body).to_string();
    assert!(body.contains("name=\"filename\"\r\n\r\ny.txt"), "{body}");
    for (tool, args) in [
        ("clickup_attachment_entity_list", json!({})),
        (
            "clickup_attachment_entity_list",
            json!({"task_id": "t1", "custom_field_id": "c"}),
        ),
        (
            "clickup_attachment_entity_list",
            json!({"task_id": "PROJ-1"}),
        ),
        ("clickup_attachment_entity_upload", json!({"task_id": "t1"})),
    ] {
        let rpc = mcp_call(dir.path(), &server, tool, args);
        assert!(is_tool_error(&rpc), "{rpc}");
    }
}

// ── 13. comment subtypes ──────────────────────────────────────────────────

#[tokio::test]
async fn comment_subtypes_defaults_to_post() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v3/workspaces/99/comments/types/post/subtypes",
        json!({"data": [{"id": "s1", "name": "Announcement"}]}),
    )
    .await;
    expect_once(
        &server,
        "GET",
        "/v3/workspaces/99/comments/types/ai_via_brain/subtypes",
        json!([{"id": "s2", "name": "Brain"}]),
    )
    .await;
    clickup(dir.path(), &server)
        .args(["-q", "comment", "subtypes"])
        .assert()
        .success()
        .stdout("s1\n");
    clickup(dir.path(), &server)
        .args(["-q", "comment", "subtypes", "--type", "ai_via_brain"])
        .assert()
        .success()
        .stdout("s2\n");
}

#[tokio::test]
async fn comment_subtypes_rejects_unknown_type() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["comment", "subtypes", "--type", "task"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_comment_subtypes() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    expect_once(
        &server,
        "GET",
        "/v3/workspaces/99/comments/types/syncup/subtypes",
        json!({"data": [{"id": "s1", "name": "Sync"}]}),
    )
    .await;
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_comment_subtypes",
        json!({"comment_type": "syncup"}),
    );
    assert_eq!(tool_text(&rpc), json!([{"id": "s1", "name": "Sync"}]));
    let rpc = mcp_call(
        dir.path(),
        &server,
        "clickup_comment_subtypes",
        json!({"comment_type": "task"}),
    );
    assert!(is_tool_error(&rpc));
}

// ── MCP classification of the new tools ───────────────────────────────────

#[test]
fn new_tools_are_classified_for_profiles() {
    use clickup_cli::mcp::classify::{classify, Class};
    let cases = [
        ("clickup_auth_oauth_token", Class::Write),
        ("clickup_folder_move", Class::Write),
        ("clickup_task_merge", Class::Destructive),
        ("clickup_task_time_list", Class::Read),
        ("clickup_task_time_add", Class::Write),
        ("clickup_task_time_update", Class::Write),
        ("clickup_task_time_delete", Class::Destructive),
        ("clickup_chat_channel_create_location", Class::Write),
        ("clickup_attachment_entity_list", Class::Read),
        ("clickup_attachment_entity_upload", Class::Write),
        ("clickup_comment_subtypes", Class::Read),
    ];
    let tools = clickup_cli::mcp::tool_list();
    for (name, class) in cases {
        assert!(
            tools
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == json!(name)),
            "{name} missing from tool_list"
        );
        assert_eq!(classify(name).map(|m| m.class), Some(class), "{name}");
    }
}

// ── Safety modes apply to the unauthenticated OAuth exchange too ─────────

#[tokio::test]
async fn oauth_token_dry_run_redacts_secret_and_sends_nothing() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "auth", "oauth-token", "--client-id", "cid"])
        .args(["--client-secret", "s3cr3t", "--code", "authc0de"])
        .assert()
        .success()
        .get_output()
        .clone();
    no_requests(&server).await;
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("/v2/oauth/token"), "{stdout}");
    assert!(stdout.contains("[REDACTED]"), "{stdout}");
    assert!(!stdout.contains("s3cr3t"));
    // The single-use authorization code is a credential too.
    assert!(!stdout.contains("authc0de"), "{stdout}");
    let plan: Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(plan["body"]["code"], json!("[REDACTED]"));
    assert_eq!(plan["body"]["client_id"], json!("cid"));
    assert!(!String::from_utf8(out.stderr).unwrap().contains("s3cr3t"));
}

#[tokio::test]
async fn oauth_token_read_only_refuses() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["--read-only", "auth", "oauth-token", "--client-id", "cid"])
        .args(["--client-secret", "s3cr3t", "--code", "abc"])
        .assert()
        .code(1);
    no_requests(&server).await;
}

#[tokio::test]
async fn mcp_oauth_token_dry_run_redacts_secret() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .env("CLICKUP_MCP_DRY_RUN", "1")
        .args(["mcp", "serve"])
        .write_stdin(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": "clickup_auth_oauth_token",
                              "arguments": {"client_id": "cid", "client_secret": "s3cr3t", "code": "abc"}}})
            .to_string()
                + "\n",
        )
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    no_requests(&server).await;
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("dry_run"), "{text}");
    assert!(!text.contains("s3cr3t"), "{text}");
}
