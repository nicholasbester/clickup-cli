use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn cli(dir: &TempDir) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir.path())
        .env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("APPDATA", dir.path())
        .env_remove("CLICKUP_TOKEN")
        .env_remove("CLICKUP_OAUTH_TOKEN")
        .env_remove("CLICKUP_OAUTH_CLIENT_ID")
        .env_remove("CLICKUP_OAUTH_CLIENT_SECRET")
        .env_remove("CLICKUP_API_URL")
        .env_remove("CLICKUP_WORKSPACE")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .env_remove("CLICKUP_CLIENT_SECRET")
        .env_remove("CLICKUP_CLIENT_ID")
        .env_remove("CLICKUP_OUTPUT");
    cmd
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
                .set_body_json(serde_json::json!({"teams":[{"id":"123","name":"Fixture"}]})),
        )
        .mount(server)
        .await;
}

#[test]
fn login_without_app_credentials_gives_byo_instructions_and_never_saves() {
    let dir = TempDir::new().unwrap();
    cli(&dir)
        .args(["auth", "login", "--no-browser"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Bring your own ClickUp OAuth app"))
        .stderr(predicate::str::contains("CLICKUP_OAUTH_CLIENT_SECRET"));
    assert!(!dir.path().join("config.toml").exists());
    cli(&dir)
        .args(["--token-kind", "oauth", "auth", "check"])
        .assert()
        .failure();
}

#[test]
fn no_browser_timeout_and_port_conflict_leave_credentials_unchanged() {
    let dir = TempDir::new().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[auth]\ntoken='previous-fixture'\n").unwrap();
    let before = std::fs::read(&config).unwrap();
    cli(&dir)
        .args([
            "auth",
            "login",
            "--no-browser",
            "--client-id",
            "fixture-id",
            "--client-secret",
            "fixture-secret",
            "--redirect-port",
            "0",
            "--login-timeout",
            "1",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("https://app.clickup.com/api?"))
        .stderr(predicate::str::contains("timed out"))
        .stderr(predicate::str::contains("fixture-secret").not());
    assert_eq!(std::fs::read(&config).unwrap(), before);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    cli(&dir)
        .args([
            "auth",
            "login",
            "--no-browser",
            "--client-id",
            "fixture",
            "--client-secret",
            "fixture-secret",
            "--redirect-port",
            &port,
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "Could not bind OAuth loopback port",
        ));
    assert_eq!(std::fs::read(&config).unwrap(), before);
}

#[cfg(not(feature = "keyring"))]
#[test]
fn lean_build_keyring_flag_fails_before_browser_or_persistence() {
    let dir = TempDir::new().unwrap();
    cli(&dir)
        .args([
            "auth",
            "login",
            "--keyring",
            "--no-browser",
            "--client-id",
            "fixture",
            "--client-secret",
            "fixture",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Enable the keyring Cargo feature"))
        .stderr(predicate::str::contains("Authorize this app in your browser").not());
    assert!(!dir.path().join("config.toml").exists());
}

#[tokio::test]
async fn effective_status_cli_mcp_env_flag_and_file_headers_agree() {
    for (source, kind, expected) in [
        ("file", "oauth", "Bearer fixture"),
        ("CLICKUP_OAUTH_TOKEN", "oauth", "Bearer fixture"),
        ("CLICKUP_TOKEN", "personal", "fixture"),
        ("flag", "oauth", "Bearer fixture"),
    ] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/user"))
            .and(header("authorization", expected))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"user":{"id":1,"username":"Fixture User"}})),
            )
            .expect(2)
            .mount(&server)
            .await;
        std::fs::write(
            dir.path().join("config.toml"),
            "[auth]\ntoken='fixture'\nkind='oauth'\n[defaults]\nworkspace_id='123'\n",
        )
        .unwrap();
        for mcp in [false, true] {
            let mut cmd = cli(&dir);
            cmd.env("CLICKUP_API_URL", server.uri());
            match source {
                "CLICKUP_TOKEN" => {
                    cmd.env("CLICKUP_TOKEN", "fixture")
                        .env("CLICKUP_OAUTH_TOKEN", "loser");
                }
                "CLICKUP_OAUTH_TOKEN" => {
                    cmd.env("CLICKUP_OAUTH_TOKEN", "fixture");
                }
                "flag" => {
                    cmd.args(["--token", "fixture", "--token-kind", "oauth"])
                        .env("CLICKUP_TOKEN", "loser");
                }
                _ => {}
            }
            if mcp {
                cmd.args(["mcp", "serve"]).write_stdin("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"clickup_whoami\",\"arguments\":{}}}\n")
                    .assert().success().stdout(predicate::str::contains("Fixture User"));
            } else {
                cmd.args(["auth", "status", "--output", "json"])
                    .assert()
                    .success()
                    .stdout(predicate::str::contains(format!("\"kind\": \"{kind}\"")))
                    .stdout(predicate::str::contains(format!(
                        "\"source\": \"{source}\""
                    )))
                    .stdout(predicate::str::contains("Fixture User"))
                    .stdout(predicate::str::contains("fixture").not());
            }
        }
    }
}

