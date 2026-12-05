//! Test gaps from #180, asserted through the binary against a local mock:
//! exit codes 2 (401/403), 3 (404) and 4 (429 past the one retry) for a read
//! and a write in text and JSON output; upload 403/429 exit codes; numeric
//! `-q` IDs on `guest get` and `member list --task`; multi-page `start_id`
//! walking for `comment list` and `comment replies`; and `[defaults]` keys
//! merging between the project and global config.
//!
//! Every command runs with HOME / XDG_CONFIG_HOME / CLICKUP_CONFIG inside a
//! temp dir, a fake token and fake IDs. The real ClickUp API is never called.

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// A command isolated from the developer's real config and env.
fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("APPDATA", dir.join("xdg"))
        .env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_180")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_OAUTH_TOKEN")
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_OUTPUT")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .env_remove("CLICKUP_MCP_DRY_RUN")
        .env_remove("CLICKUP_MCP_READ_ONLY")
        .env_remove("CLICKUP_MCP_PROFILE");
    cmd
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

async fn count(server: &MockServer, verb: &str, endpoint: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == verb && r.url.path() == endpoint)
        .count()
}

/// The JSON error object on stderr under `--output json`. Every stderr line
/// must parse as JSON (#195) and the error must be the last line. Only a 429
/// may (and must) be preceded by one line, the `rate_limited` note
/// announcing its one retry.
fn json_error(stderr: &str, status: u16) -> Value {
    let lines: Vec<Value> = stderr
        .lines()
        .map(|l| {
            serde_json::from_str(l)
                .unwrap_or_else(|e| panic!("stderr line is not JSON ({e}): {l:?} in {stderr}"))
        })
        .collect();
    let (error, notes) = lines
        .split_last()
        .unwrap_or_else(|| panic!("no JSON error on stderr: {stderr}"));
    if status == 429 {
        assert_eq!(notes.len(), 1, "429 retry note missing: {stderr}");
        assert_eq!(notes[0]["note"], json!("rate_limited"), "{stderr}");
        assert_eq!(notes[0]["retry_after_secs"], json!(1), "{stderr}");
    } else {
        assert!(
            notes.is_empty(),
            "stderr must be only the JSON error: {stderr}"
        );
    }
    error.clone()
}

/// The `err` text the mock sends for `status`.
fn error_text(status: u16) -> String {
    error_body(status)["err"].as_str().unwrap().to_string()
}

/// The fields every JSON error must carry for `status`. The message is the
/// mock's `err` text. 401/403/404 always carry a hint; a 429 without an
/// `X-RateLimit-Reset` has no known retry delay, so its hint is null.
fn assert_json_error(err: &Value, status: u16, expected_exit: i32) {
    assert_eq!(err["error"], json!(true), "{err}");
    assert_eq!(err["exit_code"], json!(expected_exit), "{err}");
    assert_eq!(err["status"], json!(status), "{err}");
    let message = err["message"].as_str().unwrap_or_default();
    assert!(message.contains(&error_text(status)), "{err}");
    if status == 429 {
        assert_eq!(err["hint"], Value::Null, "{err}");
    } else {
        assert!(err["hint"].as_str().is_some_and(|h| !h.is_empty()), "{err}");
    }
}

/// The error body ClickUp sends for each status.
fn error_body(status: u16) -> Value {
    match status {
        401 => json!({"err": "Token invalid", "ECODE": "OAUTH_025"}),
        403 => json!({"err": "Team not authorized", "ECODE": "OAUTH_027"}),
        404 => json!({"err": "Not found", "ECODE": "ITEM_013"}),
        429 => json!({"err": "Rate limit reached", "ECODE": "APP_002"}),
        _ => unreachable!(),
    }
}

