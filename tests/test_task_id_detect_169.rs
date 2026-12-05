//! Regression tests for issue #169:
//! 1. `task delete` must not read `CLICKUP_TASK_ID` (destructive commands
//!    never resolve an ID implicitly).
//! 2. The workflow-keyword exclusion (`BUG-`, `FEATURE-`, ...) applies only
//!    to branch detection, not to explicitly passed IDs.
//! 3. Uppercase technical tokens in branch names (`UTF-8`, `HTTP-2`,
//!    `SHA-256`) are not custom task IDs.
//!
//! Related: `guest share-task` / `unshare-task` (CLI and MCP) strip `CU-` and
//! send custom IDs with `custom_task_ids=true&team_id=<ws>`.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path as path_matcher, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn git_init_with_branch(dir: &Path, branch: &str) {
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git command failed")
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test"]);
    run(&["commit", "--allow-empty", "-q", "-m", "init"]);
    if branch != "main" {
        run(&["checkout", "-q", "-b", branch]);
    }
}

fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join(".config"))
        .env("CLICKUP_CONFIG", dir.join("no-config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "9001")
        .env_remove("CLICKUP_GIT_DETECT")
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY");
    cmd
}

fn mcp_call(dir: &Path, server: &MockServer, tool: &str, arguments: serde_json::Value) {
    let line = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}
    })
    .to_string()
        + "\n";
    clickup(dir, server)
        .args(["mcp", "serve"])
        .write_stdin(line)
        .assert()
        .success();
}

fn task_json(id: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "name": "x", "status": {"status": "open"}})
}

// ── 1. task delete ignores CLICKUP_TASK_ID ──────────────────────────────────

#[tokio::test]
async fn task_delete_ignores_clickup_task_id_env() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "main");
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(0)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t9")
        .args(["task", "delete"])
        .assert()
        .failure()
        .code(1)
        .stderr(predicates::str::contains("does not auto-detect"));
}

#[tokio::test]
async fn task_delete_dry_run_does_not_plan_env_task() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "main");
    let server = MockServer::start().await;

    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t9")
        .args(["--dry-run", "task", "delete"])
        .assert()
        .failure()
        .stdout(predicates::str::contains("t9").not());
}

#[tokio::test]
async fn task_delete_explicit_id_still_works_with_env_set() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "main");
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path_matcher("/v2/task/abc1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t9")
        .args(["task", "delete", "abc1"])
        .assert()
        .success();
}

#[tokio::test]
async fn non_destructive_command_still_reads_env() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "main");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_matcher("/v2/task/t9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(task_json("t9")))
        .expect(1)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "t9")
        .args(["--output", "json", "task", "get"])
        .assert()
        .success();
}

// ── 2. explicit workflow-keyword-shaped IDs are custom IDs ──────────────────

#[tokio::test]
async fn explicit_bug_prefix_is_custom_id() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "main");
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path_matcher("/v2/task/BUG-12"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(task_json("BUG-12")))
        .expect(1)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args([
            "--output", "json", "task", "update", "BUG-12", "--name", "x",
        ])
        .assert()
        .success();
}

#[tokio::test]
async fn env_feature_prefix_is_custom_id() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "main");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_matcher("/v2/task/FEATURE-7"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(task_json("FEATURE-7")))
        .expect(1)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .env("CLICKUP_TASK_ID", "FEATURE-7")
        .args(["--output", "json", "task", "get"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_explicit_bug_prefix_is_custom_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_matcher("/v2/task/BUG-12"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(task_json("BUG-12")))
        .expect(1)
        .mount(&server)
        .await;

    mcp_call(
        dir.path(),
        &server,
        "clickup_task_get",
        serde_json::json!({"task_id": "BUG-12"}),
    );
}

#[tokio::test]
async fn branch_bug_prefix_still_excluded() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "BUG-12-crash");
    let server = MockServer::start().await;

    clickup(dir.path(), &server)
        .args(["task", "get"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("No task ID"))
        .stderr(predicates::str::contains("ignored on purpose"))
        .stderr(predicates::str::contains("CLICKUP_TASK_ID=BUG-12"));
}