#[test]
fn logout_clears_fixture_only_preserves_defaults_and_does_not_claim_revocation() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[auth]\ntoken='fixture'\nkind='oauth'\n[defaults]\nworkspace_id='123'\n[git]\nenabled=false").unwrap();
    cli(&dir)
        .args(["auth", "logout"])
        .env("CLICKUP_TOKEN", "env-fixture")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "Environment/flag tokens are unchanged",
        ))
        .stderr(predicate::str::contains("Revoke OAuth app access"));
    let config = clickup_cli::config::Config::load_from(&file).unwrap();
    assert!(config.auth.token.is_empty());
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(!saved.contains("kind ="));
    assert!(!saved.contains("storage ="));
    assert_eq!(
        config.auth.kind,
        clickup_cli::auth_token::TokenKind::Personal
    );
    assert_eq!(config.defaults.workspace_id.as_deref(), Some("123"));
    assert_eq!(config.git.enabled, Some(false));
}

#[tokio::test]
async fn personal_setup_still_uses_bare_header_and_saves_personal_kind() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .and(header("authorization", "pk_fixture"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"user":{"username":"Fixture"}})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .and(header("authorization", "pk_fixture"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"teams":[{"id":"123","name":"Fixture"}]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    cli(&dir)
        .args(["setup", "--token", "pk_fixture"])
        .env("CLICKUP_API_URL", server.uri())
        .assert()
        .success();
    let config = clickup_cli::config::Config::load_from(&dir.path().join("config.toml")).unwrap();
    assert_eq!(config.auth.token, "pk_fixture");
    assert_eq!(
        config.auth.kind,
        clickup_cli::auth_token::TokenKind::Personal
    );
    assert_eq!(config.defaults.workspace_id.as_deref(), Some("123"));
}

#[test]
fn agent_config_init_records_explicit_oauth_kind_and_setup_rejects_wrong_kind() {
    let dir = TempDir::new().unwrap();
    cli(&dir)
        .args([
            "agent-config",
            "init",
            "--token",
            "fixture",
            "--token-kind",
            "oauth",
            "--workspace",
            "123",
        ])
        .assert()
        .success();
    let project =
        clickup_cli::config::Config::load_from(&dir.path().join(".clickup.toml")).unwrap();
    assert_eq!(project.auth.kind, clickup_cli::auth_token::TokenKind::Oauth);
    assert_eq!(project.auth.token, "fixture");
    cli(&dir)
        .args(["setup", "--token", "fixture", "--token-kind", "oauth"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("setup configures personal tokens"));
}

#[tokio::test]
async fn ancestor_keychain_marker_selects_project_config_without_native_lookup_when_flag_overrides()
{
    let dir = TempDir::new().unwrap();
    let nested = dir.path().join("nested/deeper");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[auth]\nkind='oauth'\nstorage='keychain'\n[defaults]\nworkspace_id='project'",
    )
    .unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/project/seats"))
        .and(header("authorization", "flag-fixture"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;
    cli(&dir)
        .current_dir(&nested)
        .env_remove("CLICKUP_CONFIG")
        .env("CLICKUP_API_URL", server.uri())
        .args(["--token", "flag-fixture", "workspace", "seats"])
        .assert()
        .success();
}

// ── Shared code exchange and safety modes (#7) ───────────────────────────

#[test]
fn login_is_refused_under_dry_run_and_read_only_before_binding_or_saving() {
    let dir = TempDir::new().unwrap();
    // Hold the redirect port: a refusal must come before any bind attempt.
    let _busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = _busy.local_addr().unwrap().port().to_string();
    let login = [
        "auth",
        "login",
        "--no-browser",
        "--client-id",
        "id",
        "--client-secret",
        "s3cr3t",
        "--redirect-port",
        &port,
    ];
    for (flag, env) in [
        ("--dry-run", None),
        ("--read-only", None),
        ("", Some("CLICKUP_DRY_RUN")),
        ("", Some("CLICKUP_READ_ONLY")),
    ] {
        let mut cmd = cli(&dir);
        if let Some(env) = env {
            cmd.env(env, "1");
        } else {
            cmd.arg(flag);
        }
        let out = cmd.args(login).assert().code(1).get_output().clone();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains("auth login is refused"), "{stderr}");
        assert!(!stderr.contains("s3cr3t"), "{stderr}");
        assert!(!stderr.contains("Could not bind"), "{stderr}");
    }
    assert!(!dir.path().join("config.toml").exists());
}

#[tokio::test]
async fn oauth_token_dry_run_prints_redacted_plan_and_sends_nothing() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let out = cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["--dry-run", "auth", "oauth-token", "--client-id", "cid"])
        .args(["--client-secret", "S3CR3T", "--code", "C0DE"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("/v2/oauth/token"), "{stdout}");
    assert!(stdout.contains("cid"), "{stdout}");
    assert!(
        !stdout.contains("S3CR3T") && !stdout.contains("C0DE"),
        "{stdout}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["--read-only", "auth", "oauth-token", "--client-id", "cid"])
        .args(["--client-secret", "S3CR3T", "--code", "C0DE"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("read-only"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn oauth_token_failure_is_not_retried_and_does_not_echo_the_body() {
    for status in [400u16, 401, 429, 500, 501, 503] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2/oauth/token"))
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_json(serde_json::json!({"err": "bad S3CR3T / C0DE"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let out = cli(&dir)
            .env("CLICKUP_API_URL", server.uri())
            .args(["auth", "oauth-token", "--client-id", "cid"])
            .args(["--client-secret", "S3CR3T", "--code", "C0DE"])
            .assert()
            .failure()
            .get_output()
            .clone();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains(&format!("HTTP {status}")), "{stderr}");
        assert!(stderr.contains(&format!("Status:  {status}")), "{stderr}");
        assert!(stderr.contains("single-use"), "{stderr}");
        assert!(
            !stderr.contains("check whether the change was applied"),
            "{stderr}"
        );
        let expected_exit = match status {
            401 => 2,
            429 => 4,
            500..=599 => 5,
            _ => 1,
        };
        assert_eq!(out.status.code(), Some(expected_exit), "{status}");
        assert!(
            !stderr.contains("S3CR3T") && !stderr.contains("C0DE"),
            "{stderr}"
        );
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1, "status {status} was retried");
        assert!(reqs[0].headers.get("authorization").is_none());
    }
}

// ── Round-1 review (#7) ──────────────────────────────────────────────────

#[tokio::test]
async fn setup_repairs_a_malformed_config() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "this is [not toml").unwrap();
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_repaired_fixture"])
        .assert()
        .success()
        .stderr(predicate::str::contains("config.toml.bak"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
        "this is [not toml"
    );
    let saved = clickup_cli::config::Config::load_from(&config).unwrap();
    assert_eq!(saved.auth.token, "pk_repaired_fixture");
    assert_eq!(saved.defaults.workspace_id.as_deref(), Some("123"));
}

#[test]
fn logout_leaves_files_without_credentials_untouched() {
    let dir = TempDir::new().unwrap();
    let config = dir.path().join("config.toml");
    let text = "[defaults]\nworkspace_id = \"42\"\n# keep this comment\n";
    std::fs::write(&config, text).unwrap();
    cli(&dir)
        .args(["auth", "logout"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Removed credentials").not())
        .stderr(predicate::str::contains("No stored credentials found"))
        .stderr(predicate::str::contains("Logged out").not());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
}

#[test]
fn status_masks_the_token_and_does_not_read_the_keychain() {
    let dir = TempDir::new().unwrap();
    let full = "pk_1234567890_ABCDEFGH";
    cli(&dir)
        .env("CLICKUP_TOKEN", full)
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains("pk_123...EFGH"))
        .stdout(predicate::str::contains(full).not())
        .stdout(predicate::str::contains("Source:    CLICKUP_TOKEN"));
    std::fs::write(
        dir.path().join("config.toml"),
        "[auth]\nkind = \"oauth\"\nstorage = \"keychain\"\n",
    )
    .unwrap();
    // Offline: a keychain-backed config is described, never read (a read
    // would fail or prompt in this headless test).
    cli(&dir)
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains("in OS keychain; not read"))
        .stdout(predicate::str::contains("Auth:      oauth"))
        .stdout(predicate::str::contains("Source:    keychain"));
}

#[tokio::test]
async fn explicit_config_disables_project_output_default() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\noutput = \"json\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[auth]\ntoken = \"pk_fixture\"\n",
    )
    .unwrap();
    let whoami = |explicit: bool| {
        let mut cmd = cli(&dir);
        cmd.env("CLICKUP_API_URL", server.uri())
            .env("CLICKUP_TOKEN", "pk_fixture");
        if !explicit {
            cmd.env_remove("CLICKUP_CONFIG");
        }
        let out = cmd.args(["auth", "whoami"]).assert().success();
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    };
    // Control: without CLICKUP_CONFIG the project file's output applies.
    assert!(whoami(false).trim_start().starts_with(['{', '[']));
    // With CLICKUP_CONFIG the project file is not consulted at all.
    assert!(!whoami(true).trim_start().starts_with(['{', '[']));
}

#[tokio::test]
async fn oauth_app_credentials_come_from_either_env_spelling() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for (id_var, secret_var) in [
        ("CLICKUP_OAUTH_CLIENT_ID", "CLICKUP_OAUTH_CLIENT_SECRET"),
        ("CLICKUP_CLIENT_ID", "CLICKUP_CLIENT_SECRET"),
    ] {
        server.reset().await;
        Mock::given(method("POST"))
            .and(path("/v2/oauth/token"))
            .and(wiremock::matchers::body_json(
                serde_json::json!({"client_id":"env-id","client_secret":"env-secret","code":"c"}),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token":"t"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        cli(&dir)
            .env("CLICKUP_API_URL", server.uri())
            .env(id_var, "env-id")
            .env(secret_var, "env-secret")
            .args(["-q", "auth", "oauth-token", "--code", "c"])
            .assert()
            .success()
            .stdout(predicate::str::contains("t"));
        server.verify().await;
        // auth login accepts the same variables: it gets past the
        // missing-credentials check to the --dry-run refusal.
        cli(&dir)
            .env(id_var, "env-id")
            .env(secret_var, "env-secret")
            .args(["--dry-run", "auth", "login", "--no-browser"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("auth login is refused"));
    }
}

#[test]
fn empty_token_after_logout_says_not_configured() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[auth]\n").unwrap();
    cli(&dir)
        .args(["auth", "check"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("Not configured"))
        .stderr(predicate::str::contains("nonempty").not());
}

#[test]
fn login_errors_do_not_suggest_running_setup() {
    let dir = TempDir::new().unwrap();
    cli(&dir)
        .args(["--read-only", "auth", "login", "--no-browser"])
        .args(["--client-id", "id", "--client-secret", "s"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("auth login is refused"))
        .stderr(predicate::str::contains("clickup-cli setup").not());
}

#[tokio::test]
async fn oauth_token_warns_when_the_secret_goes_to_a_non_default_api_host() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/oauth/token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token":"t"})),
        )
        .mount(&server)
        .await;
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["auth", "oauth-token", "--client-id", "cid"])
        .args(["--client-secret", "s", "--code", "c"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "warning: the API base URL is {}",
            server.uri()
        )));
}

// Without the keyring feature (the CI lean job) the old keychain record cannot
// be removed; switching to a file token must still succeed. Not run with the
// feature on, where it would touch the developer's real keychain.
#[cfg(not(feature = "keyring"))]
#[tokio::test]
async fn setup_over_a_keychain_marker_works_without_keychain_support() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[auth]\nkind = \"oauth\"\nstorage = \"keychain\"\n",
    )
    .unwrap();
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_file_fixture"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "could not remove the previous OS keychain credential",
        ));
    let saved = clickup_cli::config::Config::load_from(&config).unwrap();
    assert_eq!(saved.auth.token, "pk_file_fixture");
    assert_eq!(saved.auth.storage, clickup_cli::config::TokenStorage::File);
    // logout still fails closed on a keychain marker, naming the manual escape.
    std::fs::write(&config, "[auth]\nstorage = \"keychain\"\n").unwrap();
    cli(&dir)
        .args(["auth", "logout"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("storage = \"keychain\""));
}

