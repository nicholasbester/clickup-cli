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
            stderr.contains("Warning:") && stderr.contains("notify nobody"),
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
        assert!(stderr.contains("notify nobody"), "{args:?}: {stderr}");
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
    mcp_call_with(dir, server, &[], tool, args)
}

fn mcp_call_with(
    dir: &Path,
    server: &MockServer,
    extra: &[&str],
    tool: &str,
    args: Value,
) -> Value {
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
        .args(extra)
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
        assert!(warning.contains("notify nobody"), "{tool}: {result}");
    }
}

// ---------- round 2: existing entry, read errors, symlinks, write order ----------

#[test]
fn init_mcp_keeps_existing_clickup_entry_args_and_env() {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{"mcpServers": {"clickup-cli": {
            "command": "/old/clickup-cli",
            "args": ["mcp", "serve", "--profile", "read"],
            "env": {"CLICKUP_WORKSPACE": "9001"},
            "custom": true
        }}}"#,
    )
    .unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("existing clickup-cli entry kept"),
        "stderr: {stderr}"
    );

    let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    let entry = &v["mcpServers"]["clickup-cli"];
    assert_eq!(
        entry["args"],
        json!(["mcp", "serve", "--profile", "read"]),
        "{v}"
    );
    assert_eq!(entry["env"], json!({"CLICKUP_WORKSPACE": "9001"}), "{v}");
    assert_eq!(entry["custom"], json!(true), "{v}");
    assert_ne!(entry["command"], json!("/old/clickup-cli"), "{v}");
}

#[test]
fn init_mcp_accepts_a_utf8_bom() {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(
        &mcp_path,
        "\u{feff}{\"mcpServers\": {\"other\": {\"command\": \"o\"}}}",
    )
    .unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    assert_eq!(v["mcpServers"]["other"]["command"], json!("o"));
    assert!(v["mcpServers"]["clickup-cli"].is_object(), "{v}");
}

#[test]
fn init_mcp_refuses_non_utf8_and_names_the_file() {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    let original: &[u8] = b"{\"mcpServers\": {\"x\": \"\xff\xfe\"}}";
    std::fs::write(&mcp_path, original).unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains(".mcp.json") && stderr.contains("left unchanged"),
        "stderr: {stderr}"
    );
    assert_eq!(std::fs::read(&mcp_path).unwrap(), original);
    assert!(!dir.path().join(".clickup.toml").exists());
}

#[cfg(unix)]
#[test]
fn init_mcp_refuses_unreadable_file_and_names_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(&mcp_path, "{}").unwrap();
    std::fs::set_permissions(&mcp_path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&mcp_path).is_ok() {
        // Running as root: permissions are not enforced.
        return;
    }

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    std::fs::set_permissions(&mcp_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains(".mcp.json could not be read") && stderr.contains("left unchanged"),
        "stderr: {stderr}"
    );
    assert!(!dir.path().join(".clickup.toml").exists());
}

#[cfg(unix)]
#[test]
fn init_mcp_refuses_a_dangling_symlink() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("missing-target.json");
    std::os::unix::fs::symlink(&target, dir.path().join(".mcp.json")).unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(
        stderr.contains("is a dangling symlink; fix or remove it"),
        "stderr: {stderr}"
    );
    assert!(!target.exists());
    assert!(!dir.path().join(".clickup.toml").exists());
}

#[cfg(unix)]
#[test]
fn init_mcp_updates_a_symlink_target_and_keeps_the_link() {
    let dir = TempDir::new().unwrap();
    let real_dir = dir.path().join("shared");
    std::fs::create_dir(&real_dir).unwrap();
    let target = real_dir.join("mcp.json");
    std::fs::write(
        &target,
        "{\"mcpServers\": {\"other\": {\"command\": \"o\"}}}",
    )
    .unwrap();
    let link = dir.path().join(".mcp.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(v["mcpServers"]["other"]["command"], json!("o"));
    assert!(v["mcpServers"]["clickup-cli"].is_object(), "{v}");
}

#[cfg(unix)]
#[test]
fn init_mcp_write_failure_leaves_clickup_toml_uncreated() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    let original = "{\"mcpServers\": {}}";
    std::fs::write(&mcp_path, original).unwrap();
    std::fs::set_permissions(&mcp_path, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::OpenOptions::new()
        .write(true)
        .open(&mcp_path)
        .is_ok()
    {
        // Running as root: permissions are not enforced.
        return;
    }

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains(".mcp.json"), "stderr: {stderr}");
    assert_eq!(std::fs::read_to_string(&mcp_path).unwrap(), original);
    assert!(!dir.path().join(".clickup.toml").exists());
}

// ---------- round 2: warning scope and dry-run ----------

async fn assert_no_warning(args: &[&str]) {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_failing_team(&server, 403).await;
    mount_ok(&server, "POST", "/v2/task/t1/comment").await;

    let out = clickup(dir.path(), &server).args(args).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {stderr}");
    assert!(!stderr.contains("Warning"), "{args:?}: {stderr}");
}

#[tokio::test]
async fn no_mention_warning_for_an_email_address() {
    assert_no_warning(&[
        "comment",
        "create",
        "--task",
        "t1",
        "--text",
        "mail ada@example.com please",
    ])
    .await;
}

#[tokio::test]
async fn no_mention_warning_for_markdown_user_links() {
    assert_no_warning(&[
        "comment",
        "create",
        "--task",
        "t1",
        "--markdown",
        "--text",
        "hi [@Ada](user:111111)",
    ])
    .await;
}

