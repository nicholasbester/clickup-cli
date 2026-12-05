//! Config resolution fixes: `setup` keeps the rest of the config and project
//! `.clickup.toml` settings merge key by key over the global config (#171);
//! a config that exists but cannot be read or parsed is reported, never
//! treated as "not configured" or silently ignored (#183).
//!
//! Every command runs with HOME / XDG_CONFIG_HOME inside a temp dir against a
//! local mock server. Tests that need the real global-config location (no
//! CLICKUP_CONFIG) are Unix-only: on Windows that location ignores env vars
//! and would be the developer's real config.

use assert_cmd::Command;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "pk_secret_fixture_171_ABCDEFGH";

fn clickup(dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("APPDATA", dir.join("xdg"))
        .env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env_remove("CLICKUP_TOKEN")
        .env_remove("CLICKUP_OAUTH_TOKEN")
        .env_remove("CLICKUP_WORKSPACE")
        .env_remove("CLICKUP_API_URL")
        .env_remove("CLICKUP_GIT_DETECT")
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_OUTPUT")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .env_remove("CLICKUP_MCP_DRY_RUN")
        .env_remove("CLICKUP_MCP_READ_ONLY")
        .env_remove("CLICKUP_MCP_PROFILE");
    cmd
}

fn out(o: &std::process::Output) -> (String, String) {
    (
        String::from_utf8(o.stdout.clone()).unwrap(),
        String::from_utf8(o.stderr.clone()).unwrap(),
    )
}

async fn mock_identity(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"user":{"id":1,"username":"fixture","email":"f@example.test"}}),
        ))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"teams":[{"id":"9001","name":"Fixture"}]})),
        )
        .mount(server)
        .await;
}

/// The global config path the binary uses in `dir` with no CLICKUP_CONFIG,
/// read from `status`, and checked to be inside `dir` before anything is
/// written there.
#[cfg(unix)]
fn global_config_path(dir: &Path) -> PathBuf {
    let o = clickup(dir)
        .env_remove("CLICKUP_CONFIG")
        .arg("status")
        .output()
        .unwrap();
    let (stdout, _) = out(&o);
    let line = stdout
        .lines()
        .find_map(|l| l.strip_prefix("Config:"))
        .expect("status prints the config path");
    let path = PathBuf::from(line.trim());
    assert!(
        path.starts_with(dir),
        "global config must be isolated in the temp dir: {}",
        path.display()
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    path
}

// ── #171: setup keeps the rest of the config ─────────────────────────────

#[tokio::test]
async fn setup_keeps_output_and_git_settings() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[auth]\ntoken = \"pk_old\"\n\n[defaults]\nworkspace_id = \"1\"\noutput = \"json\"\n\n[git]\nenabled = false\nverbose = false\n",
    )
    .unwrap();
    clickup(dir.path())
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_new_fixture"])
        .assert()
        .success();
    let saved = clickup_cli::config::Config::load_from(&config).unwrap();
    assert_eq!(saved.auth.token, "pk_new_fixture");
    assert_eq!(saved.defaults.workspace_id.as_deref(), Some("9001"));
    assert_eq!(saved.defaults.output.as_deref(), Some("json"));
    assert_eq!(saved.git.enabled, Some(false));
    assert_eq!(saved.git.verbose, Some(false));
}

// ── #171: project .clickup.toml merges key by key ────────────────────────

#[cfg(unix)]
async fn seats_mock(server: &MockServer, workspace: &str, token: &str) {
    use wiremock::matchers::header;
    Mock::given(method("GET"))
        .and(path(format!("/v2/team/{workspace}/seats")))
        .and(header("authorization", token))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(server)
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn token_less_project_workspace_overrides_the_global_workspace() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    std::fs::write(
        &global,
        "[auth]\ntoken = \"pk_global_fixture\"\n[defaults]\nworkspace_id = \"111\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\nworkspace_id = \"222\"\n",
    )
    .unwrap();
    let server = MockServer::start().await;
    seats_mock(&server, "222", "pk_global_fixture").await;
    clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .env("CLICKUP_API_URL", server.uri())
        .args(["workspace", "seats"])
        .assert()
        .success();
}