#[tokio::test]
async fn explicitly_empty_client_flags_do_not_fall_back_to_env() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for flag in ["--client-id", "--client-secret"] {
        let mut args = vec!["auth", "oauth-token", "--code", "c"];
        args.extend([flag, ""]);
        cli(&dir)
            .env("CLICKUP_API_URL", server.uri())
            .env("CLICKUP_OAUTH_CLIENT_ID", "env-id")
            .env("CLICKUP_OAUTH_CLIENT_SECRET", "env-secret")
            .args(&args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "{flag} must not be empty"
            )));
        cli(&dir)
            .env("CLICKUP_OAUTH_CLIENT_ID", "env-id")
            .env("CLICKUP_OAUTH_CLIENT_SECRET", "env-secret")
            .args(["auth", "login", "--no-browser", flag, ""])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "{flag} must not be empty"
            )));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn login_client_secret_reads_at_path_and_rejects_an_empty_file() {
    let dir = TempDir::new().unwrap();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "file-secret\n").unwrap();
    let at = format!("@{}", secret.display());
    // Resolved from the file: passes the credential check and reaches the
    // --dry-run refusal (a literal "@..." would too, so also check it is read).
    cli(&dir)
        .args([
            "--dry-run",
            "auth",
            "login",
            "--no-browser",
            "--client-id",
            "id",
        ])
        .args(["--client-secret", &at])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("auth login is refused"));
    let missing = format!("@{}", dir.path().join("missing.txt").display());
    cli(&dir)
        .args([
            "--dry-run",
            "auth",
            "login",
            "--no-browser",
            "--client-id",
            "id",
        ])
        .args(["--client-secret", &missing])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("auth login is refused").not());
    let empty = dir.path().join("empty.txt");
    std::fs::write(&empty, "\n").unwrap();
    cli(&dir)
        .args(["auth", "login", "--no-browser", "--client-id", "id"])
        .arg("--client-secret")
        .arg(format!("@{}", empty.display()))
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "--client-secret must not be empty",
        ));
}

