//! Agent-oriented features from issue #161: `--dry-run`, `--read-only`,
//! `--output tsv` (plus CLICKUP_OUTPUT / `[defaults] output`), the raw
//! `api` command, and their MCP counterparts (`clickup_api`,
//! `mcp serve --read-only` / `--dry-run`).

mod common;

use assert_cmd::Command;
use clickup_cli::client::ClickUpClient;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "pk_secret_token_161";

/// A command isolated from the developer's real config and env: HOME and
/// XDG_CONFIG_HOME point into `dir`, and every env var these features read
/// is cleared.
fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = common::clickup_in(dir);
    cmd.env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", TOKEN)
        .env("CLICKUP_WORKSPACE", "99")
        .env("CLICKUP_GIT_DETECT", "0");
    cmd
}

/// Mount `verb endpoint` answering `reply`, expecting exactly `times` calls.
async fn mount(server: &MockServer, verb: &str, endpoint: &str, reply: Value, times: u64) {
    Mock::given(method(verb))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .expect(times)
        .mount(server)
        .await;
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

/// Parse every non-empty stdout line as JSON.
fn json_lines(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON: {l:?} ({e})")))
        .collect()
}

/// Send JSON-RPC lines to `mcp serve <extra>` and return each response.
fn mcp(dir: &Path, server: &MockServer, extra: &[&str], requests: &[Value]) -> Vec<Value> {
    let input: String = requests.iter().map(|r| format!("{}\n", r)).collect();
    let out = clickup(dir, server)
        .args(["mcp", "serve"])
        .args(extra)
        .write_stdin(input)
        .assert()
        .success()
        .get_output()
        .clone();
    json_lines(&stdout_of(&out))
}

fn call(id: u64, tool: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
           "params": {"name": tool, "arguments": args}})
}

fn result_text(rpc: &Value) -> Value {
    let text = rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| {
            panic!("no text result: {rpc}");
        });
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

// ── --dry-run ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn dry_run_sends_no_write_and_prints_redacted_plan() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "POST", "/v2/list/L1/task", json!({"id": "t1"}), 0).await;

    let out = clickup(dir.path(), &server)
        .args([
            "--dry-run",
            "task",
            "create",
            "--list",
            "L1",
            "--name",
            "Ship it",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = stdout_of(&out);
    let lines = json_lines(&stdout);
    assert_eq!(lines.len(), 1, "exactly one plan line, no table: {stdout}");
    assert_eq!(lines[0]["method"], "POST");
    assert_eq!(lines[0]["url"], format!("{}/v2/list/L1/task", server.uri()));
    assert_eq!(lines[0]["body"]["name"], "Ship it");
    assert!(!stdout.contains(TOKEN) && !stderr_of(&out).contains(TOKEN));
    assert!(stderr_of(&out).contains("not sent"));
}

#[tokio::test]
async fn dry_run_env_var_plans_delete() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "DELETE", "/v2/task/t9", json!({}), 0).await;

    let out = clickup(dir.path(), &server)
        .env("CLICKUP_DRY_RUN", "1")
        .args(["task", "delete", "t9"])
        .assert()
        .success()
        .get_output()
        .clone();
    let lines = json_lines(&stdout_of(&out));
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["method"], "DELETE");
    assert_eq!(lines[0]["body"], Value::Null);
}

#[tokio::test]
async fn dry_run_still_runs_get_lookups() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // The @mention lookup is a GET: it must still run so the plan carries
    // the resolved user id.
    mount(
        &server,
        "GET",
        "/v2/team",
        json!({"teams": [{"id": "99", "members": [
            {"user": {"id": 111111, "username": "Ada Lovelace", "email": "ada@example.com"}}
        ]}]}),
        1,
    )
    .await;
    mount(
        &server,
        "POST",
        "/v2/task/t1/comment",
        json!({"id": "c1"}),
        0,
    )
    .await;

    let out = clickup(dir.path(), &server)
        .args([
            "comment",
            "create",
            "--task",
            "t1",
            "--text",
            "hey @Ada Lovelace",
            "--dry-run",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let lines = json_lines(&stdout_of(&out));
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["method"], "POST");
    assert!(
        lines[0]["body"].to_string().contains("111111"),
        "mention resolved from the GET lookup: {}",
        lines[0]
    );
}

