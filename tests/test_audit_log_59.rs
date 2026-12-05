//! Issue #59: the audit-log query (`audit-log query` and the MCP
//! `clickup_audit_log_query` tool) cannot be checked against a live
//! Enterprise workspace, so it is verified here against ClickUp's published
//! v3 OpenAPI spec (`POST /api/v3/workspaces/{workspace_id}/auditlogs`) with
//! a mock that behaves the way the spec describes:
//!
//! - body `{applicability, filter?, pagination?}`, with
//!   `pagination: {pageRows, pageTimestamp, pageDirection}` and
//!   `pageDirection` one of `before` / `after`;
//! - `pageTimestamp` is "the timestamp of the last row on the previous page".
//!
//! The spec documents no response schema (`200: application/json: {}`), so
//! the event-array key and the per-event timestamp field are exercised in
//! every shape the code accepts.

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const ENDPOINT: &str = "/v3/workspaces/9001/auditlogs";
/// "Now" for the mock: newer than every event.
const NOW: i64 = 1_800_000_000_000;
/// Event n (1-based) happened at BASE + n seconds.
const BASE: i64 = 1_700_000_000_000;

fn ts(n: i64) -> i64 {
    BASE + n * 1000
}

/// A command isolated from the developer's real config and env.
fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("CLICKUP_CONFIG", dir.join("config.toml"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_59")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_OUTPUT")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .env_remove("CLICKUP_OAUTH_TOKEN")
        .env_remove("CLICKUP_MCP_DRY_RUN")
        .env_remove("CLICKUP_MCP_READ_ONLY")
        .env_remove("CLICKUP_MCP_PROFILE");
    cmd
}

#[derive(Clone, Copy)]
enum Envelope {
    Bare,
    Key(&'static str),
}

#[derive(Clone, Copy)]
enum TimeField {
    /// `eventTime` as Unix ms.
    EventTime,
    /// `createdAt` as Unix ms, no `eventTime`.
    CreatedAt,
    /// `timestamp` as an RFC 3339 string.
    IsoTimestamp,
    /// A time field the code does not know (`when`).
    Unknown,
}

/// A spec-shaped audit-log server holding events 1..=count.
#[derive(Clone, Copy)]
struct AuditServer {
    count: i64,
    envelope: Envelope,
    time: TimeField,
    /// Page size when the body sends no `pageRows`.
    default_rows: usize,
    /// `pageTimestamp` is inclusive (the boundary row is sent again).
    inclusive: bool,
    /// `after` pages come newest-first instead of oldest-first.
    after_desc: bool,
    /// `before` pages (and pages with no direction) come oldest-first
    /// instead of newest-first.
    before_asc: bool,
    /// Events carry no `id`.
    no_ids: bool,
}

impl AuditServer {
    fn new(count: i64) -> Self {
        Self {
            count,
            envelope: Envelope::Key("data"),
            time: TimeField::EventTime,
            default_rows: 50,
            inclusive: false,
            after_desc: false,
            before_asc: false,
            no_ids: false,
        }
    }

    fn event(&self, n: i64) -> Value {
        let mut e = json!({
            "id": format!("ev{n}"),
            "workspaceId": "9001",
            "eventType": "USER_LOGIN",
            "eventStatus": "success",
            "userId": "182",
            "userEmail": "user@example.com",
        });
        match self.time {
            TimeField::EventTime => e["eventTime"] = json!(ts(n)),
            TimeField::CreatedAt => e["createdAt"] = json!(ts(n)),
            TimeField::IsoTimestamp => {
                let t = jiff::Timestamp::from_millisecond(ts(n)).unwrap();
                e["timestamp"] = json!(t.to_string());
            }
            TimeField::Unknown => e["when"] = json!(ts(n)),
        }
        if self.no_ids {
            e.as_object_mut().unwrap().remove("id");
            e["eventType"] = json!(format!("USER_LOGIN_{n}"));
        }
        e
    }
}

impl Respond for AuditServer {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let p = &body["pagination"];
        let rows = p["pageRows"]
            .as_u64()
            .map(|n| n as usize)
            .unwrap_or(self.default_rows);
        let dir = p["pageDirection"].as_str().unwrap_or("before");
        let boundary = p["pageTimestamp"].as_i64();
        let mut ns: Vec<i64> = match dir {
            "before" => {
                let b = boundary.unwrap_or(NOW);
                let mut v: Vec<i64> = (1..=self.count)
                    .filter(|&n| ts(n) < b || (self.inclusive && ts(n) == b))
                    .collect();
                v.reverse();
                v
            }
            "after" => {
                let b = boundary.unwrap_or(0);
                (1..=self.count)
                    .filter(|&n| ts(n) > b || (self.inclusive && ts(n) == b))
                    .collect()
            }
            other => panic!("pageDirection outside the spec enum: {other}"),
        };
        ns.truncate(rows);
        if (dir == "after" && self.after_desc) || (dir == "before" && self.before_asc) {
            ns.reverse();
        }
        let events: Vec<Value> = ns.iter().map(|&n| self.event(n)).collect();
        let resp = match self.envelope {
            Envelope::Bare => Value::Array(events),
            Envelope::Key(k) => json!({ k: events }),
        };
        ResponseTemplate::new(200).set_body_json(resp)
    }
}

