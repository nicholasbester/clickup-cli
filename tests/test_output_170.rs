//! Output defects from issue #170: `-q` with numeric IDs, `comment list`
//! truncation outside the table, local-time timestamps, `task
//! time-in-status` units and json-compact, `time current` with no timer,
//! and `workspace seats` "Infinity".

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A command isolated from the developer's real config and env, with a
/// fixed timezone so timestamp rendering is deterministic.
fn clickup(dir: &Path, server: &MockServer, tz: &str) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_170")
        .env("CLICKUP_WORKSPACE", "99")
        .env("CLICKUP_GIT_DETECT", "0")
        .env("TZ", tz)
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_OUTPUT")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY");
    cmd
}

async fn mount(server: &MockServer, endpoint: &str, reply: Value) {
    Mock::given(method("GET"))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .mount(server)
        .await;
}

/// Run and return stdout, asserting success.
fn run(dir: &Path, server: &MockServer, tz: &str, args: &[&str]) -> String {
    let out = clickup(dir, server, tz)
        .args(args)
        .assert()
        .success()
        .get_output()
        .clone();
    String::from_utf8(out.stdout).unwrap()
}

fn json_out(dir: &Path, server: &MockServer, tz: &str, args: &[&str]) -> Value {
    let stdout = run(dir, server, tz, args);
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON: {stdout:?} ({e})"))
}

// ── -q with numeric IDs ─────────────────────────────────────────────────────

#[tokio::test]
async fn quiet_prints_numeric_ids() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "/v2/list/9001/member",
        json!({"members": [{"id": 101, "username": "A"}, {"id": 102, "username": "B"}]}),
    )
    .await;
    mount(
        &server,
        "/v2/user",
        json!({"user": {"id": 7, "username": "Me"}}),
    )
    .await;
    mount(
        &server,
        "/v2/team/99/customroles",
        json!({"custom_roles": [{"id": 3, "name": "R"}]}),
    )
    .await;
    mount(
        &server,
        "/v2/team/99/custom_item",
        json!({"custom_items": [{"id": 1001, "name": "Bug"}]}),
    )
    .await;
    mount(
        &server,
        "/v2/team/99/user/7",
        json!({"member": {"user": {"id": 7, "username": "Me"}}}),
    )
    .await;

    let d = dir.path();
    let s = &server;
    assert_eq!(
        run(d, s, "UTC", &["-q", "member", "list", "--list", "9001"]),
        "101\n102\n"
    );
    assert_eq!(run(d, s, "UTC", &["-q", "auth", "whoami"]), "7\n");
    assert_eq!(run(d, s, "UTC", &["-q", "role", "list"]), "3\n");
    assert_eq!(run(d, s, "UTC", &["-q", "task-type", "list"]), "1001\n");
    assert_eq!(run(d, s, "UTC", &["-q", "user", "get", "7"]), "7\n");
}

// ── comment list keeps the full text outside the table ──────────────────────

#[tokio::test]
async fn comment_list_truncates_only_the_table() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let long = "x".repeat(100);
    mount(
        &server,
        "/v2/task/t1/comment",
        json!({"comments": [{"id": "c1", "comment_text": long, "date": "1773100800000"}]}),
    )
    .await;
    let d = dir.path();

    let json = json_out(
        d,
        &server,
        "UTC",
        &["--output", "json", "comment", "list", "--task", "t1"],
    );
    assert_eq!(json[0]["comment_text"], json!(long));

    let compact = json_out(
        d,
        &server,
        "UTC",
        &[
            "--output",
            "json-compact",
            "comment",
            "list",
            "--task",
            "t1",
        ],
    );
    assert_eq!(compact[0]["comment_text"], json!(long));

    let tsv = run(
        d,
        &server,
        "UTC",
        &["--output", "tsv", "comment", "list", "--task", "t1"],
    );
    assert!(tsv.contains(&long), "tsv keeps the full text: {tsv}");

    let table = run(d, &server, "UTC", &["comment", "list", "--task", "t1"]);
    assert!(!table.contains(&long), "table is shortened: {table}");
    assert!(table.contains('…'), "table marks the cut: {table}");
}