#[tokio::test]
async fn dry_run_upload_describes_file_not_bytes() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "POST", "/v2/task/t1/attachment", json!({}), 0).await;
    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "SECRET-BYTES-0123456789").unwrap();

    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "attachment", "upload"])
        .arg(&file)
        .args(["--task", "t1"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = stdout_of(&out);
    assert!(!stdout.contains("SECRET-BYTES"));
    let lines = json_lines(&stdout);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["body"]["multipart"]["file_name"], "notes.txt");
    assert_eq!(lines[0]["body"]["multipart"]["size_bytes"], 23);
}

// ── --read-only ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn read_only_refuses_writes_with_exit_1() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "POST", "/v2/list/L1/task", json!({"id": "t1"}), 0).await;
    mount(&server, "DELETE", "/v2/task/t9", json!({}), 0).await;

    let out = clickup(dir.path(), &server)
        .args([
            "--read-only",
            "task",
            "create",
            "--list",
            "L1",
            "--name",
            "x",
        ])
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert!(stderr_of(&out).contains("read-only"), "{}", stderr_of(&out));

    clickup(dir.path(), &server)
        .env("CLICKUP_READ_ONLY", "true")
        .args(["task", "delete", "t9"])
        .assert()
        .code(1);
}

#[tokio::test]
async fn read_only_still_allows_reads_and_audit_log_query() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v2/task/t1",
        json!({"id": "t1", "name": "Readable"}),
        1,
    )
    .await;
    // The audit-log search is a POST but a read-only query: it is allowed.
    mount(
        &server,
        "POST",
        "/v3/workspaces/99/auditlogs",
        json!({"data": []}),
        1,
    )
    .await;

    let out = clickup(dir.path(), &server)
        .args(["--read-only", "task", "get", "t1"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(stdout_of(&out).contains("Readable"));

    clickup(dir.path(), &server)
        .args([
            "--read-only",
            "audit-log",
            "query",
            "--applicability",
            "user-activity",
        ])
        .assert()
        .success();
}

#[tokio::test]
async fn client_read_only_refuses_before_sending() {
    let server = MockServer::start().await;
    mount(&server, "PUT", "/v2/task/t1", json!({}), 0).await;
    let client = ClickUpClient::new(&clickup_cli::auth_token::AuthToken::personal("pk_test"), 5)
        .unwrap()
        .with_base_url(&server.uri())
        .with_read_only(true);
    let err = client.put("/v2/task/t1", &json!({"name": "x"})).await;
    let err = err.expect_err("write refused");
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("read-only"));
}

// ── --output tsv and default output resolution ──────────────────────────────