#[cfg(unix)]
#[tokio::test]
async fn token_only_project_keeps_the_global_workspace() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    std::fs::write(&global, "[defaults]\nworkspace_id = \"111\"\n").unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[auth]\ntoken = \"pk_project_fixture\"\n",
    )
    .unwrap();
    let server = MockServer::start().await;
    seats_mock(&server, "111", "pk_project_fixture").await;
    clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .env("CLICKUP_API_URL", server.uri())
        .args(["workspace", "seats"])
        .assert()
        .success();
}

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
    run(&["checkout", "-q", "-b", branch]);
}

#[cfg(unix)]
#[tokio::test]
async fn token_less_project_can_disable_branch_detection() {
    let dir = TempDir::new().unwrap();
    git_init_with_branch(dir.path(), "feat/CU-abc123-thing");
    let global = global_config_path(dir.path());
    std::fs::write(&global, "[auth]\ntoken = \"pk_global_fixture\"\n").unwrap();
    std::fs::write(dir.path().join(".clickup.toml"), "[git]\nenabled = false\n").unwrap();
    let server = MockServer::start().await;
    let o = clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .env("CLICKUP_API_URL", server.uri())
        .args(["task", "get"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(out(&o).1.contains("No task ID"), "{}", out(&o).1);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn status_names_a_token_less_project_file_and_its_workspace() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    std::fs::write(&global, "[auth]\ntoken = \"pk_global_fixture\"\n").unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\nworkspace_id = \"222\"\n",
    )
    .unwrap();
    let o = clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .arg("status")
        .output()
        .unwrap();
    let (stdout, _) = out(&o);
    assert!(o.status.success());
    assert!(stdout.contains("Project:   "), "{stdout}");
    assert!(stdout.contains("Workspace: 222"), "{stdout}");
}

#[tokio::test]
async fn explicit_config_ignores_a_project_workspace() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[auth]\ntoken = \"pk_global_fixture\"\n[defaults]\nworkspace_id = \"111\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\nworkspace_id = \"222\"\n",
    )
    .unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/111/seats"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;
    clickup(dir.path())
        .env("CLICKUP_API_URL", server.uri())
        .args(["workspace", "seats"])
        .assert()
        .success();
}

#[cfg(unix)]
#[tokio::test]
async fn flag_and_env_workspace_beat_a_project_workspace() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    std::fs::write(&global, "[auth]\ntoken = \"pk_global_fixture\"\n").unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\nworkspace_id = \"222\"\n",
    )
    .unwrap();
    let server = MockServer::start().await;
    seats_mock(&server, "333", "pk_global_fixture").await;
    seats_mock(&server, "444", "pk_global_fixture").await;
    clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .env("CLICKUP_API_URL", server.uri())
        .args(["--workspace", "333", "workspace", "seats"])
        .assert()
        .success();
    clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_WORKSPACE", "444")
        .args(["workspace", "seats"])
        .assert()
        .success();
}

#[cfg(unix)]
#[test]
fn an_invalid_project_file_hint_names_the_project_file() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    std::fs::write(&global, "[auth]\ntoken = \"pk_global_fixture\"\n").unwrap();
    let project = dir.path().join(".clickup.toml");
    std::fs::write(&project, "[defaults\nworkspace_id = 1\n").unwrap();
    let o = clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .args(["workspace", "seats"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert_eq!(o.status.code(), Some(1), "{stderr}");
    let project = project.canonicalize().unwrap();
    assert!(
        stderr.contains(&format!("Hint:    Fix or remove {}", project.display())),
        "{stderr}"
    );
    assert!(!stderr.contains("clickup-cli setup"), "{stderr}");
}

#[cfg(unix)]
#[tokio::test]
async fn setup_leaves_the_project_file_untouched_and_says_it_overrides() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    let project = dir.path().join(".clickup.toml");
    let text = "# team settings\n[auth]\ntoken = \"pk_project_fixture\"\n[defaults]\nworkspace_id = \"222\"\n";
    std::fs::write(&project, text).unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    let o = clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_new_fixture"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert!(o.status.success(), "{stderr}");
    assert_eq!(std::fs::read_to_string(&project).unwrap(), text);
    let saved = clickup_cli::config::Config::load_from(&global).unwrap();
    assert_eq!(saved.auth.token, "pk_new_fixture");
    assert!(stderr.contains("has its own token"), "{stderr}");
    assert!(stderr.contains("sets workspace_id = 222"), "{stderr}");
    assert!(!stderr.contains("pk_project_fixture") && !stderr.contains("pk_new_fixture"));
}