async fn mount(server: &MockServer, audit: AuditServer) {
    Mock::given(method("POST"))
        .and(path(ENDPOINT))
        .respond_with(audit)
        .mount(server)
        .await;
}

/// Every request body the mock received, in order.
async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            assert_eq!(r.url.path(), ENDPOINT);
            serde_json::from_slice(&r.body).unwrap()
        })
        .collect()
}

fn body(pagination: Value) -> Value {
    if pagination.as_object().is_some_and(|m| m.is_empty()) {
        json!({"applicability": "auth-and-security"})
    } else {
        json!({"applicability": "auth-and-security", "pagination": pagination})
    }
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

/// Run `audit-log query --applicability auth-and-security <extra>` and
/// return (stdout, stderr).
fn cli(dir: &Path, server: &MockServer, extra: &[&str]) -> (String, String) {
    let out = clickup(dir, server)
        .args(["audit-log", "query", "--applicability", "auth-and-security"])
        .args(extra)
        .assert()
        .success()
        .get_output()
        .clone();
    (stdout_of(&out), stderr_of(&out))
}

fn ids_json(stdout: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(stdout).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

fn ev(ns: impl IntoIterator<Item = i64>) -> Vec<String> {
    ns.into_iter().map(|n| format!("ev{n}")).collect()
}

/// Call one MCP tool over `mcp serve` stdio and return the parsed result.
fn mcp(dir: &Path, server: &MockServer, args: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": "clickup_audit_log_query", "arguments": args}});
    let out = clickup(dir, server)
        .args(["mcp", "serve"])
        .write_stdin(format!("{req}\n"))
        .assert()
        .success()
        .get_output()
        .clone();
    let line = stdout_of(&out)
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap()
        .to_string();
    let rpc: Value = serde_json::from_str(&line).unwrap();
    assert_ne!(rpc["result"]["isError"], json!(true), "{rpc}");
    let text = rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text: {rpc}"));
    serde_json::from_str(text).unwrap()
}

fn mcp_error(dir: &Path, server: &MockServer, args: Value) -> String {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": "clickup_audit_log_query", "arguments": args}});
    let out = clickup(dir, server)
        .args(["mcp", "serve"])
        .write_stdin(format!("{req}\n"))
        .assert()
        .success()
        .get_output()
        .clone();
    let rpc: Value = serde_json::from_str(stdout_of(&out).lines().next().unwrap()).unwrap();
    assert!(
        rpc["result"]["isError"] == json!(true) || rpc.get("error").is_some(),
        "{rpc}"
    );
    rpc.to_string()
}

fn item_ids(items: &Value) -> Vec<String> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect()
}

// ── CLI ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn cli_bare_array_without_pagination_flags() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut audit = AuditServer::new(3);
    audit.envelope = Envelope::Bare;
    mount(&server, audit).await;

    let (out, err) = cli(dir.path(), &server, &["--output", "json"]);
    assert_eq!(ids_json(&out), ev([3, 2, 1]));
    assert_eq!(err, "");
    assert_eq!(bodies(&server).await, vec![body(json!({}))]);
}

#[tokio::test]
async fn cli_reads_every_tolerated_array_key() {
    for key in ["data", "events", "auditLogs", "audit_logs", "logs"] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        let mut audit = AuditServer::new(2);
        audit.envelope = Envelope::Key(key);
        mount(&server, audit).await;
        let (out, _) = cli(dir.path(), &server, &["--output", "json"]);
        assert_eq!(ids_json(&out), ev([2, 1]), "key {key}");
    }
}

#[tokio::test]
async fn cli_all_walks_before_pages_with_exact_bodies() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(7)).await;

    let (out, err) = cli(
        dir.path(),
        &server,
        &["--page-rows", "3", "--all", "--output", "json"],
    );
    assert_eq!(ids_json(&out), ev([7, 6, 5, 4, 3, 2, 1]));
    assert_eq!(err, "");
    // Each page carries the timestamp of the previous page's last row; the
    // fourth (empty) page ends the walk.
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before", "pageRows": 3})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(5)})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(2)})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(1)})),
        ]
    );
}

