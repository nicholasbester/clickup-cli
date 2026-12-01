//! Regression tests for the correctness bugs reported in issue #161.

use assert_cmd::Command;
use clickup_cli::client::ClickUpClient;
use clickup_cli::error::CliError;
use clickup_cli::output::{csv_field, normalize_webhook, unwrap_key};
use predicates::prelude::*;
use serde_json::json;
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn test_client(server: &MockServer) -> ClickUpClient {
    ClickUpClient::new("pk_test_token", 30)
        .unwrap()
        .with_base_url(&server.uri())
}

fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test")
        .env("CLICKUP_WORKSPACE", "99")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_TASK_ID");
    cmd
}

// ── Retries ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn get_is_retried_after_5xx() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user": {}})))
        .expect(1)
        .mount(&server)
        .await;

    assert!(test_client(&server).get("/v2/user").await.is_ok());
}

// A write that ClickUp processed but answered with 5xx must not be replayed,
// or it creates duplicate tasks/comments/time entries.
#[tokio::test]
async fn writes_are_not_retried_after_5xx() {
    let server = MockServer::start().await;
    for m in ["POST", "PUT", "PATCH", "DELETE"] {
        Mock::given(method(m))
            .and(path("/v2/list/1/task"))
            .respond_with(ResponseTemplate::new(502).set_body_json(json!({"err": "Bad gateway"})))
            .expect(1)
            .mount(&server)
            .await;
    }

    let client = test_client(&server);
    let body = json!({"name": "x"});
    let results = [
        client.post("/v2/list/1/task", &body).await,
        client.put("/v2/list/1/task", &body).await,
        client.patch("/v2/list/1/task", &body).await,
        client.delete("/v2/list/1/task").await,
    ];
    for result in results {
        let err = result.unwrap_err();
        assert_eq!(err.exit_code(), 5);
        let msg = err.to_string();
        assert!(msg.contains("Bad gateway"), "{msg}");
        assert!(msg.contains("not retried"), "{msg}");
        assert!(msg.contains("check its current state"), "{msg}");
    }
    // `expect(1)` on each mock is verified when the server drops.
}

// ── 404 hint ────────────────────────────────────────────────────────────

#[tokio::test]
async fn not_found_hint_names_request_path() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/bad_id"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"err": "Task not found"})))
        .mount(&server)
        .await;

    let err = test_client(&server)
        .get("/v2/task/bad_id?custom_task_ids=true&team_id=9")
        .await
        .unwrap_err();
    let hint = err.hint().unwrap();
    assert!(hint.contains("'/v2/task/bad_id'"), "{hint}");
    assert!(!hint.contains("''"), "{hint}");
    assert!(!hint.contains("team_id"), "{hint}");
}

#[test]
fn not_found_hint_without_id_has_no_empty_quotes() {
    let err = CliError::NotFound {
        message: "Not found".into(),
        resource_id: String::new(),
    };
    assert!(!err.hint().unwrap().contains("''"));
}

// ── CSV ─────────────────────────────────────────────────────────────────

#[test]
fn csv_field_follows_rfc_4180() {
    assert_eq!(csv_field("plain"), "plain");
    assert_eq!(csv_field("-"), "-");
    assert_eq!(csv_field("alice, bob"), "\"alice, bob\"");
    assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
    assert_eq!(csv_field("line1\nline2"), "\"line1\nline2\"");
    assert_eq!(csv_field("cr\rhere"), "\"cr\rhere\"");
}

#[tokio::test]
async fn csv_quotes_multi_assignee_cells() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/task/abc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "abc",
            "name": "Fix, then ship",
            "assignees": [{"username": "alice"}, {"username": "bob"}]
        })))
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args([
            "task",
            "get",
            "abc",
            "--output",
            "csv",
            "--fields",
            "id,name,assignees",
        ])
        .assert()
        .success()
        .stdout("id,name,assignees\nabc,\"Fix, then ship\",\"alice, bob\"\n");
}

// ── Wrapped responses ───────────────────────────────────────────────────