#[tokio::test]
async fn workspace_picker_on_closed_stdin_fails_clearly() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"user":{"username":"fixture"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/team"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"teams":[{"id":"1","name":"A"},{"id":"2","name":"B"}]}),
        ))
        .mount(&server)
        .await;
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_fixture"])
        .write_stdin("")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "No workspace selected: stdin is closed. Pass --workspace ID or set CLICKUP_WORKSPACE",
        ));
    assert!(!dir.path().join("config.toml").exists());

    // Following the advice works: --workspace, or CLICKUP_WORKSPACE, skips
    // the picker even with stdin closed.
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["--workspace", "2", "setup", "--token", "pk_fixture"])
        .write_stdin("")
        .assert()
        .success();
    let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    assert!(saved.contains("workspace_id = \"2\""), "{saved}");

    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_WORKSPACE", "1")
        .args(["setup", "--token", "pk_fixture"])
        .write_stdin("")
        .assert()
        .success();
    let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    assert!(saved.contains("workspace_id = \"1\""), "{saved}");

    // A stale CLICKUP_WORKSPACE is an error that names where the id came from.
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_WORKSPACE", "9")
        .args(["setup", "--token", "pk_other"])
        .write_stdin("")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "Workspace 9 (from --workspace or CLICKUP_WORKSPACE) is not authorized for this token",
        ));
    let saved_after = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
    assert_eq!(
        saved_after, saved,
        "a refused setup must not change the config"
    );
}