#[tokio::test]
async fn cli_all_with_filters_and_direction_sends_spec_body_every_page() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(4)).await;

    let (out, _) = cli(
        dir.path(),
        &server,
        &[
            "--event-type",
            "user_login",
            "--event-status",
            "Success",
            "--user-id",
            "182",
            "--user-email",
            "user@example.com",
            "--start-time",
            "1",
            "--end-time",
            "2",
            "--page-rows",
            "2",
            "--page-direction",
            "PREVIOUS",
            "--page-timestamp",
            &NOW.to_string(),
            "--all",
            "--output",
            "json",
        ],
    );
    assert_eq!(ids_json(&out), ev([4, 3, 2, 1]));
    let filter = json!({
        "eventType": "USER_LOGIN",
        "eventStatus": "success",
        "userId": ["182"],
        "userEmail": ["user@example.com"],
        "startTime": 1,
        "endTime": 2,
    });
    let page = |t: i64| {
        json!({
            "applicability": "auth-and-security",
            "filter": filter,
            "pagination": {"pageRows": 2, "pageDirection": "before", "pageTimestamp": t},
        })
    };
    assert_eq!(
        bodies(&server).await,
        vec![page(NOW), page(ts(3)), page(ts(1))]
    );
}

#[tokio::test]
async fn cli_all_with_limit_stops_early() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(10)).await;

    let (out, _) = cli(
        dir.path(),
        &server,
        &[
            "--page-rows",
            "3",
            "--all",
            "--limit",
            "4",
            "--output",
            "json",
        ],
    );
    assert_eq!(ids_json(&out), ev([10, 9, 8, 7]));
    assert_eq!(bodies(&server).await.len(), 2);
}

#[tokio::test]
async fn cli_all_cap_warns_with_resume_timestamp() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(150)).await;

    let (out, err) = cli(dir.path(), &server, &["--page-rows", "1", "--all", "-q"]);
    assert_eq!(out.lines().count(), 100);
    assert_eq!(bodies(&server).await.len(), 100);
    assert!(err.contains("stopped after 100 pages"), "stderr: {err}");
    // The 100th page held event 51: resume before it.
    assert!(
        err.contains(&format!("--page-timestamp {} --all", ts(51))),
        "stderr: {err}"
    );
}

#[tokio::test]
async fn cli_full_page_note_resumes_where_it_left_off() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(5)).await;

    let (out, err) = cli(
        dir.path(),
        &server,
        &["--page-rows", "3", "--output", "json"],
    );
    assert_eq!(ids_json(&out), ev([5, 4, 3]));
    let hint = format!("next page: --page-timestamp {} (or --all)", ts(3));
    assert!(err.contains(&hint), "stderr: {err}");

    let t = ts(3).to_string();
    let (out, err) = cli(
        dir.path(),
        &server,
        &[
            "--page-rows",
            "3",
            "--page-timestamp",
            &t,
            "--output",
            "json",
        ],
    );
    assert_eq!(ids_json(&out), ev([2, 1]));
    assert_eq!(err, "", "short page: no note");
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before", "pageRows": 3})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(3)})),
        ]
    );
}

#[tokio::test]
async fn cli_all_walks_when_events_carry_created_at_or_iso_timestamp() {
    for time in [TimeField::CreatedAt, TimeField::IsoTimestamp] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        let mut audit = AuditServer::new(5);
        audit.time = time;
        mount(&server, audit).await;
        let (out, _) = cli(
            dir.path(),
            &server,
            &["--page-rows", "2", "--all", "--output", "json"],
        );
        assert_eq!(ids_json(&out), ev([5, 4, 3, 2, 1]));
        assert_eq!(
            bodies(&server).await[1]["pagination"]["pageTimestamp"],
            ts(4)
        );
    }
}

#[tokio::test]
async fn cli_table_shows_status_and_event_time() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut audit = AuditServer::new(1);
    audit.time = TimeField::CreatedAt;
    mount(&server, audit).await;

    let (out, _) = cli(dir.path(), &server, &["--output", "csv"]);
    let mut lines = out.lines();
    assert_eq!(
        lines.next().unwrap(),
        "id,eventType,eventStatus,userId,eventTime"
    );
    let row = lines.next().unwrap();
    assert!(row.starts_with("ev1,USER_LOGIN,success,182,"), "{row}");
    assert!(!row.ends_with(",-"), "event time missing: {row}");
}

#[tokio::test]
async fn cli_inclusive_boundary_drops_overlap_and_ends_cleanly() {
    // With --page-rows, and without it (the server's own page size of 2).
    for extra in [&["--page-rows", "2"][..], &[][..]] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        let mut audit = AuditServer::new(5);
        audit.inclusive = true;
        audit.default_rows = 2;
        mount(&server, audit).await;

        let (out, err) = cli(
            dir.path(),
            &server,
            &[extra, &["--all", "--output", "json"][..]].concat(),
        );
        assert_eq!(ids_json(&out), ev([5, 4, 3, 2, 1]), "{extra:?}");
        assert_eq!(err, "", "{extra:?}: natural end must not warn");
        // 5,4 / 4,3 / 3,2 / 2,1 / 1 (boundary only: the end).
        assert_eq!(bodies(&server).await.len(), 5, "{extra:?}");
    }
}

/// A server that ignores pageTimestamp still stops with the repeat warning:
/// the inclusive-boundary end only applies to a short page.
#[tokio::test]
async fn cli_server_ignoring_page_timestamp_still_warns() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(ENDPOINT))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"id": "ev2", "eventTime": ts(2)}, {"id": "ev1", "eventTime": ts(1)}],
        })))
        .mount(&server)
        .await;
    let (out, err) = cli(dir.path(), &server, &["--all", "-q"]);
    assert_eq!(out, "ev2\nev1\n");
    assert!(err.contains("repeated earlier results"), "stderr: {err}");
}