/// Run `args` against an endpoint that always answers `status`, first with
/// table output and then with `--output json`, and assert the exit code,
/// the stderr shape and how often the request was sent.
async fn assert_status_exit(
    status: u16,
    verb: &str,
    endpoint: &str,
    args: &[&str],
    expected_exit: i32,
) {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // No X-RateLimit-Reset: a 429 waits one second and is retried once.
    Mock::given(method(verb))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(status).set_body_json(error_body(status)))
        .mount(&server)
        .await;
    // 429 is retried once for every method; nothing else is retried.
    let sends = if status == 429 { 2 } else { 1 };

    let out = clickup(dir.path(), &server).args(args).output().unwrap();
    let stderr = stderr_of(&out);
    assert_eq!(
        out.status.code(),
        Some(expected_exit),
        "{args:?} on {status}: {stderr}"
    );
    assert!(stdout_of(&out).is_empty(), "{args:?}: {}", stdout_of(&out));
    if status == 429 {
        // The one retry is announced before the error.
        assert!(
            stderr.starts_with("Rate limited. Waiting"),
            "{args:?}: {stderr}"
        );
        assert!(stderr.contains("\nError: "), "{args:?}: {stderr}");
    } else {
        assert!(stderr.starts_with("Error: "), "{args:?}: {stderr}");
    }
    assert!(
        stderr.contains(&format!("Status:  {status}")),
        "{args:?}: {stderr}"
    );
    assert_eq!(count(&server, verb, endpoint).await, sends, "{args:?}");

    let out = clickup(dir.path(), &server)
        .args(["--output", "json"])
        .args(args)
        .output()
        .unwrap();
    let stderr = stderr_of(&out);
    assert_eq!(
        out.status.code(),
        Some(expected_exit),
        "{args:?} json on {status}: {stderr}"
    );
    assert!(stdout_of(&out).is_empty(), "{args:?}: {}", stdout_of(&out));
    assert_json_error(&json_error(&stderr, status), status, expected_exit);
    assert_eq!(count(&server, verb, endpoint).await, 2 * sends, "{args:?}");
}

const READ: (&str, &str, &[&str]) = ("GET", "/v2/task/9001", &["task", "get", "9001"]);
const WRITE: (&str, &str, &[&str]) = (
    "POST",
    "/v2/space/9001/folder",
    &["folder", "create", "--space", "9001", "--name", "F"],
);

// ── Exit code 2: 401 and 403 ─────────────────────────────────────────────────

#[tokio::test]
async fn read_401_exits_2() {
    assert_status_exit(401, READ.0, READ.1, READ.2, 2).await;
}

#[tokio::test]
async fn write_401_exits_2() {
    assert_status_exit(401, WRITE.0, WRITE.1, WRITE.2, 2).await;
}

#[tokio::test]
async fn read_403_exits_2() {
    assert_status_exit(403, READ.0, READ.1, READ.2, 2).await;
}

#[tokio::test]
async fn write_403_exits_2() {
    assert_status_exit(403, WRITE.0, WRITE.1, WRITE.2, 2).await;
}

// ── Exit code 3: 404 ─────────────────────────────────────────────────────────

#[tokio::test]
async fn read_404_exits_3() {
    assert_status_exit(404, READ.0, READ.1, READ.2, 3).await;
}

#[tokio::test]
async fn write_404_exits_3() {
    assert_status_exit(404, WRITE.0, WRITE.1, WRITE.2, 3).await;
}

/// A DELETE as well, since deletes are the writes agents retry most.
#[tokio::test]
async fn delete_404_exits_3() {
    assert_status_exit(
        404,
        "DELETE",
        "/v2/task/9001",
        &["task", "delete", "9001"],
        3,
    )
    .await;
}

// ── Exit code 4: 429 after the one retry ─────────────────────────────────────

#[tokio::test]
async fn read_429_past_retry_exits_4() {
    assert_status_exit(429, READ.0, READ.1, READ.2, 4).await;
}

#[tokio::test]
async fn write_429_past_retry_exits_4() {
    assert_status_exit(429, WRITE.0, WRITE.1, WRITE.2, 4).await;
}

// ── Uploads map 403 and 429 like every other request ─────────────────────────

fn upload_args(file: &Path) -> Vec<String> {
    vec![
        "attachment".into(),
        "upload".into(),
        file.to_string_lossy().into_owned(),
        "--task".into(),
        "9001".into(),
    ]
}