// ── #183: unreadable or invalid config is reported ───────────────────────

fn write_invalid(dir: &Path) -> PathBuf {
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        format!("[auth]\ntoken = \"{SECRET}\" broken\n[defaults]\nworkspace_id = \"9001\"\n"),
    )
    .unwrap();
    config
}

#[test]
fn status_reports_an_invalid_config_instead_of_not_configured() {
    let dir = TempDir::new().unwrap();
    write_invalid(dir.path());
    let o = clickup(dir.path()).arg("status").output().unwrap();
    let (stdout, stderr) = out(&o);
    assert!(o.status.success(), "status stays non-failing: {stderr}");
    assert!(
        stdout.contains("Error:     Invalid config file"),
        "{stdout}"
    );
    assert!(stdout.contains("config.toml at line 2"), "{stdout}");
    assert!(!stdout.contains("(not configured)"), "{stdout}");
    assert!(stdout.contains("Workspace: (unknown"), "{stdout}");
    assert!(!stdout.contains(SECRET) && !stderr.contains(SECRET));
}

#[test]
fn status_reports_a_config_that_is_a_directory() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("config.toml")).unwrap();
    let o = clickup(dir.path()).arg("status").output().unwrap();
    let (stdout, _) = out(&o);
    assert!(o.status.success());
    assert!(
        stdout.contains("Error:     Cannot read config "),
        "{stdout}"
    );
    assert!(!stdout.contains("(not configured)"), "{stdout}");
}

#[test]
fn status_with_no_config_is_still_not_configured() {
    let dir = TempDir::new().unwrap();
    let o = clickup(dir.path()).arg("status").output().unwrap();
    let (stdout, stderr) = out(&o);
    assert!(o.status.success());
    assert!(stdout.contains("Token:     (not configured)"), "{stdout}");
    assert!(stdout.contains("Workspace: (not configured)"), "{stdout}");
    assert!(!stdout.contains("Error:"), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
}

#[tokio::test]
async fn invalid_config_warns_that_its_output_default_is_not_applied() {
    let dir = TempDir::new().unwrap();
    write_invalid(dir.path());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"teams":[]})))
        .mount(&server)
        .await;
    let o = clickup(dir.path())
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_env_fixture")
        .args(["workspace", "list"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert!(o.status.success(), "{stderr}");
    assert!(
        stderr.contains("warning: Invalid config file") && stderr.contains("output not applied"),
        "{stderr}"
    );
    assert!(!stderr.contains(SECRET));
}

#[test]
fn status_does_not_repeat_the_error_as_an_output_warning() {
    let dir = TempDir::new().unwrap();
    write_invalid(dir.path());
    let o = clickup(dir.path()).arg("status").output().unwrap();
    let (stdout, stderr) = out(&o);
    assert!(
        stdout.contains("Error:     Invalid config file"),
        "{stdout}"
    );
    assert!(!stderr.contains("output not applied"), "{stderr}");
}

#[test]
fn malformed_global_config_hint_suggests_setup() {
    let dir = TempDir::new().unwrap();
    write_invalid(dir.path());
    let o = clickup(dir.path()).arg("status").output().unwrap();
    let (stdout, _) = out(&o);
    assert!(
        stdout.contains("Hint:      Fix the TOML in") && stdout.contains("clickup-cli setup"),
        "{stdout}"
    );
}

/// An optional-task command must not be broken by an unreadable config when
/// the branch offers no task ID: outside a repo, or on `main`.
#[tokio::test]
async fn unreadable_config_does_not_break_optional_task_commands_without_a_branch_id() {
    for branch in [None, Some("main")] {
        let dir = TempDir::new().unwrap();
        write_invalid(dir.path());
        if let Some(b) = branch {
            git_init_with_branch(dir.path(), b);
        }
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/team/9001/time_entries"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data":[]})))
            .expect(1)
            .mount(&server)
            .await;
        let o = clickup(dir.path())
            .env("CLICKUP_API_URL", server.uri())
            .env("CLICKUP_TOKEN", "pk_env_fixture")
            .env("CLICKUP_WORKSPACE", "9001")
            .args(["time", "list"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{:?}: {}", branch, out(&o).1);
    }
}