#[tokio::test]
async fn mention_warning_caps_the_error_text() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_matcher("/v2/team"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({"err": "x".repeat(1000), "ECODE": "X"})),
        )
        .mount(&server)
        .await;
    mount_ok(&server, "POST", "/v2/task/t1/comment").await;

    let out = clickup(dir.path(), &server)
        .args(["comment", "create", "--task", "t1", "--text", "hi @Ada"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let line = stderr
        .lines()
        .find(|l| l.starts_with("Warning:"))
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(line.chars().count() < 400, "{line}");
    assert!(
        line.contains("[@Name](user:id) links are unaffected"),
        "{line}"
    );
}

#[tokio::test]
async fn mcp_dry_run_keeps_the_mention_warning() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_failing_team(&server, 403).await;

    let result = mcp_call_with(
        dir.path(),
        &server,
        &["--dry-run"],
        "clickup_comment_create",
        json!({"task_id": "t1", "text": "hi @Ada"}),
    );
    assert_eq!(result["dry_run"], json!(true), "{result}");
    let warning = result["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("notify nobody"), "{result}");
    let requests = server.received_requests().await.unwrap();
    assert!(!requests.iter().any(|r| r.method.as_str() == "POST"));
}

// ---------- round 3: wrapper/remote entries, temp file, mention candidates ----------

fn assert_entry_left_unchanged(original: &str) {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(&mcp_path, original).unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains(
            "existing clickup-cli entry left unchanged (not recognised as `clickup-cli mcp serve`; \
             edit it by hand if needed)"
        ),
        "stderr: {stderr}"
    );
    assert_eq!(std::fs::read_to_string(&mcp_path).unwrap(), original);
}

#[test]
fn init_mcp_leaves_a_docker_wrapper_entry_untouched() {
    assert_entry_left_unchanged(
        r#"{"mcpServers": {"clickup-cli": {"command": "docker", "args": ["run", "-i", "--rm", "clickup-cli:latest", "mcp", "serve"]}}}"#,
    );
}

#[test]
fn init_mcp_leaves_npx_and_sh_wrapper_entries_untouched() {
    assert_entry_left_unchanged(
        r#"{"mcpServers": {"clickup-cli": {"command": "npx", "args": ["-y", "clickup-cli", "mcp", "serve"]}}}"#,
    );
    assert_entry_left_unchanged(
        r#"{"mcpServers": {"clickup-cli": {"command": "sh", "args": ["-c", "clickup-cli mcp serve --profile read"]}}}"#,
    );
}

#[test]
fn init_mcp_leaves_a_remote_http_entry_untouched() {
    assert_entry_left_unchanged(
        r#"{"mcpServers": {"clickup-cli": {"type": "http", "url": "https://mcp.example.com/clickup"}}}"#,
    );
}

#[test]
fn init_mcp_repoints_a_native_windows_exe_entry() {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{"mcpServers": {"clickup-cli": {"command": "C:\\tools\\CLKUP.EXE", "args": ["mcp", "serve", "--read-only"]}}}"#,
    )
    .unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("command updated"), "stderr: {stderr}");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    let entry = &v["mcpServers"]["clickup-cli"];
    assert_ne!(entry["command"], json!("C:\\tools\\CLKUP.EXE"), "{v}");
    assert_eq!(entry["args"], json!(["mcp", "serve", "--read-only"]), "{v}");
}

#[cfg(unix)]
#[test]
fn init_mcp_keeps_file_mode_and_leaves_no_temp_files() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(&mcp_path, "{}").unwrap();
    std::fs::set_permissions(&mcp_path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let mode = std::fs::metadata(&mcp_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("clickup-tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[tokio::test]
async fn mention_warning_for_punctuated_and_emoji_names() {
    for text in ["hi @_bob", "hi @.dev", "hi @-ada", "hi @\u{1F642}Ada"] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        mount_failing_team(&server, 403).await;
        mount_ok(&server, "POST", "/v2/task/t1/comment").await;

        let out = clickup(dir.path(), &server)
            .args(["comment", "create", "--task", "t1", "--text", text])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{text}: {stderr}");
        assert!(stderr.contains("notify nobody"), "{text}: {stderr}");
    }
}

#[tokio::test]
async fn no_mention_warning_for_lone_and_doubled_at_signs() {
    assert_no_warning(&[
        "comment",
        "create",
        "--task",
        "t1",
        "--text",
        "meet @ 5pm, ping @@ later",
    ])
    .await;
}

// ---------- round 4: flags before mcp serve, umask for new files ----------

#[test]
fn init_mcp_repoints_a_native_entry_with_global_flags_before_mcp_serve() {
    let dir = TempDir::new().unwrap();
    let mcp_path = dir.path().join(".mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{"mcpServers": {"clickup-cli": {"command": "/old/bin/clickup-cli", "args": ["--read-only", "mcp", "serve"]}}}"#,
    )
    .unwrap();

    let out = init_mcp(dir.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("command updated"), "stderr: {stderr}");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    let entry = &v["mcpServers"]["clickup-cli"];
    assert_ne!(entry["command"], json!("/old/bin/clickup-cli"), "{v}");
    assert_eq!(entry["args"], json!(["--read-only", "mcp", "serve"]), "{v}");
}

#[cfg(unix)]
#[test]
fn init_mcp_new_file_respects_the_umask() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let bin = assert_cmd::cargo::cargo_bin("clickup-cli");
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("umask 027 && exec \"$0\" agent-config init --mcp")
        .arg(&bin)
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("xdg"))
        .env_remove("CLICKUP_TOKEN")
        .env_remove("CLICKUP_WORKSPACE")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let mode = std::fs::metadata(dir.path().join(".mcp.json"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o640, "mode {mode:o}");
}