async fn assert_upload_exit(status: u16, expected_exit: i32) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "hello").unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/task/9001/attachment"))
        .respond_with(ResponseTemplate::new(status).set_body_json(error_body(status)))
        .mount(&server)
        .await;
    let sends = if status == 429 { 2 } else { 1 };

    let out = clickup(dir.path(), &server)
        .args(upload_args(&file))
        .output()
        .unwrap();
    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(expected_exit), "{stderr}");
    assert!(stdout_of(&out).is_empty(), "{}", stdout_of(&out));
    if status == 429 {
        assert!(stderr.starts_with("Rate limited. Waiting"), "{stderr}");
        assert!(stderr.contains("\nError: "), "{stderr}");
    } else {
        assert!(stderr.starts_with("Error: "), "{stderr}");
    }
    assert!(stderr.contains(&format!("Status:  {status}")), "{stderr}");
    assert_eq!(
        count(&server, "POST", "/v2/task/9001/attachment").await,
        sends
    );

    let out = clickup(dir.path(), &server)
        .args(["--output", "json"])
        .args(upload_args(&file))
        .output()
        .unwrap();
    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(expected_exit), "{stderr}");
    assert!(stdout_of(&out).is_empty(), "{}", stdout_of(&out));
    assert_json_error(&json_error(&stderr, status), status, expected_exit);
    assert_eq!(
        count(&server, "POST", "/v2/task/9001/attachment").await,
        2 * sends
    );
}

#[tokio::test]
async fn upload_403_exits_2() {
    assert_upload_exit(403, 2).await;
}

#[tokio::test]
async fn upload_429_past_retry_exits_4() {
    assert_upload_exit(429, 4).await;
}

#[tokio::test]
async fn upload_401_exits_2() {
    assert_upload_exit(401, 2).await;
}

// ── -q with numeric IDs (the commands #170 did not cover) ────────────────────

#[tokio::test]
async fn quiet_prints_numeric_guest_and_task_member_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/guest/184"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"guest": {"user": {"id": 184, "username": "Guest", "role": 4}}}),
            ),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/task/9001/member"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"members": [{"id": 101, "username": "A"}, {"id": 102, "username": "B"}]}),
        ))
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(["-q", "guest", "get", "184"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out), "184\n");
    let out = clickup(dir.path(), &server)
        .args(["-q", "member", "list", "--task", "9001"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out), "101\n102\n");
}

// ── Multi-page start_id walking ──────────────────────────────────────────────

/// Three pages, newest first: 25, 25 and 10 comments. Page 1 is served
/// without a boundary; each later page only for the exact `start` /
/// `start_id` pair the last item of the previous page names.
struct ThreePages;

const FIRST: u64 = 1_700_000_000_000;

fn page_of(from: u64, n: u64) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let ts = from - i;
            json!({"id": format!("c{ts}"), "date": ts.to_string(), "comment_text": "x"})
        })
        .collect()
}

impl Respond for ThreePages {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let q: std::collections::HashMap<String, String> =
            req.url.query_pairs().into_owned().collect();
        let page = match (q.get("start"), q.get("start_id")) {
            (None, None) => page_of(FIRST, 25),
            // Boundaries are exclusive: page 2 starts one below page 1's last.
            (Some(s), Some(id)) if *s == (FIRST - 24).to_string() && *id == format!("c{s}") => {
                page_of(FIRST - 25, 25)
            }
            (Some(s), Some(id)) if *s == (FIRST - 49).to_string() && *id == format!("c{s}") => {
                page_of(FIRST - 50, 10)
            }
            _ => return ResponseTemplate::new(400).set_body_json(json!({"err": "bad boundary"})),
        };
        ResponseTemplate::new(200).set_body_json(json!({ "comments": page }))
    }
}

async fn assert_walks_three_pages(endpoint: &str, args: &[&str]) {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(endpoint))
        .respond_with(ThreePages)
        .mount(&server)
        .await;

    let out = clickup(dir.path(), &server)
        .args(args)
        .args(["--all", "-q"])
        .assert()
        .success()
        .get_output()
        .clone();

    let reqs = server.received_requests().await.unwrap();
    let boundaries: Vec<Option<String>> = reqs
        .iter()
        .map(|r| {
            let q: std::collections::HashMap<String, String> =
                r.url.query_pairs().into_owned().collect();
            match (q.get("start"), q.get("start_id")) {
                (Some(s), Some(id)) => Some(format!("{s}/{id}")),
                (None, None) => None,
                other => panic!("half a boundary: {other:?}"),
            }
        })
        .collect();
    assert_eq!(
        boundaries,
        vec![
            None,
            Some(format!("{}/c{}", FIRST - 24, FIRST - 24)),
            Some(format!("{}/c{}", FIRST - 49, FIRST - 49)),
        ],
        "{args:?}"
    );

    let ids: Vec<String> = stdout_of(&out).lines().map(String::from).collect();
    let expected: Vec<String> = (0..60).map(|i| format!("c{}", FIRST - i)).collect();
    assert_eq!(ids, expected, "{args:?}");
    // A short last page means the walk is complete: no resume note.
    let err = stderr_of(&out);
    assert!(!err.contains("next page"), "{err}");
    assert!(!err.contains("stopped after"), "{err}");
}