#[tokio::test]
async fn detect_disabled_error_says_so_not_exclusion() {
    // Branch has an excluded match, but detection is off: the error must say
    // detection is disabled, not blame the exclusion list.
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "BUG-12-crash");
    let server = MockServer::start().await;

    clickup(dir.path(), &server)
        .env("CLICKUP_GIT_DETECT", "0")
        .args(["task", "get"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("auto-detect is disabled"))
        .stderr(predicates::str::contains("unset CLICKUP_GIT_DETECT"))
        .stderr(predicates::str::contains("ignored on purpose").not());
}

#[tokio::test]
async fn detect_disabled_in_config_error_says_so() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "feat/CU-abc123-foo");
    let cfg = dir.path().join("cfg.toml");
    std::fs::write(&cfg, "[git]\nenabled = false\n").unwrap();
    let server = MockServer::start().await;

    clickup(dir.path(), &server)
        .env("CLICKUP_CONFIG", &cfg)
        .args(["task", "get"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("auto-detect is disabled"));
}

// ── 3. tech tokens in branch names are not custom IDs ───────────────────────

#[tokio::test]
async fn tech_token_branches_do_not_resolve() {
    for branch in [
        "UTF-8-fix",
        "HTTP-2-support",
        "SHA-256-check",
        "ES-2026-target",
    ] {
        let dir = TempDir::new().unwrap();
        git_init_with_branch(dir.path(), branch);
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200).set_body_json(task_json("x")))
            .expect(0)
            .mount(&server)
            .await;

        clickup(dir.path(), &server)
            .args(["task", "update", "--name", "x"])
            .assert()
            .failure()
            .stderr(predicates::str::contains("No task ID"))
            .stderr(predicates::str::contains("ignored on purpose"));
    }
}

#[tokio::test]
async fn tech_looking_prefix_with_other_number_resolves() {
    // Only exact tech tokens are skipped: real ES / MD prefixes still resolve.
    for (branch, id) in [("ES-42-search", "ES-42"), ("MD-7-render", "MD-7")] {
        let dir = TempDir::new().unwrap();
        git_init_with_branch(dir.path(), branch);
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_matcher(format!("/v2/task/{id}")))
            .and(query_param("custom_task_ids", "true"))
            .and(query_param("team_id", "9001"))
            .respond_with(ResponseTemplate::new(200).set_body_json(task_json(id)))
            .expect(1)
            .mount(&server)
            .await;

        clickup(dir.path(), &server)
            .args(["--output", "json", "task", "get"])
            .assert()
            .success();
    }
}

#[tokio::test]
async fn tech_token_then_custom_id_branch_resolves_custom_id() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "UTF-8-PROJ-42-fix");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_matcher("/v2/task/PROJ-42"))
        .and(query_param("custom_task_ids", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(task_json("PROJ-42")))
        .expect(1)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args(["--output", "json", "task", "get"])
        .assert()
        .success();
}

// ── Related: guest share-task / unshare-task parse the task ID ──────────────

#[tokio::test]
async fn guest_share_task_strips_cu_prefix() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_matcher("/v2/task/abc123/guest/77"))
        .and(query_param_is_missing("custom_task_ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"guest": {}})))
        .expect(1)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args([
            "--output",
            "json",
            "guest",
            "share-task",
            "CU-abc123",
            "77",
            "--permission",
            "read",
        ])
        .assert()
        .success();
}

#[tokio::test]
async fn guest_unshare_task_custom_id_gets_query() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path_matcher("/v2/task/PROJ-42/guest/77"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args(["guest", "unshare-task", "PROJ-42", "77"])
        .assert()
        .success();
}

#[tokio::test]
async fn mcp_guest_share_task_custom_id_gets_query() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_matcher("/v2/task/PROJ-42/guest/77"))
        .and(query_param("custom_task_ids", "true"))
        .and(query_param("team_id", "9001"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;

    mcp_call(
        dir.path(),
        &server,
        "clickup_guest_share_task",
        serde_json::json!({"task_id": "PROJ-42", "guest_id": 77, "permission": "read"}),
    );
}

#[tokio::test]
async fn mcp_guest_unshare_task_strips_cu_prefix() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path_matcher("/v2/task/abc123/guest/77"))
        .and(query_param_is_missing("custom_task_ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;

    mcp_call(
        dir.path(),
        &server,
        "clickup_guest_unshare_task",
        serde_json::json!({"task_id": "CU-abc123", "guest_id": 77}),
    );
}
