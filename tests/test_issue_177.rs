//! #177: `agent-config init --mcp` must never destroy or panic on an
//! existing `.mcp.json`, and a failed @mention roster lookup must be
//! surfaced instead of silently posting `@Name` as plain text.

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path as path_matcher};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ---------- agent-config init --mcp ----------

/// Run `agent-config init --mcp` in `dir` with HOME and config redirected
/// into the temp dir so nothing outside it is read or written.
fn init_mcp(dir: &Path) -> std::process::Output {
    Command::cargo_bin("clickup-cli")
        .unwrap()
        .current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env_remove("CLICKUP_TOKEN")
        .env_remove("CLICKUP_WORKSPACE")
        .args(["agent-config", "init", "--mcp"])
        .output()
        .unwrap()
}

fn assert_refused_unchanged(original: &str) {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(&mcp_path, original).unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("left unchanged"), "stderr: {stderr}");
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert_eq!(std::fs::read_to_string(&mcp_path).unwrap(), original);
    // Refused before anything was written.
    assert!(!dir.path().join(".clickup.toml").exists());
}

#[test]
fn init_mcp_refuses_unparseable_mcp_json() {
    // JSONC with a trailing comma: the other server must survive.
    assert_refused_unchanged(
        "{\n  \"mcpServers\": {\n    \"other\": {\"command\": \"other-server\"},\n  }\n}\n",
    );
}

#[test]
fn init_mcp_refuses_top_level_array_without_panicking() {
    assert_refused_unchanged("[1, 2, 3]\n");
}

#[test]
fn init_mcp_refuses_non_object_mcp_servers_without_panicking() {
    assert_refused_unchanged("{\"mcpServers\": []}\n");
}

#[test]
fn init_mcp_merges_into_existing_servers_and_says_updated() {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(
        &mcp_path,
        "{\"mcpServers\": {\"other\": {\"command\": \"other-server\"}}, \"keep\": 1}",
    )
    .unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("MCP config updated"), "stderr: {stderr}");

    let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    assert_eq!(v["keep"], json!(1));
    assert_eq!(v["mcpServers"]["other"]["command"], json!("other-server"));
    assert_eq!(
        v["mcpServers"]["clickup-cli"]["args"],
        json!(["mcp", "serve"])
    );
}

#[test]
fn init_mcp_says_created_for_a_new_file() {
    let dir = TempDir::new().unwrap();
    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("MCP config created"), "stderr: {stderr}");
    assert!(!stderr.contains("MCP config updated"), "stderr: {stderr}");

    let text = std::fs::read_to_string(dir.path().join(".mcp.json")).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v["mcpServers"]["clickup-cli"].is_object(), "{text}");
}

// ---------- comment @mention roster failures ----------

fn fixture_config(dir: &Path) {
    std::fs::write(
        dir.join(".clickup.toml"),
        "[auth]\ntoken = \"pk_test\"\n[defaults]\nworkspace_id = \"9001\"\n[git]\nenabled = false\n",
    )
    .unwrap();
}

fn clickup(dir: &Path, server: &MockServer) -> Command {
    fixture_config(dir);
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_TASK_ID");
    cmd
}

async fn mount_failing_team(server: &MockServer, status: u16) {
    Mock::given(method("GET"))
        .and(path_matcher("/v2/team"))
        .respond_with(
            ResponseTemplate::new(status).set_body_json(json!({"err": "nope", "ECODE": "X"})),
        )
        .mount(server)
        .await;
}

async fn mount_ok(server: &MockServer, verb: &str, endpoint: &str) {
    Mock::given(method(verb))
        .and(path_matcher(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "c1"})))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn comment_create_warns_when_roster_lookup_fails() {
    for status in [403u16, 500] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        mount_failing_team(&server, status).await;
        mount_ok(&server, "POST", "/v2/task/t1/comment").await;

        let out = clickup(dir.path(), &server)
            .args([
                "--timeout",
                "5",
                "comment",
                "create",
                "--task",
                "t1",
                "--text",
                "hi @Ada Lovelace",
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "status {status}: {stderr}");
        assert!(
            stderr.contains("Warning:") && stderr.contains("notifies nobody"),
            "status {status}: {stderr}"
        );
    }
}

#[tokio::test]
async fn comment_reply_and_update_warn_when_roster_lookup_fails() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_failing_team(&server, 403).await;
    mount_ok(&server, "POST", "/v2/comment/c9/reply").await;
    mount_ok(&server, "PUT", "/v2/comment/c9").await;

    for args in [
        vec!["comment", "reply", "c9", "--text", "hi @Ada"],
        vec!["comment", "update", "c9", "--text", "hi @Ada"],
    ] {
        let out = clickup(dir.path(), &server).args(&args).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        assert!(stderr.contains("notifies nobody"), "{args:?}: {stderr}");
    }
}

#[tokio::test]
async fn comment_create_without_lookup_failure_has_no_warning() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_matcher("/v2/team"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"teams": []})))
        .mount(&server)
        .await;
    mount_ok(&server, "POST", "/v2/task/t1/comment").await;

    let out = clickup(dir.path(), &server)
        .args(["comment", "create", "--task", "t1", "--text", "hi @Nobody"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(!stderr.contains("Warning"), "{stderr}");
}

fn mcp_call(dir: &Path, server: &MockServer, tool: &str, args: Value) -> Value {
    fixture_config(dir);
    let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}});
    let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":tool,"arguments":args}});
    let input = format!("{init}\n{call}\n");
    let out = Command::cargo_bin("clickup-cli")
        .unwrap()
        .current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .args(["mcp", "serve"])
        .write_stdin(input)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let rpc: Value = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["id"] == json!(1))
        .unwrap_or_else(|| panic!("no response: {stdout}"));
    let text = rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text: {rpc}"));
    serde_json::from_str(text).unwrap_or_else(|_| json!(text))
}

#[tokio::test]
async fn mcp_comment_tools_report_roster_lookup_failure() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_failing_team(&server, 403).await;
    mount_ok(&server, "POST", "/v2/task/t1/comment").await;
    mount_ok(&server, "POST", "/v2/comment/c9/reply").await;
    mount_ok(&server, "PUT", "/v2/comment/c9").await;

    for (tool, args) in [
        (
            "clickup_comment_create",
            json!({"task_id": "t1", "text": "hi @Ada"}),
        ),
        (
            "clickup_comment_reply",
            json!({"comment_id": "c9", "text": "hi @Ada"}),
        ),
        (
            "clickup_comment_update",
            json!({"comment_id": "c9", "text": "hi @Ada"}),
        ),
    ] {
        let result = mcp_call(dir.path(), &server, tool, args);
        let warning = result["warning"].as_str().unwrap_or_default();
        assert!(warning.contains("notifies nobody"), "{tool}: {result}");
    }
}