#[tokio::test]
async fn cli_rejects_non_positive_page_rows_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    clickup(dir.path(), &server)
        .args(["audit-log", "query", "--applicability", "auth-and-security"])
        .args(["--page-rows", "0"])
        .assert()
        .code(1);
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── MCP ───────────────────────────────────────────────────────────────────

/// Check 1: no pagination args → a bare compact array.
#[tokio::test]
async fn mcp_bare_array_back_compat() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(2)).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security"}),
    );
    // MCP compact output renders times as RFC 3339 in the local zone (#170);
    // compare the instant so the test holds in any TZ.
    let mut res = res;
    for (row, n) in res.as_array_mut().unwrap().iter_mut().zip([2, 1]) {
        let shown = row["eventTime"].as_str().expect("eventTime is a string");
        let at: jiff::Timestamp = shown.parse().expect("eventTime is RFC 3339");
        assert_eq!(at.as_millisecond(), ts(n), "{shown}");
        row["eventTime"] = json!("<checked>");
    }
    assert_eq!(
        res,
        json!([
            {"id": "ev2", "eventType": "USER_LOGIN", "eventStatus": "success",
             "userId": "182", "eventTime": "<checked>"},
            {"id": "ev1", "eventType": "USER_LOGIN", "eventStatus": "success",
             "userId": "182", "eventTime": "<checked>"},
        ])
    );
    assert_eq!(bodies(&server).await, vec![body(json!({}))]);
}

#[tokio::test]
async fn mcp_reads_every_tolerated_array_key_and_bare_array() {
    let shapes = [
        Envelope::Bare,
        Envelope::Key("data"),
        Envelope::Key("events"),
        Envelope::Key("auditLogs"),
        Envelope::Key("audit_logs"),
        Envelope::Key("logs"),
    ];
    for envelope in shapes {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        let mut audit = AuditServer::new(2);
        audit.envelope = envelope;
        mount(&server, audit).await;
        let res = mcp(
            dir.path(),
            &server,
            json!({"applicability": "auth-and-security"}),
        );
        assert_eq!(item_ids(&res), ev([2, 1]));
    }
}

/// Check 2: any pagination arg → the `{items, pagination}` envelope.
#[tokio::test]
async fn mcp_envelope_with_page_rows() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(25)).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "page_rows": 10}),
    );
    assert_eq!(item_ids(&res["items"]), ev((16..=25).rev()));
    assert_eq!(
        res["pagination"],
        json!({
            "style": "body", "page_direction": "before", "has_more": true, "returned": 10, "all": false,
            "truncated": false, "next_page_timestamp": ts(16),
        })
    );
    assert_eq!(
        bodies(&server).await,
        vec![body(json!({"pageDirection": "before", "pageRows": 10}))]
    );
}

/// Check 3a: `all` + `limit` that truncates the walk.
#[tokio::test]
async fn mcp_all_with_limit_truncates_and_resumes_after_last_returned() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(10)).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "limit": 4, "page_rows": 3}),
    );
    assert_eq!(item_ids(&res["items"]), ev([10, 9, 8, 7]));
    // Resuming from the last *returned* row loses nothing (events 6 and 5
    // were fetched but cut by limit).
    assert_eq!(
        res["pagination"],
        json!({
            "style": "body", "page_direction": "before", "has_more": true, "returned": 4, "all": true,
            "truncated": true, "next_page_timestamp": ts(7),
        })
    );
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before", "pageRows": 3})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(8)})),
        ]
    );
}

/// Check 3b: `all` + `limit` larger than the data → natural termination.
#[tokio::test]
async fn mcp_all_with_limit_natural_end() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(7)).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "limit": 250, "page_rows": 3}),
    );
    assert_eq!(item_ids(&res["items"]), ev((1..=7).rev()));
    let p = &res["pagination"];
    assert_eq!(p["returned"], json!(7));
    assert_eq!(p["has_more"], json!(false));
    assert_eq!(p["truncated"], json!(false));
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before", "pageRows": 3})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(5)})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(2)})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(1)})),
        ]
    );
}

/// Check 4: PREVIOUS (the spec's `before`) from now walks back and stops.
#[tokio::test]
async fn mcp_previous_direction_from_now_terminates() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(5)).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "page_rows": 2,
               "page_direction": "PREVIOUS", "page_timestamp": NOW}),
    );
    assert_eq!(item_ids(&res["items"]), ev([5, 4, 3, 2, 1]));
    let p = &res["pagination"];
    assert_eq!(p["has_more"], json!(false));
    assert_eq!(p["page_direction"], json!("before"));
    let page = |t: i64| body(json!({"pageRows": 2, "pageDirection": "before", "pageTimestamp": t}));
    assert_eq!(
        bodies(&server).await,
        vec![page(NOW), page(ts(4)), page(ts(2)), page(ts(1))]
    );
}