async fn mount_task_list(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/list/L1/task"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tasks": [{
                "id": "t1",
                "name": "tab\there\nnew line\\back\rcr",
                "status": {"status": "open"},
                "priority": null,
                "assignees": [],
                "due_date": null
            }],
            "last_page": true
        })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn tsv_escapes_values_and_honours_no_header() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_list(&server).await;

    let out = clickup(dir.path(), &server)
        .args(["task", "list", "--list", "L1", "--output", "tsv"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(
        stdout_of(&out),
        "id\tname\tstatus\tpriority\tassignees\tdue_date\n\
         t1\ttab\\there\\nnew line\\\\back\\rcr\topen\t-\t-\t-\n"
    );

    let out = clickup(dir.path(), &server)
        .args([
            "task",
            "list",
            "--list",
            "L1",
            "--output",
            "tsv",
            "--no-header",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = stdout_of(&out);
    assert_eq!(stdout.lines().count(), 1);
    assert!(stdout.starts_with("t1\t"));
}

fn first_line(out: &std::process::Output) -> String {
    stdout_of(out)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn output_precedence_flag_env_project_config() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_list(&server).await;
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\noutput = \"csv\"\n",
    )
    .unwrap();
    let list = ["task", "list", "--list", "L1", "--fields", "id,name"];

    // Project config.
    let out = clickup(dir.path(), &server).args(list).output().unwrap();
    assert!(out.status.success());
    assert_eq!(first_line(&out), "id,name");

    // Env beats config.
    let out = clickup(dir.path(), &server)
        .env("CLICKUP_OUTPUT", "tsv")
        .args(list)
        .output()
        .unwrap();
    assert_eq!(first_line(&out), "id\tname");

    // Flag beats env.
    let out = clickup(dir.path(), &server)
        .env("CLICKUP_OUTPUT", "tsv")
        .args(list)
        .args(["--output", "json-compact"])
        .output()
        .unwrap();
    assert_eq!(first_line(&out), "[");

    // An unknown env value warns (naming its source) and falls back to table.
    let out = clickup(dir.path(), &server)
        .env("CLICKUP_OUTPUT", "yaml")
        .args(list)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let err = stderr_of(&out);
    assert!(err.contains("warning") && err.contains("yaml") && err.contains("CLICKUP_OUTPUT"));
    assert!(stdout_of(&out).starts_with("+--"), "{}", stdout_of(&out));

    // An unknown --output flag is still a clear error, exit 1.
    let out = clickup(dir.path(), &server)
        .args(list)
        .args(["--output", "yaml"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_of(&out);
    assert!(err.contains("yaml") && err.contains("--output") && err.contains("tsv"));
}

#[tokio::test]
async fn invalid_config_output_warns_and_falls_back_to_table() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_list(&server).await;
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\noutput = \"xml\"\n",
    )
    .unwrap();
    let out = clickup(dir.path(), &server)
        .args(["task", "list", "--list", "L1", "--fields", "id,name"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let err = stderr_of(&out);
    assert!(
        err.contains("xml") && err.contains("[defaults] output"),
        "{err}"
    );
    assert!(stdout_of(&out).starts_with("+--"), "{}", stdout_of(&out));
}

#[cfg(not(windows))]
#[tokio::test]
async fn output_from_global_config_and_project_wins() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_list(&server).await;
    // dirs::config_dir(): $HOME/Library/Application Support on macOS,
    // $XDG_CONFIG_HOME on Linux. Write both.
    for base in [
        dir.path().join("Library/Application Support"),
        dir.path().join("xdg"),
    ] {
        std::fs::create_dir_all(base.join("clickup-cli")).unwrap();
        std::fs::write(
            base.join("clickup-cli/config.toml"),
            "[defaults]\noutput = \"tsv\"\n",
        )
        .unwrap();
    }
    let list = ["task", "list", "--list", "L1", "--fields", "id,name"];

    let out = clickup(dir.path(), &server).args(list).output().unwrap();
    assert_eq!(first_line(&out), "id\tname");

    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\noutput = \"csv\"\n",
    )
    .unwrap();
    let out = clickup(dir.path(), &server).args(list).output().unwrap();
    assert_eq!(first_line(&out), "id,name");
}

/// A blank project `output` does not mask the global one (#196 moved this
/// check from the dead `Config::over` merge to the binary's own resolution).
#[cfg(not(windows))]
#[tokio::test]
async fn blank_project_output_falls_back_to_global() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_task_list(&server).await;
    for base in [
        dir.path().join("Library/Application Support"),
        dir.path().join("xdg"),
    ] {
        std::fs::create_dir_all(base.join("clickup-cli")).unwrap();
        std::fs::write(
            base.join("clickup-cli/config.toml"),
            "[defaults]\noutput = \"tsv\"\n",
        )
        .unwrap();
    }
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\noutput = \" \"\n",
    )
    .unwrap();
    let list = ["task", "list", "--list", "L1", "--fields", "id,name"];
    let out = clickup(dir.path(), &server).args(list).output().unwrap();
    assert_eq!(first_line(&out), "id\tname");
}

// ── api ──────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn api_get_with_query() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/list/L1/task"))
        .and(query_param("statuses[]", "in progress"))
        .and(query_param("page", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tasks": [], "x": 1})))
        .expect(1)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args([
            "api",
            "get",
            "/api/v2/list/L1/task",
            "--query",
            "statuses[]=in progress",
            "--query",
            "page=0",
            "--output",
            "json-compact",
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out), "{\"tasks\":[],\"x\":1}\n");

    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs[0].url.query(), Some("statuses[]=in%20progress&page=0"));
}