#[tokio::test]
async fn comment_list_all_walks_start_id_pages() {
    assert_walks_three_pages(
        "/v2/task/9001/comment",
        &["comment", "list", "--task", "9001"],
    )
    .await;
}

#[tokio::test]
async fn comment_replies_all_walks_start_id_pages() {
    assert_walks_three_pages("/v2/comment/9001/reply", &["comment", "replies", "9001"]).await;
}

/// A manual `--start` / `--start-id` resumes from that boundary.
#[tokio::test]
async fn comment_list_resumes_from_a_manual_boundary() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/9001/comment"))
        .respond_with(ThreePages)
        .mount(&server)
        .await;
    let start = (FIRST - 49).to_string();
    let start_id = format!("c{start}");
    let out = clickup(dir.path(), &server)
        .args(["comment", "list", "--task", "9001", "-q"])
        .args(["--start", &start, "--start-id", &start_id])
        .assert()
        .success()
        .get_output()
        .clone();
    assert_eq!(stdout_of(&out).lines().count(), 10);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

// ── Project / global config merge: [defaults] keys merge one by one ──────────

/// The global config path for `dir` as HOME, computed the way the binary's
/// `dirs::config_dir()` does (`$HOME/Library/Application Support` on macOS,
/// `$XDG_CONFIG_HOME` elsewhere) rather than asked from the binary, so no
/// command reads any config before the path is known to be inside `dir`.
/// The requests' Authorization header then proves the binary read this file.
#[cfg(unix)]
fn global_config_path(dir: &Path) -> std::path::PathBuf {
    let base = if cfg!(target_os = "macos") {
        dir.join("Library").join("Application Support")
    } else {
        dir.join("xdg")
    };
    let path = base.join("clickup-cli").join("config.toml");
    assert!(path.starts_with(dir), "not isolated: {}", path.display());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    path
}

#[cfg(unix)]
async fn roles_mock(server: &MockServer, workspace: &str, token: &str) {
    use wiremock::matchers::header;
    Mock::given(method("GET"))
        .and(path(format!("/v2/team/{workspace}/customroles")))
        .and(header("authorization", token))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"custom_roles": [{"id": 3, "name": "R"}]})),
        )
        .expect(1)
        .mount(server)
        .await;
}

#[cfg(unix)]
fn merged(dir: &Path, server: &MockServer) -> String {
    let out = clickup(dir, server)
        .env_remove("CLICKUP_CONFIG")
        .env_remove("CLICKUP_TOKEN")
        .env_remove("CLICKUP_WORKSPACE")
        .args(["role", "list", "--fields", "id,name"])
        .assert()
        .success()
        .get_output()
        .clone();
    stdout_of(&out)
}

/// A project `[defaults] workspace_id` keeps the global `[defaults] output`
/// and `[auth] token`.
#[cfg(unix)]
#[tokio::test]
async fn project_workspace_keeps_global_output_and_token() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let global = global_config_path(dir.path());
    std::fs::write(
        &global,
        "[auth]\ntoken = \"pk_global_180\"\n[defaults]\nworkspace_id = \"111\"\noutput = \"csv\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[defaults]\nworkspace_id = \"222\"\n",
    )
    .unwrap();
    roles_mock(&server, "222", "pk_global_180").await;
    assert_eq!(merged(dir.path(), &server), "id,name\n3,R\n");
}

/// A project `[defaults] output` and `[auth] token` keep the global
/// `[defaults] workspace_id`.
#[cfg(unix)]
#[tokio::test]
async fn project_output_and_token_keep_global_workspace() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let global = global_config_path(dir.path());
    std::fs::write(
        &global,
        "[auth]\ntoken = \"pk_global_180\"\n[defaults]\nworkspace_id = \"111\"\noutput = \"csv\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join(".clickup.toml"),
        "[auth]\ntoken = \"pk_project_180\"\n[defaults]\noutput = \"tsv\"\n",
    )
    .unwrap();
    roles_mock(&server, "111", "pk_project_180").await;
    assert_eq!(merged(dir.path(), &server), "id\tname\n3\tR\n");
}