/// NEXT (the spec's `after`) walks forward in time, whichever order the
/// server sorts an `after` page in (the spec does not say).
#[tokio::test]
async fn mcp_next_direction_walks_forward_in_either_sort_order() {
    for after_desc in [false, true] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        let mut audit = AuditServer::new(5);
        audit.after_desc = after_desc;
        mount(&server, audit).await;

        let res = mcp(
            dir.path(),
            &server,
            json!({"applicability": "auth-and-security", "all": true, "page_rows": 2,
                   "page_direction": "NEXT", "page_timestamp": ts(0)}),
        );
        let mut got = item_ids(&res["items"]);
        got.sort();
        assert_eq!(got, ev(1..=5), "after_desc={after_desc}");
        let p = &res["pagination"];
        assert_eq!(p["has_more"], json!(false), "after_desc={after_desc}: {p}");
        assert_eq!(p["truncated"], json!(false), "after_desc={after_desc}: {p}");
        let page =
            |t: i64| body(json!({"pageRows": 2, "pageDirection": "after", "pageTimestamp": t}));
        assert_eq!(
            bodies(&server).await,
            vec![page(ts(0)), page(ts(2)), page(ts(4)), page(ts(5))],
            "after_desc={after_desc}"
        );
    }
}

#[tokio::test]
async fn mcp_all_walks_when_events_carry_created_at_or_iso_timestamp() {
    for time in [TimeField::CreatedAt, TimeField::IsoTimestamp] {
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        let mut audit = AuditServer::new(5);
        audit.time = time;
        mount(&server, audit).await;
        let res = mcp(
            dir.path(),
            &server,
            json!({"applicability": "auth-and-security", "all": true, "page_rows": 2}),
        );
        assert_eq!(item_ids(&res["items"]), ev([5, 4, 3, 2, 1]));
        assert_eq!(res["pagination"]["has_more"], json!(false));
        // The compact event keeps its time, whichever field held it.
        let first = &res["items"][0];
        assert!(
            first.get("createdAt").is_some() || first.get("timestamp").is_some(),
            "{first}"
        );
    }
}

#[tokio::test]
async fn mcp_inclusive_boundary_drops_overlap_and_ends_cleanly() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut audit = AuditServer::new(5);
    audit.inclusive = true;
    mount(&server, audit).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "page_rows": 2}),
    );
    assert_eq!(item_ids(&res["items"]), ev([5, 4, 3, 2, 1]));
    let p = &res["pagination"];
    assert_eq!(p["has_more"], json!(false), "{p}");
    assert_eq!(p["truncated"], json!(false), "{p}");
    assert!(p.get("stopped_on_repeat").is_none(), "{p}");
}

#[tokio::test]
async fn mcp_filter_ids_and_emails_are_sent_as_string_arrays() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(1)).await;

    mcp(
        dir.path(),
        &server,
        json!({"applicability": "user-activity", "user_id": [182, "183"],
               "user_email": "user@example.com", "event_type": "task_created",
               "event_status": "FAILED", "start_time": 1, "end_time": 2}),
    );
    assert_eq!(
        bodies(&server).await,
        vec![json!({
            "applicability": "user-activity",
            "filter": {
                "userId": ["182", "183"],
                "userEmail": ["user@example.com"],
                "eventType": "TASK_CREATED",
                "eventStatus": "failed",
                "startTime": 1,
                "endTime": 2,
            },
        })]
    );
}

#[tokio::test]
async fn mcp_rejects_non_positive_page_rows_locally() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let err = mcp_error(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "page_rows": 0}),
    );
    assert!(err.contains("page_rows"), "{err}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── Round 2: walk order, id-less rows, unreadable boundaries ───────────────

/// Oldest-first `before` pages are put in walk order: no row is skipped,
/// and a limit cut resumes after the last returned row.
#[tokio::test]
async fn mcp_before_asc_pages_walk_and_resume_in_walk_order() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut audit = AuditServer::new(7);
    audit.before_asc = true;
    mount(&server, audit).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "page_rows": 3,
               "page_direction": "before"}),
    );
    assert_eq!(item_ids(&res["items"]), ev((1..=7).rev()));
    assert_eq!(res["pagination"]["has_more"], json!(false));
    let page = |t: Option<i64>| {
        let mut p = json!({"pageRows": 3, "pageDirection": "before"});
        if let Some(t) = t {
            p["pageTimestamp"] = json!(t);
        }
        body(p)
    };
    assert_eq!(
        bodies(&server).await,
        vec![
            page(None),
            page(Some(ts(5))),
            page(Some(ts(2))),
            page(Some(ts(1)))
        ]
    );

    // limit 2 of the first page (ev7, ev6, ev5 served as 5, 6, 7).
    let server = MockServer::start().await;
    mount(&server, audit).await;
    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "limit": 2, "page_rows": 3,
               "page_direction": "before"}),
    );
    assert_eq!(item_ids(&res["items"]), ev([7, 6]));
    assert_eq!(res["pagination"]["next_page_timestamp"], json!(ts(6)));
    assert_eq!(res["pagination"]["truncated"], json!(true));
    assert_eq!(res["pagination"]["has_more"], json!(true));
}