#[tokio::test]
async fn api_post_with_body_from_file_and_v3_path() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v3/workspaces/99/docs"))
        .and(body_json(json!({"name": "Spec", "visibility": "PRIVATE"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "d1"})))
        .expect(1)
        .mount(&server)
        .await;
    let body = dir.path().join("body.json");
    std::fs::write(&body, "{\"name\": \"Spec\", \"visibility\": \"PRIVATE\"}\n").unwrap();

    let out = clickup(dir.path(), &server)
        .args(["api", "POST", "/api/v3/workspaces/99/docs", "--body"])
        .arg(format!("@{}", body.display()))
        .args(["--output", "json"])
        .assert()
        .success()
        .get_output()
        .clone();
    let resp: Value = serde_json::from_str(&stdout_of(&out)).unwrap();
    assert_eq!(resp, json!({"id": "d1"}));
}

#[tokio::test]
async fn api_rejects_bad_paths_and_bodies_without_sending() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for args in [
        vec!["api", "GET", "https://evil.example/v2/team"],
        vec!["api", "GET", "//evil.example/v2/team"],
        vec!["api", "GET", "/v1/team"],
        vec!["api", "GET", "v2/team"],
        vec!["api", "GET", "/v2/../v2/team"],
        vec!["api", "GET", "/v2/%2e%2e/v2/team"],
        vec!["api", "GET", "/v2/%2E%2E/v2/team"],
        vec!["api", "GET", "/v2/.%2e/v2/team"],
        vec!["api", "GET", "/v2/%2e./v2/team"],
        vec!["api", "GET", "/v2/%2e/team"],
        vec!["api", "GET", "/v2/%2E/team"],
        vec!["api", "GET", "/v2/..%2fv2/team"],
        vec!["api", "GET", "/v2/%252e%252e/v2/team"],
        vec!["api", "GET", "/v2/%25252E%25252e/v2/team"],
        vec!["api", "GET", "/v2/.%252e/v2/team"],
        vec!["api", "GET", "/v2/team?x=1"],
        vec!["api", "TRACE", "/v2/team"],
        vec!["api", "GET", "/v2/team", "--body", "{}"],
        vec!["api", "POST", "/v2/team", "--body", "{not json"],
        vec!["api", "GET", "/v2/team", "--query", "novalue"],
        vec!["api", "GET", "/v2/team", "--query", "a&b=1"],
    ] {
        clickup(dir.path(), &server).args(&args).assert().code(1);
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn api_honours_dry_run_and_read_only() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "DELETE", "/v2/task/t1", json!({}), 0).await;

    let out = clickup(dir.path(), &server)
        .args(["api", "DELETE", "/v2/task/t1", "--dry-run"])
        .assert()
        .success()
        .get_output()
        .clone();
    let lines = json_lines(&stdout_of(&out));
    assert_eq!(lines.len(), 1, "plan only, no response echo");
    assert_eq!(lines[0]["method"], "DELETE");

    clickup(dir.path(), &server)
        .args(["api", "DELETE", "/v2/task/t1", "--read-only"])
        .assert()
        .code(1);
}

// ── MCP ──────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn mcp_clickup_api_get_and_post() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .and(query_param("x", "a b"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"teams": []})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/task/t1/tag/urgent"))
        .and(body_json(json!({"k": 1})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .expect(1)
        .mount(&server)
        .await;

    let resps = mcp(
        dir.path(),
        &server,
        &[],
        &[
            call(
                1,
                "clickup_api",
                json!({"method": "GET", "path": "/v2/team", "query": {"x": "a b"}}),
            ),
            call(
                2,
                "clickup_api",
                json!({"method": "POST", "path": "/v2/task/t1/tag/urgent", "body": {"k": 1}}),
            ),
            call(
                3,
                "clickup_api",
                json!({"method": "GET", "path": "https://evil.example/v2/team"}),
            ),
        ],
    );
    assert_eq!(result_text(&resps[0]), json!({"teams": []}));
    assert_eq!(result_text(&resps[1]), json!({"ok": true}));
    assert_eq!(resps[2]["result"]["isError"], json!(true));
}

#[tokio::test]
async fn mcp_read_only_hides_writes_including_clickup_api() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "POST", "/v2/list/L1/task", json!({}), 0).await;

    let resps = mcp(
        dir.path(),
        &server,
        &["--read-only"],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            call(
                2,
                "clickup_api",
                json!({"method": "GET", "path": "/v2/team"}),
            ),
            call(
                3,
                "clickup_task_create",
                json!({"list_id": "L1", "name": "x"}),
            ),
        ],
    );
    let names: Vec<&str> = resps[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(!names.contains(&"clickup_api"));
    assert!(!names.contains(&"clickup_task_create"));
    assert!(resps[1].get("error").is_some());
    assert!(resps[2].get("error").is_some());
}