// ── timestamps ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn timestamps_render_in_local_time_with_time_of_day() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // 2026-03-09T22:30Z = 2026-03-10 04:00 at UTC+5:30.
    mount(
        &server,
        "/v2/task/t1",
        json!({"id": "t1", "name": "n", "due_date": "1773095400000"}),
    )
    .await;
    mount(
        &server,
        "/v2/task/t2",
        json!({"id": "t2", "name": "n", "due_date": "1773095400000", "due_date_time": false}),
    )
    .await;
    // The CLI's own "local noon" for 2026-03-10 at UTC+13 is 2026-03-09T23:00Z.
    mount(
        &server,
        "/v2/task/t3",
        json!({"id": "t3", "name": "n", "due_date": "1773097200000"}),
    )
    .await;
    // Numeric (v3) timestamp: 2026-03-10T00:00Z.
    mount(
        &server,
        "/v3/workspaces/99/docs/d1",
        json!({"id": "d1", "name": "Doc", "date_created": 1_773_100_800_000_i64}),
    )
    .await;
    let d = dir.path();
    let s = &server;

    let t1 = json_out(
        d,
        s,
        "Asia/Kolkata",
        &["--output", "json-compact", "task", "get", "t1"],
    );
    assert_eq!(t1[0]["due_date"], "2026-03-10T04:00:00+05:30");
    let t1_tsv = run(
        d,
        s,
        "Asia/Kolkata",
        &["--output", "tsv", "task", "get", "t1"],
    );
    assert!(
        t1_tsv.contains("2026-03-10 04:00"),
        "tsv keeps the human form: {t1_tsv}"
    );

    let t2 = json_out(
        d,
        s,
        "Asia/Kolkata",
        &["--output", "json-compact", "task", "get", "t2"],
    );
    assert_eq!(
        t2[0]["due_date"], "2026-03-10",
        "date-only flag drops the time"
    );

    // The CLI's own "local noon" stays on its day at UTC+13 (it used to
    // print the UTC date, 2026-03-09).
    let t3 = json_out(
        d,
        s,
        "Pacific/Tongatapu",
        &["--output", "json-compact", "task", "get", "t3"],
    );
    assert_eq!(t3[0]["due_date"], "2026-03-10T12:00:00+13:00");

    let doc = json_out(
        d,
        s,
        "UTC",
        &["--output", "json-compact", "doc", "get", "d1"],
    );
    assert_eq!(doc[0]["date_created"], "2026-03-10T00:00:00Z");
    let doc_csv = run(d, s, "UTC", &["--output", "csv", "doc", "get", "d1"]);
    assert!(
        doc_csv.contains("2026-03-10 00:00"),
        "numeric timestamp formatted: {doc_csv}"
    );
}

#[tokio::test]
async fn json_compact_tells_dst_fall_back_instants_apart() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // 2026-11-01 01:30 occurs twice in New York: 05:30Z (EDT), 06:30Z (EST).
    mount(
        &server,
        "/v2/task/t1",
        json!({"id": "t1", "name": "n", "due_date": "1793511000000"}),
    )
    .await;
    mount(
        &server,
        "/v2/task/t2",
        json!({"id": "t2", "name": "n", "due_date": "1793514600000"}),
    )
    .await;
    let d = dir.path();
    let ny = "America/New_York";
    let a = json_out(
        d,
        &server,
        ny,
        &["--output", "json-compact", "task", "get", "t1"],
    );
    let b = json_out(
        d,
        &server,
        ny,
        &["--output", "json-compact", "task", "get", "t2"],
    );
    assert_eq!(a[0]["due_date"], "2026-11-01T01:30:00-04:00");
    assert_eq!(b[0]["due_date"], "2026-11-01T01:30:00-05:00");
    assert_ne!(a[0]["due_date"], b[0]["due_date"]);
}

// ── task time-in-status ─────────────────────────────────────────────────────