/// Newest-first `after` pages with a limit cut: resuming loses nothing.
#[tokio::test]
async fn mcp_after_desc_limit_resumes_after_last_returned() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut audit = AuditServer::new(5);
    audit.after_desc = true;
    mount(&server, audit).await;

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "limit": 2, "page_rows": 3,
               "page_direction": "after", "page_timestamp": ts(0)}),
    );
    assert_eq!(item_ids(&res["items"]), ev([1, 2]));
    assert_eq!(res["pagination"]["next_page_timestamp"], json!(ts(2)));
    assert_eq!(
        bodies(&server).await,
        vec![body(
            json!({"pageRows": 3, "pageDirection": "after", "pageTimestamp": ts(0)})
        )]
    );
}

/// No direction is walked as `before`: oldest-first pages still return
/// every event, with no repeat warning.
#[tokio::test]
async fn cli_no_direction_oldest_first_pages_walk_cleanly() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let mut audit = AuditServer::new(5);
    audit.before_asc = true;
    mount(&server, audit).await;

    let (out, err) = cli(
        dir.path(),
        &server,
        &["--page-rows", "2", "--all", "--output", "json"],
    );
    assert_eq!(ids_json(&out), ev([5, 4, 3, 2, 1]));
    assert_eq!(err, "");
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before", "pageRows": 2})),
            body(json!({"pageDirection": "before", "pageRows": 2, "pageTimestamp": ts(4)})),
            body(json!({"pageDirection": "before", "pageRows": 2, "pageTimestamp": ts(2)})),
            body(json!({"pageDirection": "before", "pageRows": 2, "pageTimestamp": ts(1)})),
        ]
    );
}

/// Inclusive boundary, events without `id`: deduplicated by whole value,
/// the walk ends cleanly (no 100-page cap, no warning).
#[tokio::test]
async fn idless_inclusive_events_end_cleanly_without_duplicates() {
    let mut audit = AuditServer::new(5);
    audit.inclusive = true;
    audit.no_ids = true;
    let types = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|e| e["eventType"].as_str().unwrap().to_string())
            .collect()
    };
    let want: Vec<String> = (1..=5).rev().map(|n| format!("USER_LOGIN_{n}")).collect();

    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, audit).await;
    let (out, err) = cli(
        dir.path(),
        &server,
        &["--page-rows", "2", "--all", "--output", "json"],
    );
    assert_eq!(types(&serde_json::from_str(&out).unwrap()), want);
    assert_eq!(err, "");
    assert_eq!(bodies(&server).await.len(), 5);

    let server = MockServer::start().await;
    mount(&server, audit).await;
    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "page_rows": 2}),
    );
    assert_eq!(types(&res["items"]), want);
    let p = &res["pagination"];
    assert_eq!(p["has_more"], json!(false), "{p}");
    assert_eq!(p["truncated"], json!(false), "{p}");
    assert_eq!(bodies(&server).await.len(), 5);
}

/// Inclusive boundary, one event, no page size: the second (boundary-only)
/// page is the natural end, not a repeat.
#[tokio::test]
async fn inclusive_single_event_without_page_rows_ends_quietly() {
    let mut audit = AuditServer::new(1);
    audit.inclusive = true;

    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, audit).await;
    let (out, err) = cli(dir.path(), &server, &["--all", "-q"]);
    assert_eq!(out, "ev1\n");
    assert_eq!(err, "");
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before"})),
            body(json!({"pageDirection": "before", "pageTimestamp": ts(1)}))
        ]
    );

    let server = MockServer::start().await;
    mount(&server, audit).await;
    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true}),
    );
    assert_eq!(item_ids(&res["items"]), ev([1]));
    let p = &res["pagination"];
    assert_eq!(p["has_more"], json!(false), "{p}");
    assert!(p.get("stopped_on_repeat").is_none(), "{p}");
}

/// A full page whose events carry an unknown time field: the walk cannot
/// continue, and says so instead of ending silently.
#[tokio::test]
async fn full_page_without_readable_time_is_reported() {
    let mut audit = AuditServer::new(5);
    audit.time = TimeField::Unknown;

    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, audit).await;
    let (out, err) = cli(dir.path(), &server, &["--page-rows", "2", "--all", "-q"]);
    assert_eq!(out, "ev5\nev4\n");
    assert!(
        err.contains("could not read the next-page boundary"),
        "stderr: {err}"
    );
    assert_eq!(bodies(&server).await.len(), 1);

    // Single page: the note says the boundary is unknown, not a timestamp.
    let (_, err) = cli(dir.path(), &server, &["--page-rows", "2", "-q"]);
    assert!(err.contains("could not be read"), "stderr: {err}");
    assert!(!err.contains("--page-timestamp"), "stderr: {err}");

    // A short page is the natural end: no warning.
    let (_, err) = cli(dir.path(), &server, &["--page-rows", "9", "--all", "-q"]);
    assert_eq!(err, "");

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "page_rows": 2}),
    );
    assert_eq!(item_ids(&res["items"]), ev([5, 4]));
    let p = &res["pagination"];
    assert_eq!(p["has_more"], json!(true), "{p}");
    assert_eq!(p["truncated"], json!(true), "{p}");
    assert!(p["note"].as_str().unwrap().contains("boundary"), "{p}");
    assert!(p.get("next_page_timestamp").is_none(), "{p}");
}