#[tokio::test]
async fn mcp_safe_profile_hides_clickup_api_entirely() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;

    // A raw POST /merge is as destructive as clickup_task_merge (which the
    // safe profile hides), so the whole raw tool is filtered out, for every
    // method, and nothing reaches the API.
    let resps = mcp(
        dir.path(),
        &server,
        &["--profile", "safe"],
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            call(
                2,
                "clickup_api",
                json!({"method": "delete", "path": "/v2/task/t1"}),
            ),
            call(
                3,
                "clickup_api",
                json!({"method": "POST", "path": "/v2/task/t1/merge",
                       "body": {"source_task_ids": ["t2"]}}),
            ),
            call(
                4,
                "clickup_api",
                json!({"method": "GET", "path": "/v2/team"}),
            ),
        ],
    );
    let names: Vec<&str> = resps[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(!names.contains(&"clickup_api"));
    assert!(!names.contains(&"clickup_task_merge"));
    assert!(names.contains(&"clickup_task_create"));
    for resp in &resps[1..] {
        assert_eq!(resp["error"]["code"], json!(-32601), "{resp}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn mcp_clickup_api_rejects_encoded_dot_segments() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let resps = mcp(
        dir.path(),
        &server,
        &[],
        &[
            call(
                1,
                "clickup_api",
                json!({"method": "GET", "path": "/v2/%2e%2E/v2/team"}),
            ),
            call(
                2,
                "clickup_api",
                json!({"method": "GET", "path": "/v2/team/.%2e/x"}),
            ),
            call(
                3,
                "clickup_api",
                json!({"method": "GET", "path": "/v2/%252e%252e/v2/team"}),
            ),
            call(
                4,
                "clickup_api",
                json!({"method": "GET", "path": "/v2/team/%25252e/x"}),
            ),
        ],
    );
    assert_eq!(resps.len(), 4);
    for resp in &resps {
        assert_eq!(resp["result"]["isError"], json!(true), "{resp}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn dry_run_api_redacts_nested_secrets() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "api", "POST", "/v2/team/99/user", "--body"])
        .arg(
            r#"{"email":"a@b.c","auth":{"password":"hunter2","nested":[{"access_token":"at1"},{"token":"tk1"}]},"client_secret":"cs1","code":"keep"}"#,
        )
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(server.received_requests().await.unwrap().is_empty());
    let stdout = stdout_of(&out);
    for secret in ["hunter2", "at1", "tk1", "cs1"] {
        assert!(!stdout.contains(secret), "{secret} leaked: {stdout}");
    }
    let plan = &json_lines(&stdout)[0];
    assert_eq!(plan["body"]["auth"]["password"], json!("[REDACTED]"));
    assert_eq!(
        plan["body"]["auth"]["nested"][1]["token"],
        json!("[REDACTED]")
    );
    assert_eq!(plan["body"]["email"], json!("a@b.c"));
    // `code` is only a secret on the OAuth exchange.
    assert_eq!(plan["body"]["code"], json!("keep"));
}

#[tokio::test]
async fn dry_run_redaction_is_case_insensitive_and_covers_extra_keys() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "api", "POST", "/v2/team/99/user", "--body"])
        .arg(
            r#"{"Client_Secret":"cs1","PASSWORD":"pw1","refresh_token":"rt1","Api_Key":"ak1","secret":"sc1","Authorization":"au1","nested":[{"Refresh_Token":"rt2"}],"name":"visible"}"#,
        )
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(server.received_requests().await.unwrap().is_empty());
    let stdout = stdout_of(&out);
    for secret in ["cs1", "pw1", "rt1", "ak1", "sc1", "au1", "rt2"] {
        assert!(!stdout.contains(secret), "{secret} leaked: {stdout}");
    }
    let plan = &json_lines(&stdout)[0];
    assert_eq!(plan["body"]["Client_Secret"], json!("[REDACTED]"));
    assert_eq!(plan["body"]["Authorization"], json!("[REDACTED]"));
    assert_eq!(
        plan["body"]["nested"][0]["Refresh_Token"],
        json!("[REDACTED]")
    );
    assert_eq!(plan["body"]["name"], json!("visible"));
}