// ── setup --oauth, prompting and the remembered client ID ─────────────────

#[test]
fn setup_token_and_oauth_together_is_a_usage_error() {
    let dir = TempDir::new().unwrap();
    cli(&dir)
        .args(["setup", "--token", "pk_x", "--oauth"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("cannot be combined with --token"));
    assert!(!dir.path().join("config.toml").exists());
}

#[test]
fn setup_no_browser_with_a_token_is_a_usage_error() {
    let dir = TempDir::new().unwrap();
    for args in [
        vec!["setup", "--token", "pk_x", "--no-browser"],
        vec!["--token", "pk_x", "setup", "--no-browser"],
    ] {
        cli(&dir)
            .args(&args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "--no-browser applies to the OAuth login",
            ));
    }
    assert!(!dir.path().join("config.toml").exists());
}

#[tokio::test]
async fn setup_oauth_is_refused_under_read_only_before_any_request() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for flag in ["--read-only", "--dry-run"] {
        cli(&dir)
            .env("CLICKUP_API_URL", server.uri())
            .env("CLICKUP_OAUTH_CLIENT_ID", "id")
            .env("CLICKUP_OAUTH_CLIENT_SECRET", "s3cr3t")
            .args([flag, "setup", "--oauth"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("as is setup --oauth"))
            .stderr(predicate::str::contains("s3cr3t").not());
    }
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(!dir.path().join("config.toml").exists());
}