#[test]
fn a_config_path_under_a_plain_file_is_missing_not_an_error() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("plain"), "").unwrap();
    let o = clickup(dir.path())
        .env(
            "CLICKUP_CONFIG",
            dir.path().join("plain").join("config.toml"),
        )
        .arg("status")
        .output()
        .unwrap();
    let (stdout, _) = out(&o);
    assert!(o.status.success());
    assert!(stdout.contains("Token:     (not configured)"), "{stdout}");
    assert!(!stdout.contains("Error:"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn a_dangling_config_symlink_is_reported() {
    let dir = TempDir::new().unwrap();
    std::os::unix::fs::symlink(dir.path().join("gone.toml"), dir.path().join("config.toml"))
        .unwrap();
    let o = clickup(dir.path()).arg("status").output().unwrap();
    let (stdout, _) = out(&o);
    assert!(o.status.success());
    assert!(
        stdout.contains("Error:     Config ")
            && stdout.contains("symlink whose target does not exist"),
        "{stdout}"
    );
    assert!(stdout.contains("Hint:      Fix or remove "), "{stdout}");
    assert!(!stdout.contains("(not configured)"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn a_permission_denied_config_is_reported_with_a_fix_hint() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, format!("[auth]\ntoken = \"{SECRET}\"\n")).unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&config).is_ok() {
        return; // running as root: permissions are not enforced
    }
    let o = clickup(dir.path()).arg("status").output().unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (stdout, stderr) = out(&o);
    assert!(o.status.success());
    assert!(
        stdout.contains("Error:     Cannot read config "),
        "{stdout}"
    );
    assert!(stdout.contains("Hint:      Fix or remove "), "{stdout}");
    assert!(
        !stdout.contains("clickup-cli setup' to replace"),
        "{stdout}"
    );
    assert!(!stdout.contains(SECRET) && !stderr.contains(SECRET));
}

#[tokio::test]
async fn branch_detection_fails_closed_on_an_invalid_config() {
    let dir = TempDir::new().unwrap();
    write_invalid(dir.path());
    // A branch whose task ID would be used if detection silently re-enabled.
    git_init_with_branch(dir.path(), "feat/CU-abc123-thing");
    let server = MockServer::start().await;
    let o = clickup(dir.path())
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_env_fixture")
        .env("CLICKUP_WORKSPACE", "9001")
        .args(["task", "get"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert_eq!(o.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("branch detection cannot check [git] enabled"),
        "{stderr}"
    );
    assert!(!stderr.contains(SECRET));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn mcp_serve_warns_about_an_invalid_config_and_starts_without_a_workspace() {
    let dir = TempDir::new().unwrap();
    let config = write_invalid(dir.path());
    let o = clickup(dir.path())
        .env("CLICKUP_TOKEN", "pk_env_fixture")
        .args(["mcp", "serve"])
        .write_stdin("")
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert!(o.status.success(), "{stderr}");
    assert!(
        stderr.contains("warning: Invalid config file")
            && stderr.contains(&config.display().to_string())
            && stderr.contains("starting with no default workspace"),
        "{stderr}"
    );
    // Warned once, not again by the output-default lookup.
    assert_eq!(stderr.matches("Invalid config file").count(), 1, "{stderr}");
    assert!(!stderr.contains(SECRET));
}

#[test]
fn mcp_serve_without_a_config_still_starts() {
    let dir = TempDir::new().unwrap();
    let o = clickup(dir.path())
        .env("CLICKUP_TOKEN", "pk_env_fixture")
        .args(["mcp", "serve"])
        .write_stdin("")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", out(&o).1);
}

#[cfg(unix)]
#[test]
fn a_dangling_project_symlink_is_reported_not_skipped() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    std::fs::write(
        &global,
        "[auth]\ntoken = \"pk_global_fixture\"\n[defaults]\nworkspace_id = \"111\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        dir.path().join("gone.toml"),
        dir.path().join(".clickup.toml"),
    )
    .unwrap();
    let o = clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .arg("status")
        .output()
        .unwrap();
    let (stdout, _) = out(&o);
    assert!(o.status.success());
    assert!(
        stdout.contains("Error:     Config ")
            && stdout.contains(".clickup.toml is a symlink whose target does not exist"),
        "{stdout}"
    );
    assert!(!stdout.contains("Workspace: 111"), "{stdout}");
}

#[tokio::test]
async fn setup_refuses_a_dangling_config_symlink_before_any_request() {
    let dir = TempDir::new().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("gone.toml"), dir.path().join("config.toml"))
        .unwrap();
    #[cfg(not(unix))]
    std::fs::create_dir(dir.path().join("config.toml")).unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    let o = clickup(dir.path())
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_new_fixture"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert_eq!(o.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Hint:    Fix or remove "), "{stderr}");
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(!dir.path().join("config.toml.bak").exists());
}

#[test]
fn an_empty_clickup_config_has_its_own_hint() {
    let dir = TempDir::new().unwrap();
    let o = clickup(dir.path())
        .env("CLICKUP_CONFIG", "")
        .env("CLICKUP_TOKEN", "pk_env_fixture")
        .args(["workspace", "seats"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert_eq!(o.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("CLICKUP_CONFIG must not be empty"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Hint:    Unset CLICKUP_CONFIG or point it at a config file"),
        "{stderr}"
    );
    assert!(!stderr.contains("clickup-cli setup"), "{stderr}");
}

#[tokio::test]
async fn setup_with_a_rejected_token_leaves_a_malformed_config_alone() {
    let dir = TempDir::new().unwrap();
    let config = write_invalid(dir.path());
    let before = std::fs::read(&config).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({"err":"no"})))
        .mount(&server)
        .await;
    let o = clickup(dir.path())
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_rejected_fixture"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert!(!o.status.success(), "{stderr}");
    assert!(!stderr.contains("will be replaced"), "{stderr}");
    assert!(!dir.path().join("config.toml.bak").exists());
    assert_eq!(std::fs::read(&config).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn logout_reports_a_dangling_config_symlink() {
    let dir = TempDir::new().unwrap();
    std::os::unix::fs::symlink(dir.path().join("gone.toml"), dir.path().join("config.toml"))
        .unwrap();
    let o = clickup(dir.path())
        .args(["auth", "logout"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert_eq!(o.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("symlink whose target does not exist"),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn logout_clears_the_global_token_despite_a_dangling_project_link() {
    let dir = TempDir::new().unwrap();
    let global = global_config_path(dir.path());
    std::fs::write(
        &global,
        "[auth]\ntoken = \"pk_global_fixture\"\n[defaults]\nworkspace_id = \"111\"\n",
    )
    .unwrap();
    let link = dir.path().join(".clickup.toml");
    std::os::unix::fs::symlink(dir.path().join("gone.toml"), &link).unwrap();
    let o = clickup(dir.path())
        .env_remove("CLICKUP_CONFIG")
        .args(["auth", "logout"])
        .output()
        .unwrap();
    let (_, stderr) = out(&o);
    assert_eq!(o.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Removed credentials from"), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "Could not clear credentials from {}",
            // The CLI reports the cwd-resolved path (e.g. /private/var on macOS).
            dir.path()
                .canonicalize()
                .unwrap()
                .join(".clickup.toml")
                .display()
        )),
        "{stderr}"
    );
    assert!(
        stderr.contains("symlink whose target does not exist"),
        "{stderr}"
    );
    assert!(stderr.contains("  hint: Fix or remove "), "{stderr}");
    assert!(
        stderr.contains("Resolve the error(s) above, then run 'clickup-cli auth logout' again"),
        "{stderr}"
    );
    assert!(!stderr.contains("clickup-cli setup"), "{stderr}");
    let saved = clickup_cli::config::Config::load_from(&global).unwrap();
    assert!(saved.auth.token.is_empty());
    assert_eq!(saved.defaults.workspace_id.as_deref(), Some("111"));
    assert!(!stderr.contains("pk_global_fixture"));
}