#[tokio::test]
async fn dry_run_redacts_secret_query_values_in_plan_url() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "api", "POST", "/v2/oauth/token"])
        .args([
            "--query",
            "client_id=cid",
            "--query",
            "Client_Secret=qs3cr3t",
        ])
        .args(["--query", "code=qc0de", "--query", "api_key=qk3y"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(server.received_requests().await.unwrap().is_empty());
    let stdout = stdout_of(&out);
    for secret in ["qs3cr3t", "qc0de", "qk3y"] {
        assert!(!stdout.contains(secret), "{secret} leaked: {stdout}");
    }
    let plan = &json_lines(&stdout)[0];
    let url = plan["url"].as_str().unwrap();
    assert!(
        url.ends_with(
            "/v2/oauth/token?client_id=cid&Client_Secret=[REDACTED]&code=[REDACTED]&api_key=[REDACTED]"
        ),
        "{url}"
    );

    // `code` in the query is only redacted on the OAuth exchange.
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "api", "POST", "/v2/team/99/user"])
        .args(["--query", "code=keep", "--query", "token=tk9"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(server.received_requests().await.unwrap().is_empty());
    let plan = &json_lines(&stdout_of(&out))[0];
    assert!(
        plan["url"]
            .as_str()
            .unwrap()
            .ends_with("/v2/team/99/user?code=keep&token=[REDACTED]"),
        "{plan}"
    );
}

#[tokio::test]
async fn mcp_dry_run_redacts_secret_query_values() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let resps = mcp(
        dir.path(),
        &server,
        &["--dry-run"],
        &[call(
            1,
            "clickup_api",
            json!({"method": "POST", "path": "/v2/oauth/token",
                   "query": {"client_secret": "ms3cr3t", "code": "mc0de"}}),
        )],
    );
    let raw = resps[0].to_string();
    assert!(!raw.contains("ms3cr3t"), "{raw}");
    assert!(!raw.contains("mc0de"), "{raw}");
    assert!(raw.contains("[REDACTED]"), "{raw}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn dry_run_upload_plan_includes_extra_multipart_fields() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let file = dir.path().join("report.txt");
    std::fs::write(&file, "hello").unwrap();
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "attachment", "entity-upload"])
        .arg(&file)
        .args(["--task", "t1", "--filename", "renamed.txt"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(server.received_requests().await.unwrap().is_empty());
    let plan = &json_lines(&stdout_of(&out))[0];
    let multipart = &plan["body"]["multipart"];
    assert_eq!(multipart["file_name"], json!("report.txt"));
    assert_eq!(multipart["size_bytes"], json!(5));
    assert_eq!(multipart["fields"], json!({"filename": "renamed.txt"}));
    assert!(!stdout_of(&out).contains("hello"));
}

#[tokio::test]
async fn mcp_clickup_api_rejects_non_container_body() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "POST", "/v2/task/t1/merge", json!({}), 0).await;
    let bodies = [json!("text"), json!(42), json!(true)];
    let requests: Vec<Value> = bodies
        .iter()
        .enumerate()
        .map(|(i, body)| {
            call(
                i as u64 + 1,
                "clickup_api",
                json!({"method": "POST", "path": "/v2/task/t1/merge", "body": body}),
            )
        })
        .collect();
    let resps = mcp(dir.path(), &server, &[], &requests);
    assert_eq!(resps.len(), bodies.len());
    for resp in &resps {
        assert_eq!(resp["result"]["isError"], json!(true), "{resp}");
        assert!(
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                // Rejected by the schema check before dispatch (#175).
                .contains("body must be an object or an array"),
            "{resp}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn mcp_dry_run_returns_plan_and_sends_no_write() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "POST", "/v2/list/L1/task", json!({"id": "t1"}), 0).await;
    mount(&server, "DELETE", "/v2/task/t1", json!({}), 0).await;
    mount(
        &server,
        "GET",
        "/v2/user",
        json!({"user": {"id": 1, "username": "me"}}),
        1,
    )
    .await;

    for (flags, env) in [
        (vec!["--dry-run"], None),
        (vec![], Some("CLICKUP_MCP_DRY_RUN")),
    ] {
        let input: String = [
            call(
                1,
                "clickup_task_create",
                json!({"list_id": "L1", "name": "Planned"}),
            ),
            call(
                2,
                "clickup_api",
                json!({"method": "DELETE", "path": "/v2/task/t1"}),
            ),
        ]
        .iter()
        .map(|r| format!("{}\n", r))
        .collect();
        let mut cmd = clickup(dir.path(), &server);
        cmd.args(["mcp", "serve"]).args(&flags);
        if let Some(var) = env {
            cmd.env(var, "1");
        }
        let out = cmd
            .write_stdin(input)
            .assert()
            .success()
            .get_output()
            .clone();
        let resps = json_lines(&stdout_of(&out));
        let plan = result_text(&resps[0]);
        assert_eq!(plan["dry_run"], json!(true));
        assert_eq!(plan["requests"][0]["method"], "POST");
        assert_eq!(plan["requests"][0]["body"]["name"], "Planned");
        assert!(!stdout_of(&out).contains(TOKEN));
        let plan = result_text(&resps[1]);
        assert_eq!(plan["requests"][0]["method"], "DELETE");
    }

    // Reads still run (and return their normal result) under dry-run.
    let resps = mcp(
        dir.path(),
        &server,
        &["--dry-run"],
        &[call(1, "clickup_whoami", json!({}))],
    );
    let text = result_text(&resps[0]);
    assert_eq!(text[0]["username"], "me");
}

// ── Round-3 hardening ────────────────────────────────────────────────────

#[tokio::test]
async fn dry_run_redacts_oauth_code_case_insensitively_and_bracket_keys() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["--dry-run", "api", "POST", "/v2/OAuth/Token"])
        .args(["--body", r#"{"code":"C0DE","client_id":"cid"}"#])
        .args(["--query", "token[]=T0K"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(server.received_requests().await.unwrap().is_empty());
    let stdout = stdout_of(&out);
    assert!(!stdout.contains("C0DE"), "{stdout}");
    assert!(!stdout.contains("T0K"), "{stdout}");
    assert!(stdout.contains("cid"), "{stdout}");
}

#[test]
fn transport_error_does_not_echo_secret_query_values() {
    let dir = TempDir::new().unwrap();
    let out = common::clickup_in(dir.path())
        .env("CLICKUP_API_URL", "http://127.0.0.1:1")
        .env("CLICKUP_TOKEN", TOKEN)
        .env("CLICKUP_WORKSPACE", "99")
        .env("CLICKUP_GIT_DETECT", "0")
        .args(["--timeout", "5", "api", "POST", "/v2/oauth/token"])
        .args([
            "--query",
            "client_secret=QS3CR3T",
            "--query",
            "client_id=cid",
        ])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = stderr_of(&out);
    assert!(!stderr.contains("QS3CR3T"), "{stderr}");
    assert!(stderr.contains("/v2/oauth/token"), "{stderr}");
}

#[tokio::test]
async fn api_body_must_be_object_or_array() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for body in ["42", r#""x""#, "true", "null"] {
        clickup(dir.path(), &server)
            .args(["api", "POST", "/v2/team/99/thing", "--body", body])
            .assert()
            .code(1);
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn read_only_upload_refuses_before_reading_the_file() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = clickup(dir.path(), &server)
        .args(["--read-only", "attachment", "upload", "missing-file.txt"])
        .args(["--task", "t1"])
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert!(server.received_requests().await.unwrap().is_empty());
    let stderr = stderr_of(&out);
    assert!(stderr.contains("read-only"), "{stderr}");
}

#[tokio::test]
async fn dry_run_redacts_oauth_code_on_param_and_encoded_paths() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for path in ["/v2/oauth/token;x=1/", "/v2/oauth/%74oken"] {
        let out = clickup(dir.path(), &server)
            .args(["--dry-run", "api", "POST", path])
            .args(["--body", r#"{"code":"C0DE"}"#])
            .assert()
            .success()
            .get_output()
            .clone();
        let stdout = stdout_of(&out);
        assert!(!stdout.contains("C0DE"), "{path}: {stdout}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