#[test]
fn non_interactive_login_without_credentials_keeps_the_byo_error() {
    // stdin is empty and stderr is captured: not a terminal, so no prompt
    // (and no hang); the existing error is unchanged, for setup --oauth too.
    let dir = TempDir::new().unwrap();
    for args in [
        vec!["auth", "login", "--no-browser"],
        vec!["setup", "--oauth"],
    ] {
        cli(&dir)
            .args(&args)
            .write_stdin("")
            .assert()
            .code(1)
            .stderr(predicate::str::contains("Bring your own ClickUp OAuth app"));
    }
}

#[test]
fn setup_oauth_with_env_or_saved_client_id_reaches_the_listener() {
    let dir = TempDir::new().unwrap();
    // Occupy the default redirect port: reaching "Could not bind" proves the
    // flow got past credential resolution and the safety refusal (and that
    // nothing was opened in a browser, which happens after binding). --no-browser
    // too, in case the port frees up: a test must never open a real browser.
    let _busy = std::net::TcpListener::bind(("127.0.0.1", 53682));
    cli(&dir)
        .env("CLICKUP_OAUTH_CLIENT_ID", "env-id")
        .env("CLICKUP_OAUTH_CLIENT_SECRET", "env-secret")
        .args(["setup", "--oauth", "--no-browser"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "Could not bind OAuth loopback port",
        ));
    // A saved [oauth] client_id stands in for the ID; only the secret is needed.
    std::fs::write(
        dir.path().join("config.toml"),
        "[oauth]\nclient_id = \"saved-id\"\n",
    )
    .unwrap();
    cli(&dir)
        .env("CLICKUP_OAUTH_CLIENT_SECRET", "env-secret")
        .args(["setup", "--oauth", "--no-browser"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "Could not bind OAuth loopback port",
        ));
}

/// Run `auth login --no-browser --redirect-port 0` as a real process, answer
/// its callback, and return (exit status, stderr).
async fn run_login_round_trip(
    dir: &TempDir,
    server: &MockServer,
    extra_args: &[&str],
    envs: &[(&str, &str)],
) -> (std::process::ExitStatus, String) {
    use std::io::BufRead;
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_clickup-cli"));
    cmd.current_dir(dir.path())
        .env("CLICKUP_CONFIG", dir.path().join("config.toml"))
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("CLICKUP_API_URL", server.uri());
    for name in [
        "CLICKUP_TOKEN",
        "CLICKUP_OAUTH_TOKEN",
        "CLICKUP_OAUTH_CLIENT_ID",
        "CLICKUP_OAUTH_CLIENT_SECRET",
        "CLICKUP_CLIENT_ID",
        "CLICKUP_CLIENT_SECRET",
        "CLICKUP_WORKSPACE",
        "CLICKUP_DRY_RUN",
        "CLICKUP_READ_ONLY",
        "CLICKUP_OUTPUT",
    ] {
        cmd.env_remove(name);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.args(["auth", "login", "--no-browser", "--redirect-port", "0"])
        .args(["--login-timeout", "20"])
        .args(extra_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut all = String::new();
        for line in std::io::BufReader::new(stderr).lines() {
            let line = line.unwrap();
            if line.starts_with("https://app.clickup.com/api?") {
                let _ = tx.send(line.clone());
            }
            all.push_str(&line);
            all.push('\n');
        }
        all
    });
    let url = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("login printed no authorization URL");
    let url = url::Url::parse(&url).unwrap();
    let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    let callback = format!(
        "{}?code=fixture-code&state={}",
        pairs["redirect_uri"], pairs["state"]
    );
    let response = reqwest::get(callback).await.unwrap();
    assert_eq!(response.status(), 200);
    let status = tokio::task::spawn_blocking(move || child.wait().unwrap())
        .await
        .unwrap();
    (status, reader.join().unwrap())
}