#[tokio::test]
async fn mcp_rejects_bad_filter_and_page_rows_types() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    for (args, needle) in [
        (json!({"user_email": [true]}), "user_email"),
        (json!({"user_id": {"a": 1}}), "user_id"),
        (json!({"user_id": ["182", null]}), "user_id"),
        // A digit-only string is coerced to an integer (#175); text is not.
        (json!({"page_rows": "five"}), "page_rows"),
        (json!({"page_rows": 2.5}), "page_rows"),
    ] {
        let mut args = args;
        args["applicability"] = json!("auth-and-security");
        let err = mcp_error(dir.path(), &server, args.clone());
        assert!(err.contains(needle), "{args}: {err}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ── Round 3: same-millisecond pages, short mixed pages, in-page dedup ───────

/// An inclusive server holding `count` events all at one millisecond `T`,
/// newest-first by number, serving `rows` per page (or `pageRows`).
struct SameMs {
    count: i64,
    rows: usize,
}

const T_SAME: i64 = BASE + 42_000;

impl Respond for SameMs {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        let p = &body["pagination"];
        let rows = p["pageRows"]
            .as_u64()
            .map(|n| n as usize)
            .unwrap_or(self.rows);
        let b = p["pageTimestamp"].as_i64().unwrap_or(NOW);
        let data: Vec<Value> = (1..=self.count)
            .rev()
            .filter(|_| T_SAME <= b)
            .take(rows)
            .map(|n| json!({"id": format!("ev{n}"), "eventTime": T_SAME}))
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
    }
}

/// 7 events in one millisecond, 3 per page: timestamp paging cannot get past
/// them, so the walk warns instead of returning 3 events silently.
#[tokio::test]
async fn crowded_millisecond_warns_cli_and_mcp() {
    let crowded = format!("more events share timestamp {T_SAME} than one page holds");
    for page_rows in [Some(3), None] {
        let rows_arg: Vec<&str> = match page_rows {
            Some(_) => vec!["--page-rows", "3"],
            None => vec![],
        };
        let dir = TempDir::new().unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(ENDPOINT))
            .respond_with(SameMs { count: 7, rows: 3 })
            .mount(&server)
            .await;
        let (out, err) = cli(
            dir.path(),
            &server,
            &[&rows_arg[..], &["--all", "-q"][..]].concat(),
        );
        assert_eq!(out, "ev7\nev6\nev5\n", "{page_rows:?}");
        assert!(err.contains(&crowded), "{page_rows:?}: {err}");
        assert_eq!(bodies(&server).await.len(), 2, "{page_rows:?}");

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(ENDPOINT))
            .respond_with(SameMs { count: 7, rows: 3 })
            .mount(&server)
            .await;
        let mut args = json!({"applicability": "auth-and-security", "all": true});
        if let Some(n) = page_rows {
            args["page_rows"] = json!(n);
        }
        let res = mcp(dir.path(), &server, args);
        assert_eq!(item_ids(&res["items"]), ev([7, 6, 5]), "{page_rows:?}");
        let p = &res["pagination"];
        assert_eq!(p["has_more"], json!(true), "{p}");
        assert_eq!(p["truncated"], json!(true), "{p}");
        assert!(p["note"].as_str().unwrap().contains(&crowded), "{p}");
        assert!(p.get("next_page_timestamp").is_none(), "{p}");
    }
}

/// Without --all, a full page of same-millisecond events still gets the
/// full-page note.
#[tokio::test]
async fn crowded_millisecond_single_page_notes_full_page() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(ENDPOINT))
        .respond_with(SameMs { count: 7, rows: 3 })
        .mount(&server)
        .await;
    let (_, err) = cli(dir.path(), &server, &["--page-rows", "3", "-q"]);
    assert!(err.contains("more results may exist (full page)"), "{err}");
}