#[test]
fn unwrap_key_only_unwraps_objects() {
    assert_eq!(
        unwrap_key(json!({"data": {"id": "c1"}}), "data"),
        json!({"id": "c1"})
    );
    assert_eq!(
        unwrap_key(json!({"data": [1, 2]}), "data"),
        json!({"data": [1, 2]})
    );
    assert_eq!(unwrap_key(json!({"id": "x"}), "data"), json!({"id": "x"}));
}

#[test]
fn normalize_webhook_lifts_health_status() {
    let w = normalize_webhook(json!({"id": "w", "health": {"status": "failing"}}));
    assert_eq!(w["status"], "failing");
    let w = normalize_webhook(json!({"id": "w", "status": "active", "health": {"status": "x"}}));
    assert_eq!(w["status"], "active");
}

#[tokio::test]
async fn chat_channel_get_unwraps_data() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v3/workspaces/99/chat/channels/ch1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"id": "ch1", "name": "general", "visibility": "PUBLIC", "type": "CHANNEL"}
        })))
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args(["chat", "channel-get", "ch1", "--output", "csv"])
        .assert()
        .success()
        .stdout("id,name,visibility,type\nch1,general,PUBLIC,CHANNEL\n");
}

#[tokio::test]
async fn tag_update_unwraps_tag_and_maps_colours() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/v2/space/s1/tag/old"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "tag": {"name": "new", "fg_color": "#ffffff", "bg_color": "#000000"}
        })))
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args([
            "tag", "update", "--space", "s1", "--tag", "old", "--name", "new", "--output", "csv",
        ])
        .assert()
        .success()
        .stdout("name,tag_fg,tag_bg\nnew,#ffffff,#000000\n");
}

#[tokio::test]
async fn webhook_create_unwraps_webhook_and_health_status() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/team/99/webhook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "wh1",
            "webhook": {
                "id": "wh1",
                "endpoint": "https://example.com/hook",
                "events": ["taskCreated"],
                "health": {"status": "active", "fail_count": 0}
            }
        })))
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args([
            "webhook",
            "create",
            "--endpoint",
            "https://example.com/hook",
            "--event",
            "taskCreated",
            "--output",
            "csv",
        ])
        .assert()
        .success()
        .stdout("id,endpoint,status,events\nwh1,https://example.com/hook,active,taskCreated\n");
}

#[tokio::test]
async fn webhook_list_reads_health_status() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/99/webhook"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "webhooks": [{
                "id": "wh1",
                "endpoint": "https://example.com/hook",
                "events": ["taskCreated"],
                "health": {"status": "failing", "fail_count": 5}
            }]
        })))
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args([
            "webhook",
            "list",
            "--output",
            "csv",
            "--fields",
            "id,status",
        ])
        .assert()
        .success()
        .stdout("id,status\nwh1,failing\n");
}

#[tokio::test]
async fn replace_estimates_unwraps_data() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/v3/workspaces/99/tasks/abc/time_estimates_by_user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"total_time_estimate": 900000, "assignee_estimates": {"123": 900000}}
        })))
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args([
            "task",
            "replace-estimates",
            "--id",
            "abc",
            "--estimate",
            "123:900000",
            "--output",
            "csv",
            "--fields",
            "total_time_estimate",
        ])
        .assert()
        .success()
        .stdout("total_time_estimate\n900000\n");
}

// ── workspace seats ─────────────────────────────────────────────────────

#[tokio::test]
async fn workspace_seats_reads_members_and_guests() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/99/seats"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "members": {"filled_members_seats": 9, "total_member_seats": 10, "empty_member_seats": 1},
            "guests": {"filled_guest_seats": 2, "total_guest_seats": 50, "empty_guest_seats": 48}
        })))
        .mount(&server)
        .await;

    clickup(dir.path(), &server)
        .args(["workspace", "seats", "--output", "csv"])
        .assert()
        .success()
        .stdout(predicate::eq(
            "filled_seats,total_seats,empty_seats,filled_guest_seats,total_guest_seats\n9,10,1,2,50\n",
        ));
}