async fn mock_exchange_for(server: &MockServer, client_id: &str) {
    Mock::given(method("POST"))
        .and(path("/v2/oauth/token"))
        .and(wiremock::matchers::body_json(serde_json::json!({
            "client_id": client_id,
            "client_secret": "the-secret-value",
            "code": "fixture-code",
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"access_token": "oauth-fixture-token"})),
        )
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn login_remembers_the_client_id_and_reuses_it_without_the_secret_on_disk() {
    let dir = TempDir::new().unwrap();
    let config = dir.path().join("config.toml");
    let secret = [("CLICKUP_OAUTH_CLIENT_SECRET", "the-secret-value")];

    // 1. First login with an explicit client ID: it is remembered.
    let server = MockServer::start().await;
    mock_identity(&server).await;
    mock_exchange_for(&server, "first-id").await;
    let (status, stderr) =
        run_login_round_trip(&dir, &server, &["--client-id", "first-id"], &secret).await;
    assert!(status.success(), "{stderr}");
    server.verify().await;
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("[oauth]\nclient_id = \"first-id\""), "{text}");
    assert!(!text.contains("the-secret-value"), "secret written: {text}");

    // 2. Re-login with only the secret: the saved ID is sent.
    let server = MockServer::start().await;
    mock_identity(&server).await;
    mock_exchange_for(&server, "first-id").await;
    let (status, stderr) = run_login_round_trip(&dir, &server, &[], &secret).await;
    assert!(status.success(), "{stderr}");
    server.verify().await;

    // 3. Env overrides the saved ID (and the new ID is remembered).
    let server = MockServer::start().await;
    mock_identity(&server).await;
    mock_exchange_for(&server, "env-id").await;
    let (status, stderr) = run_login_round_trip(
        &dir,
        &server,
        &[],
        &[secret[0], ("CLICKUP_OAUTH_CLIENT_ID", "env-id")],
    )
    .await;
    assert!(status.success(), "{stderr}");
    server.verify().await;
    let saved = clickup_cli::config::Config::load_from(&config).unwrap();
    assert_eq!(saved.oauth.client_id.as_deref(), Some("env-id"));
    assert_eq!(saved.auth.token, "oauth-fixture-token");
    assert!(!std::fs::read_to_string(&config)
        .unwrap()
        .contains("the-secret-value"));

    // 4. status shows the saved client ID.
    cli(&dir)
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "OAuth app: env-id (saved client ID)",
        ));

    // 5. logout clears the token but keeps [oauth].
    cli(&dir).args(["auth", "logout"]).assert().success();
    let after = clickup_cli::config::Config::load_from(&config).unwrap();
    assert!(after.auth.token.is_empty());
    assert_eq!(after.oauth.client_id.as_deref(), Some("env-id"));
}

#[test]
fn status_does_not_mention_an_oauth_app_when_none_is_saved() {
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[auth]\ntoken = \"pk_1234567890_ABCDEFGH\"\n",
    )
    .unwrap();
    cli(&dir)
        .arg("status")
        .assert()
        .success()
        .stdout(predicate::str::contains("OAuth app").not());
}

#[tokio::test]
async fn personal_setup_keeps_a_saved_oauth_client_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mock_identity(&server).await;
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[auth]\nkind = \"oauth\"\ntoken = \"old-oauth\"\n\n[oauth]\nclient_id = \"keep-me\"\n",
    )
    .unwrap();
    cli(&dir)
        .env("CLICKUP_API_URL", server.uri())
        .args(["setup", "--token", "pk_personal_fixture"])
        .assert()
        .success();
    let saved = clickup_cli::config::Config::load_from(&config).unwrap();
    assert_eq!(saved.auth.token, "pk_personal_fixture");
    assert_eq!(saved.oauth.client_id.as_deref(), Some("keep-me"));
}