/// A page with an unreadable time that does not move the boundary but is
/// short is the natural end, not a repeat.
#[tokio::test]
async fn short_mixed_time_page_on_the_boundary_ends_quietly() {
    struct Mixed;
    impl Respond for Mixed {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let data = match body["pagination"]["pageTimestamp"].as_i64() {
                None => json!([
                    {"id": "ev4", "eventTime": ts(4)},
                    {"id": "ev3", "eventTime": ts(3)},
                    {"id": "ev2", "eventTime": ts(2)},
                ]),
                // Inclusive: the boundary row again, after an event with no
                // readable time.
                Some(t) if t == ts(2) => json!([
                    {"id": "evx", "when": "?"},
                    {"id": "ev2", "eventTime": ts(2)},
                ]),
                Some(t) => panic!("unexpected pageTimestamp {t}"),
            };
            ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
        }
    }
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(ENDPOINT))
        .respond_with(Mixed)
        .mount(&server)
        .await;
    let (out, err) = cli(dir.path(), &server, &["--page-rows", "3", "--all", "-q"]);
    assert_eq!(out, "ev4\nev3\nev2\nevx\n");
    assert_eq!(err, "");
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before", "pageRows": 3})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(2)})),
        ]
    );
}

/// Identical id-less rows within one page are distinct events: both kept.
#[tokio::test]
async fn identical_idless_rows_within_a_page_are_kept() {
    struct Twins;
    impl Respond for Twins {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let data = match body["pagination"]["pageTimestamp"].as_i64() {
                None => json!([
                    {"eventType": "USER_LOGIN", "eventTime": ts(2)},
                    {"eventType": "USER_LOGIN", "eventTime": ts(2)},
                    {"eventType": "USER_LOGOUT", "eventTime": ts(1)},
                ]),
                Some(_) => json!([]),
            };
            ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
        }
    }
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(ENDPOINT))
        .respond_with(Twins)
        .mount(&server)
        .await;
    let (out, _) = cli(dir.path(), &server, &["--all", "--output", "json"]);
    let rows: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 3, "{rows}");

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true}),
    );
    assert_eq!(res["items"].as_array().unwrap().len(), 3, "{res}");
}

// ── Round 4 ──────────────────────────────────────────────────────────────

/// A single full page of events at the `--page-timestamp` millisecond
/// warns instead of noting a resume at the same timestamp.
#[tokio::test]
async fn crowded_single_page_at_given_timestamp_warns_not_notes() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(ENDPOINT))
        .respond_with(SameMs { count: 7, rows: 3 })
        .mount(&server)
        .await;
    let t = T_SAME.to_string();
    let (out, err) = cli(
        dir.path(),
        &server,
        &["--page-rows", "3", "--page-timestamp", &t, "-q"],
    );
    assert_eq!(out, "ev7\nev6\nev5\n");
    assert!(
        err.contains(&format!("more events share timestamp {T_SAME}")),
        "{err}"
    );
    assert!(!err.contains("next page"), "{err}");
    assert_eq!(
        bodies(&server).await,
        vec![body(
            json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": T_SAME})
        )]
    );
}

/// A full page mixing readable and unreadable times (left unsorted) whose
/// boundary does not move: the repeat warning / `stopped_on_repeat`.
#[tokio::test]
async fn full_unsortable_page_without_progress_stops_on_repeat() {
    struct Unsortable;
    impl Respond for Unsortable {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let data = match body["pagination"]["pageTimestamp"].as_i64() {
                None => json!([
                    {"id": "ev3", "eventTime": ts(3)},
                    {"id": "evx", "when": "?"},
                    {"id": "ev2", "eventTime": ts(2)},
                ]),
                // New rows, but the last one is still at the boundary.
                Some(_) => json!([
                    {"id": "evy", "when": "?"},
                    {"id": "evz", "when": "?"},
                    {"id": "ev2", "eventTime": ts(2)},
                ]),
            };
            ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
        }
    }
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(ENDPOINT))
        .respond_with(Unsortable)
        .mount(&server)
        .await;
    let (out, err) = cli(dir.path(), &server, &["--page-rows", "3", "--all", "-q"]);
    assert_eq!(out, "ev3\nevx\nev2\nevy\nevz\n");
    assert!(err.contains("repeated earlier results"), "{err}");
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({"pageDirection": "before", "pageRows": 3})),
            body(json!({"pageDirection": "before", "pageRows": 3, "pageTimestamp": ts(2)})),
        ]
    );

    let res = mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "all": true, "page_rows": 3}),
    );
    let p = &res["pagination"];
    assert_eq!(p["stopped_on_repeat"], json!(true), "{p}");
    assert_eq!(p["truncated"], json!(true), "{p}");
}

/// Any pagination block carries the assumed direction, including an MCP
/// call with only `limit` (its envelope has a resume hint); a bare call
/// sends none.
#[tokio::test]
async fn assumed_direction_is_sent_with_any_pagination_block() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(&server, AuditServer::new(3)).await;
    let t = ts(9).to_string();
    cli(dir.path(), &server, &["-q"]);
    cli(dir.path(), &server, &["--page-timestamp", &t, "-q"]);
    mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "limit": 1}),
    );
    mcp(
        dir.path(),
        &server,
        json!({"applicability": "auth-and-security", "page_timestamp": ts(9)}),
    );
    let before_t9 = body(json!({"pageDirection": "before", "pageTimestamp": ts(9)}));
    assert_eq!(
        bodies(&server).await,
        vec![
            body(json!({})),
            before_t9.clone(),
            body(json!({"pageDirection": "before"})),
            before_t9
        ]
    );
}