#[tokio::test]
async fn time_in_status_reports_minutes_and_compact_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "/v2/task/t1/time_in_status",
        json!({
            "current_status": {"status": "review", "total_time": {"by_minute": 5, "since": "1773100800000"}},
            "status_history": [{"status": "open", "total_time": {"by_minute": 30, "since": "1773000000000"}}]
        }),
    )
    .await;
    let d = dir.path();

    let table = run(d, &server, "UTC", &["task", "time-in-status", "t1"]);
    assert!(table.contains("Current: review (5 min)"), "{table}");
    assert!(table.contains("open — 30 min"), "{table}");
    assert!(!table.contains("ms"), "no ms suffix: {table}");

    let compact = json_out(
        d,
        &server,
        "UTC",
        &["--output", "json-compact", "task", "time-in-status", "t1"],
    );
    assert_eq!(compact[0]["status"], "review");
    assert_eq!(compact[0]["minutes"], "5");
    assert_eq!(compact[0]["current"], "true");
    assert_eq!(compact[1]["status"], "open");
    assert_eq!(compact[1]["minutes"], "30");
}

#[tokio::test]
async fn bulk_time_in_status_compact_json() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "/v2/task/bulk_time_in_status/task_ids",
        json!({
            "t1": {"current_status": {"status": "open", "total_time": {"by_minute": 12}}},
            "t2": {"current_status": {"status": "done", "total_time": {"by_minute": 3}}}
        }),
    )
    .await;
    let compact = json_out(
        dir.path(),
        &server,
        "UTC",
        &[
            "--output",
            "json-compact",
            "task",
            "time-in-status",
            "t1",
            "t2",
        ],
    );
    assert_eq!(compact.as_array().unwrap().len(), 2);
    assert_eq!(compact[0]["task_id"], "t1");
    assert_eq!(compact[0]["minutes"], "12");
}

// ── time current with no running timer ─────────────────────────────────────

#[tokio::test]
async fn time_current_without_timer() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "/v2/team/99/time_entries/current",
        json!({"data": null}),
    )
    .await;
    let d = dir.path();

    let json = json_out(d, &server, "UTC", &["--output", "json", "time", "current"]);
    assert_eq!(json, json!([]));
    let compact = json_out(
        d,
        &server,
        "UTC",
        &["--output", "json-compact", "time", "current"],
    );
    assert_eq!(compact, json!([]));
    let table = run(d, &server, "UTC", &["time", "current"]);
    assert_eq!(table.trim(), "No timer running");
    assert_eq!(run(d, &server, "UTC", &["-q", "time", "current"]), "");

    // MCP twin returns an empty list too.
    let input = format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": "clickup_time_current", "arguments": {}}})
    );
    let out = clickup(d, &server, "UTC")
        .args(["mcp", "serve"])
        .write_stdin(input)
        .assert()
        .success()
        .get_output()
        .clone();
    let rpc: Value = serde_json::from_str(
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let text = rpc["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), json!([]));
}

#[tokio::test]
async fn time_current_without_data_key() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, "/v2/team/99/time_entries/current", json!({})).await;
    let d = dir.path();
    let json = json_out(d, &server, "UTC", &["--output", "json", "time", "current"]);
    assert_eq!(json, json!([]));
    let table = run(d, &server, "UTC", &["time", "current"]);
    assert_eq!(table.trim(), "No timer running");
    // csv/tsv print only the header row.
    let csv = run(d, &server, "UTC", &["--output", "csv", "time", "current"]);
    assert_eq!(csv, "id,task,duration,start,billable\n");

    // MCP twin: a response without `data` is an empty list too.
    let input = format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": "clickup_time_current", "arguments": {}}})
    );
    let out = clickup(d, &server, "UTC")
        .args(["mcp", "serve"])
        .write_stdin(input)
        .assert()
        .success()
        .get_output()
        .clone();
    let rpc: Value = serde_json::from_str(
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let text = rpc["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), json!([]));
}

// ── workspace seats ─────────────────────────────────────────────────────────

#[tokio::test]
async fn workspace_seats_keeps_infinity() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "/v2/team/99/seats",
        json!({
            "members": {"filled_members_seats": 4, "total_member_seats": 5, "empty_member_seats": 1},
            "guests": {"filled_guest_seats": 2, "total_guest_seats": "Infinity", "empty_guest_seats": "Infinity"}
        }),
    )
    .await;
    let compact = json_out(
        dir.path(),
        &server,
        "UTC",
        &["--output", "json-compact", "workspace", "seats"],
    );
    assert_eq!(compact[0]["filled_seats"], "4");
    assert_eq!(compact[0]["total_guest_seats"], "Infinity");
    assert_eq!(compact[0]["empty_guest_seats"], "Infinity");
}
