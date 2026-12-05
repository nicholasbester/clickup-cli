//! Response unwrapping gaps from issue #174: each command and MCP tool here
//! used to print `-` (or drop data) because it read a field from the wrong
//! level of ClickUp's response. Responses follow the shapes in ClickUp's
//! OpenAPI spec (and, for `workspace plan`, the live API).

use assert_cmd::Command;
use serde_json::{json, Value};
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn clickup(dir: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("clickup-cli").unwrap();
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("CLICKUP_API_URL", server.uri())
        .env("CLICKUP_TOKEN", "pk_test_174")
        .env("CLICKUP_WORKSPACE", "9001")
        .env("CLICKUP_GIT_DETECT", "0")
        .env_remove("CLICKUP_CONFIG")
        .env_remove("CLICKUP_TASK_ID")
        .env_remove("CLICKUP_OUTPUT")
        .env_remove("CLICKUP_DRY_RUN")
        .env_remove("CLICKUP_READ_ONLY")
        .env_remove("CLICKUP_MCP_DRY_RUN")
        .env_remove("CLICKUP_MCP_READ_ONLY")
        .env_remove("CLICKUP_MCP_PROFILE");
    cmd
}

async fn mount(server: &MockServer, verb: &str, endpoint: &str, reply: Value) {
    Mock::given(method(verb))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .expect(1)
        .mount(server)
        .await;
}

/// Run the CLI and return stdout, asserting success.
fn run(dir: &Path, server: &MockServer, args: &[&str]) -> String {
    let out = clickup(dir, server)
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).unwrap()
}

/// Call one MCP tool and return its parsed text result.
fn mcp_call(dir: &Path, server: &MockServer, tool: &str, args: Value) -> Value {
    let out = clickup(dir, server)
        .args(["mcp", "serve"])
        .write_stdin(
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": tool, "arguments": args}})
            .to_string()
                + "\n",
        )
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let rpc: Value = serde_json::from_slice(&out).unwrap();
    assert!(rpc["result"]["isError"] != json!(true), "tool error: {rpc}");
    serde_json::from_str(rpc["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn guest_user() -> Value {
    json!({"id": 184, "username": "Guest One", "email": "guest@example.com",
           "role": 4, "custom_role": {"id": 12345, "name": "guest custom"}})
}

/// `{team: {members: [{user}]}}`, as user and guest invite return it.
fn invite_reply(new_email: &str) -> Value {
    json!({"team": {"id": "9001", "name": "Team", "members": [
        {"user": {"id": 183, "username": "Owner", "email": "owner@example.com", "role": 1}},
        {"user": {"id": 184, "username": null, "email": new_email, "role": 4}},
        {"user": {"id": 185, "username": "Other", "email": "other@example.com", "role": 3}}
    ]}})
}

// ── guest ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn guest_get_unwraps_nested_user() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v2/team/9001/guest/184",
        json!({"guest": {"user": guest_user(), "can_edit_tags": true}}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["--output", "csv", "guest", "get", "184"],
    );
    assert!(
        out.contains("184,Guest One,guest@example.com,4"),
        "got: {out}"
    );
}

#[tokio::test]
async fn guest_invite_reads_team_members() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/team/9001/guest",
        invite_reply("guest@example.com"),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &[
            "--output",
            "csv",
            "guest",
            "invite",
            "--email",
            "GUEST@example.com",
        ],
    );
    assert!(out.contains("184,-,guest@example.com,4"), "got: {out}");
}

#[tokio::test]
async fn guest_share_task_unwraps_guest_user() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/task/t1/guest/184",
        json!({"guest": {"user": guest_user(), "shared": {"tasks": [], "lists": [], "folders": []}}}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &[
            "--output",
            "csv",
            "guest",
            "share-task",
            "t1",
            "184",
            "--permission",
            "read",
        ],
    );
    assert!(
        out.contains("184,Guest One,guest@example.com,4"),
        "got: {out}"
    );
}

#[tokio::test]
async fn mcp_guest_get_and_invite_expose_user_id_and_role() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v2/team/9001/guest/184",
        json!({"guest": {"user": guest_user()}}),
    )
    .await;
    mount(
        &server,
        "POST",
        "/v2/team/9001/guest",
        invite_reply("guest@example.com"),
    )
    .await;

    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_guest_get",
        json!({"guest_id": 184}),
    );
    assert_eq!(got[0]["id"], "184");
    assert_eq!(got[0]["username"], "Guest One");
    assert_eq!(got[0]["role"], "4");
    assert_eq!(got[0]["custom_role"], "guest custom");

    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_guest_invite",
        json!({"email": "guest@example.com"}),
    );
    assert_eq!(got[0]["id"], "184");
    assert_eq!(got[0]["email"], "guest@example.com");
}

// ── user ─────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn user_invite_reads_team_members() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/team/9001/user",
        invite_reply("new@example.com"),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &[
            "--output",
            "csv",
            "user",
            "invite",
            "--email",
            "new@example.com",
        ],
    );
    assert!(out.contains("184,-,new@example.com,4"), "got: {out}");
}

#[tokio::test]
async fn mcp_user_get_and_invite_expose_user_id_and_role() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v2/team/9001/user/184",
        json!({"member": {"user": {"id": 184, "username": "User Name",
            "email": "user@example.com", "role": 3,
            "custom_role": {"id": 998877, "name": "member custom"}}}}),
    )
    .await;
    mount(
        &server,
        "POST",
        "/v2/team/9001/user",
        invite_reply("new@example.com"),
    )
    .await;

    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_user_get",
        json!({"user_id": 184}),
    );
    assert_eq!(got[0]["id"], "184");
    assert_eq!(got[0]["username"], "User Name");
    assert_eq!(got[0]["role"], "3");
    assert_eq!(got[0]["custom_role"], "member custom");

    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_user_invite",
        json!({"email": "new@example.com"}),
    );
    assert_eq!(got[0]["id"], "184");
    assert_eq!(got[0]["email"], "new@example.com");
}

// ── workspace plan ───────────────────────────────────────────────────────────

#[tokio::test]
async fn workspace_plan_reads_integer_plan_id_and_name() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/team/9001/plan"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"plan_id": 19, "plan_name": "Business"})),
        )
        .mount(&server)
        .await;

    let table = run(dir.path(), &server, &["workspace", "plan"]);
    assert!(
        table.contains("Business") && table.contains("19"),
        "{table}"
    );

    let compact = run(
        dir.path(),
        &server,
        &["--output", "json-compact", "workspace", "plan"],
    );
    let parsed: Value = serde_json::from_str(&compact).expect("json-compact is JSON");
    assert_eq!(parsed, json!([{"plan_name": "Business", "plan_id": "19"}]));
}

// ── checklist add-item ───────────────────────────────────────────────────────

fn checklist_reply() -> Value {
    json!({"checklist": {"id": "cl1", "name": "Release", "items": [
        {"id": "new", "name": "Ship", "resolved": false, "date_created": "1567711599999", "children": []},
        {"id": "old", "name": "Ship", "resolved": true, "date_created": "1567711566859", "children": []},
        {"id": "other", "name": "Test", "resolved": false, "date_created": "1567711500000", "children": []}
    ]}})
}

#[tokio::test]
async fn checklist_add_item_prints_the_new_item() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/checklist/cl1/checklist_item",
        checklist_reply(),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["-q", "checklist", "add-item", "cl1", "--name", "Ship"],
    );
    assert_eq!(out.trim(), "new");
}

#[tokio::test]
async fn mcp_checklist_add_item_returns_the_new_item() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/checklist/cl1/checklist_item",
        checklist_reply(),
    )
    .await;
    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_checklist_add_item",
        json!({"checklist_id": "cl1", "name": "Ship"}),
    );
    assert_eq!(got[0]["id"], "new");
    assert_eq!(got[0]["name"], "Ship");
    assert_eq!(got[0]["resolved"], "false");
}

// ── doc pages ────────────────────────────────────────────────────────────────

fn page_tree() -> Value {
    json!([
        {"id": "p1", "doc_id": "d1", "name": "Top", "content": "top body", "pages": [
            {"id": "p1a", "doc_id": "d1", "parent_page_id": "p1", "name": "Child", "content": "child body", "pages": [
                {"id": "p1a1", "doc_id": "d1", "name": "Grandchild", "content": "deep body"}
            ]}
        ]},
        {"id": "p2", "doc_id": "d1", "name": "Second", "content": "second body"}
    ])
}

#[tokio::test]
async fn doc_pages_lists_subpages() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v3/workspaces/9001/docs/d1/page_listing",
        page_tree(),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &[
            "--output",
            "csv",
            "--fields",
            "id,parent_page_id",
            "doc",
            "pages",
            "d1",
        ],
    );
    let rows: Vec<&str> = out.lines().skip(1).collect();
    assert_eq!(rows, ["p1,-", "p1a,p1", "p1a1,p1a", "p2,-"], "got: {out}");
}

#[tokio::test]
async fn doc_pages_listing_columns_have_no_dates() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v3/workspaces/9001/docs/d1/page_listing",
        page_tree(),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["--output", "csv", "doc", "pages", "d1"],
    );
    assert_eq!(
        out.lines().next(),
        Some("id,name,parent_page_id"),
        "got: {out}"
    );
}

#[tokio::test]
async fn mcp_doc_pages_lists_subpages_with_content() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v3/workspaces/9001/docs/d1/pages",
        page_tree(),
    )
    .await;
    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_doc_pages",
        json!({"doc_id": "d1", "content": true}),
    );
    let pages = got.as_array().unwrap();
    assert_eq!(pages.len(), 4, "{got}");
    assert_eq!(pages[2]["id"], "p1a1");
    assert_eq!(pages[2]["parent_page_id"], "p1a");
    assert_eq!(pages[2]["content"], "deep body");
    assert!(pages[0].get("parent_page_id").is_none());
}

// ── MCP task get ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn mcp_task_get_keeps_subtasks_checklists_fields_tags_parent() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v2/task/t1",
        json!({
            "id": "t1", "name": "Parent task", "parent": "t0",
            "status": {"status": "open"},
            "tags": [{"name": "backend", "tag_fg": "#fff"}],
            "checklists": [{"id": "cl1", "name": "Release", "items": [
                {"id": "i1", "name": "Ship", "resolved": false, "parent": null,
                 "children": [{"id": "i2", "name": "Notes", "resolved": true, "parent": "i1"}]}
            ]}],
            "custom_fields": [
                {"id": "f1", "name": "Estimate", "type": "number", "value": "5"},
                {"id": "f2", "name": "Unset", "type": "text"},
                {"id": "f3", "name": "Stage", "type": "drop_down", "value": 1,
                 "type_config": {"options": [
                     {"id": "o0", "name": "Draft", "orderindex": 0},
                     {"id": "o1", "name": "Review", "orderindex": 1}]}},
                {"id": "f4", "name": "Areas", "type": "labels", "value": ["l2", "gone"],
                 "type_config": {"options": [
                     {"id": "l1", "label": "API"}, {"id": "l2", "label": "UI"}]}},
                {"id": "f5", "name": "Owners", "type": "users", "value": [
                    {"id": 183, "username": "Ada", "email": "ada@example.com", "color": "#000",
                     "initials": "A", "profilePicture": null}]},
                {"id": "f8", "name": "Team", "type": "people", "value": [
                    {"id": 7, "name": "Reviewers", "color": "#fff", "members": [{"id": 183}]}]},
                {"id": "f6", "name": "Related", "type": "tasks", "value": [
                    {"id": "t9", "name": "Other task", "status": "open", "url": "https://example.com/t9"}]},
                {"id": "f7", "name": "Files", "type": "attachment", "value": [
                    {"id": "a1", "name": "spec", "title": "spec.pdf", "url": "https://example.com/a1",
                     "thumbnail_small": "https://example.com/a1s", "extension": "pdf"}]}
            ],
            "time_estimate": 3600000,
            "subtasks": [{"id": "s1", "name": "Sub", "status": {"status": "done"}, "assignees": []}]
        }),
    )
    .await;
    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_task_get",
        json!({"task_id": "t1", "include_subtasks": true}),
    );
    let task = &got[0];
    assert_eq!(task["parent"], "t0");
    assert_eq!(task["tags"], json!(["backend"]));
    assert_eq!(task["checklists"][0]["id"], "cl1");
    assert_eq!(
        task["checklists"][0]["items"],
        json!([
            {"id": "i1", "name": "Ship", "resolved": false},
            {"id": "i2", "name": "Notes", "resolved": true, "parent": "i1"}
        ])
    );
    assert_eq!(
        task["custom_fields"],
        json!([
            {"id": "f1", "name": "Estimate", "type": "number", "value": "5"},
            {"id": "f3", "name": "Stage", "type": "drop_down", "value": "Review"},
            {"id": "f4", "name": "Areas", "type": "labels", "value": ["UI", "gone"]},
            {"id": "f5", "name": "Owners", "type": "users",
             "value": [{"id": 183, "username": "Ada"}]},
            {"id": "f8", "name": "Team", "type": "people",
             "value": [{"id": 7, "name": "Reviewers"}]},
            {"id": "f6", "name": "Related", "type": "tasks",
             "value": [{"id": "t9", "name": "Other task"}]},
            {"id": "f7", "name": "Files", "type": "attachment",
             "value": [{"id": "a1", "title": "spec.pdf", "url": "https://example.com/a1"}]}
        ])
    );
    assert_eq!(task["time_estimate"], "3600000");
    assert_eq!(task["subtasks"][0]["id"], "s1");
    assert_eq!(task["subtasks"][0]["status"], "done");
}

// ── columns that did not exist in the spec ───────────────────────────────────

#[tokio::test]
async fn doc_get_shows_public_column() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v3/workspaces/9001/docs/d1",
        json!({"id": "d1", "name": "Spec", "public": false, "type": 1}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["--output", "csv", "doc", "get", "d1"],
    );
    assert!(out.starts_with("id,name,public,"), "got: {out}");
    assert!(out.contains("d1,Spec,false,"), "got: {out}");
}

#[tokio::test]
async fn chat_reaction_list_shows_user_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v3/workspaces/9001/chat/messages/m1/reactions",
        json!({"data": [{"reaction": "thumbsup", "user_id": "183", "date": 1}]}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["--output", "csv", "chat", "reaction-list", "m1"],
    );
    assert!(out.contains("reaction,user_id,date"), "got: {out}");
    assert!(out.contains("thumbsup,183,1"), "got: {out}");
}

#[tokio::test]
async fn role_list_shows_inherited_role() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v2/team/9001/customroles",
        json!({"custom_roles": [{"id": 4547089, "name": "guest custom", "inherited_role": 4}]}),
    )
    .await;
    let out = run(dir.path(), &server, &["--output", "csv", "role", "list"]);
    assert!(out.contains("id,name,inherited_role"), "got: {out}");
    assert!(out.contains("4547089,guest custom,4"), "got: {out}");
}

// ── round 1 review: no guessing ──────────────────────────────────────────────

#[tokio::test]
async fn invite_without_email_match_does_not_report_another_member() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // Three members, none with the invited email.
    Mock::given(method("POST"))
        .and(path("/v2/team/9001/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(invite_reply("someone@example.com")))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v2/team/9001/guest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(invite_reply("someone@example.com")))
        .mount(&server)
        .await;

    for cmd in ["user", "guest"] {
        let out = run(
            dir.path(),
            &server,
            &[cmd, "invite", "--email", "new@example.com"],
        );
        assert!(
            out.contains("Invited new@example.com; could not identify the new member"),
            "{cmd}: {out}"
        );
        for id in ["183", "184", "185"] {
            assert!(!out.contains(id), "{cmd} reported member {id}: {out}");
        }

        let raw = run(
            dir.path(),
            &server,
            &[
                "--output",
                "json",
                cmd,
                "invite",
                "--email",
                "new@example.com",
            ],
        );
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["team"]["members"].as_array().unwrap().len(), 3);
    }

    for tool in ["clickup_user_invite", "clickup_guest_invite"] {
        let got = mcp_call(
            dir.path(),
            &server,
            tool,
            json!({"email": "new@example.com"}),
        );
        assert_eq!(got["invited"], "new@example.com", "{tool}: {got}");
        assert!(got["note"].as_str().unwrap().contains("could not identify"));
        assert!(
            got.get("id").is_none() && got.get(0).is_none(),
            "{tool}: {got}"
        );
    }
}

#[tokio::test]
async fn invite_matches_trimmed_email_and_projects_full_user() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/team/9001/user",
        json!({"team": {"members": [
            {"user": {"id": 183, "email": "owner@example.com", "role": 1}},
            {"user": {"id": 184, "username": "New", "email": " New@Example.com ", "role": 3,
                      "custom_role": {"id": 998877, "name": "member custom"}}},
            {"user": {"id": 185, "email": "other@example.com", "role": 3}}
        ]}}),
    )
    .await;
    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_user_invite",
        json!({"email": "new@example.com "}),
    );
    assert_eq!(
        got,
        json!([{"id": "184", "username": "New", "email": " New@Example.com ",
                "role": "3", "custom_role": "member custom"}])
    );
}

#[tokio::test]
async fn invite_lone_member_with_other_email_gets_note() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/team/9001/guest",
        json!({"team": {"members": [{"user": {"id": 184, "email": "alias@example.com", "role": 4}}]}}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["guest", "invite", "--email", "guest@example.com"],
    );
    assert!(
        out.contains("could not identify the new member"),
        "got: {out}"
    );
    assert!(!out.contains("184"), "got: {out}");
}

#[tokio::test]
async fn checklist_add_item_matches_trimmed_name() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "items": [
            {"id": "d1", "name": "Deploy", "date_created": "1567711500000"},
            {"id": "older", "name": "Unrelated", "date_created": "1567711400000"}
        ]}}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["-q", "checklist", "add-item", "cl1", "--name", "  Deploy "],
    );
    assert_eq!(out.trim(), "d1");
}

#[tokio::test]
async fn mcp_checklist_add_item_falls_back_to_newest_nested_item() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "name": "Release", "items": [
            {"id": "a", "name": "First", "date_created": "1567711500000", "children": [
                {"id": "child", "name": "Renamed by server", "date_created": "1567711999999"}
            ]},
            {"id": "b", "name": "Second", "date_created": "1567711600000"}
        ]}}),
    )
    .await;
    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_checklist_add_item",
        json!({"checklist_id": "cl1", "name": "Ship it"}),
    );
    assert_eq!(got[0]["id"], "child");
}

#[tokio::test]
async fn checklist_add_item_with_no_items_never_reports_the_checklist() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/checklist/cl1/checklist_item"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"checklist": {"id": "cl1", "name": "Release", "items": []}})),
        )
        .mount(&server)
        .await;
    let out = run(
        dir.path(),
        &server,
        &["checklist", "add-item", "cl1", "--name", "Ship"],
    );
    assert!(out.contains("could not identify it"), "got: {out}");
    assert!(!out.contains("Release"), "got: {out}");

    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_checklist_add_item",
        json!({"checklist_id": "cl1", "name": "Ship"}),
    );
    assert!(
        got["message"]
            .as_str()
            .unwrap()
            .contains("could not identify it"),
        "{got}"
    );
}

// ── round 2 review ───────────────────────────────────────────────────────────

/// Mount `POST endpoint` answering `reply` any number of times.
async fn mount_any(server: &MockServer, endpoint: &str, reply: Value) {
    Mock::given(method("POST"))
        .and(path(endpoint))
        .respond_with(ResponseTemplate::new(200).set_body_json(reply))
        .mount(server)
        .await;
}

#[tokio::test]
async fn invite_lone_owner_is_never_the_invitee() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // Even with the invited email and with no email, role 1 is the owner.
    for owner in [
        json!({"id": 183, "email": "new@example.com", "role": 1}),
        json!({"id": 183, "email": "", "role": 1}),
    ] {
        server.reset().await;
        mount_any(
            &server,
            "/v2/team/9001/user",
            json!({"team": {"members": [{"user": owner}]}}),
        )
        .await;
        let out = run(
            dir.path(),
            &server,
            &["user", "invite", "--email", "new@example.com"],
        );
        assert!(
            out.contains("could not identify the new member"),
            "got: {out}"
        );
        assert!(!out.contains("183"), "got: {out}");
    }
}

#[tokio::test]
async fn invite_lone_member_without_email_is_the_invitee() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_any(
        &server,
        "/v2/team/9001/guest",
        json!({"team": {"members": [{"user": {"id": 184, "role": 4}}]}}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &[
            "--output",
            "csv",
            "guest",
            "invite",
            "--email",
            "guest@example.com",
        ],
    );
    assert!(out.contains("184,-,-,4"), "got: {out}");
}

#[tokio::test]
async fn unidentified_notes_go_to_stderr_under_quiet() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_any(
        &server,
        "/v2/team/9001/user",
        invite_reply("someone@example.com"),
    )
    .await;
    mount_any(
        &server,
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "items": []}}),
    )
    .await;

    for args in [
        &["-q", "user", "invite", "--email", "new@example.com"][..],
        &["-q", "checklist", "add-item", "cl1", "--name", "Ship"][..],
    ] {
        let out = clickup(dir.path(), &server)
            .args(args)
            .assert()
            .success()
            .get_output()
            .clone();
        assert!(out.stdout.is_empty(), "{args:?} stdout: {:?}", out.stdout);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("could not identify"),
            "{args:?} stderr: {stderr}"
        );
    }
}

#[tokio::test]
async fn unidentified_notes_are_json_under_json_compact() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_any(
        &server,
        "/v2/team/9001/guest",
        invite_reply("someone@example.com"),
    )
    .await;
    mount_any(
        &server,
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "items": []}}),
    )
    .await;

    let out = run(
        dir.path(),
        &server,
        &[
            "--output",
            "json-compact",
            "guest",
            "invite",
            "--email",
            "new@example.com",
        ],
    );
    let got: Value = serde_json::from_str(&out).expect("JSON");
    assert_eq!(got["invited"], "new@example.com");
    assert!(got["note"].as_str().unwrap().contains("could not identify"));

    let out = run(
        dir.path(),
        &server,
        &[
            "--output",
            "json-compact",
            "checklist",
            "add-item",
            "cl1",
            "--name",
            "Ship",
        ],
    );
    let got: Value = serde_json::from_str(&out).expect("JSON");
    assert!(got["message"]
        .as_str()
        .unwrap()
        .contains("could not identify it"));
}

#[tokio::test]
async fn checklist_add_item_name_match_beats_newer_item() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // A newer item under another name (e.g. added by a parallel call) must
    // not be reported as ours.
    mount_any(
        &server,
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "items": [
            {"id": "old", "name": "Ship", "date_created": "1567711500000"},
            {"id": "new", "name": "Ship!", "date_created": "1567711999999"}
        ]}}),
    )
    .await;
    let out = run(
        dir.path(),
        &server,
        &["-q", "checklist", "add-item", "cl1", "--name", "Ship"],
    );
    assert_eq!(out.trim(), "old");
}

#[tokio::test]
async fn checklist_add_item_parallel_adds_each_get_their_own_id() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    // Two calls landed a millisecond apart; both see the same checklist.
    mount_any(
        &server,
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "items": [
            {"id": "id-a", "name": "Write tests", "date_created": "1567711999998"},
            {"id": "id-b", "name": "Update docs", "date_created": "1567711999999"}
        ]}}),
    )
    .await;
    for (name, id) in [("Write tests", "id-a"), ("Update docs", "id-b")] {
        let out = run(
            dir.path(),
            &server,
            &["-q", "checklist", "add-item", "cl1", "--name", name],
        );
        assert_eq!(out.trim(), id, "{name}");
        let got = mcp_call(
            dir.path(),
            &server,
            "clickup_checklist_add_item",
            json!({"checklist_id": "cl1", "name": name}),
        );
        assert_eq!(got[0]["id"], id, "{name}");
    }
}

#[tokio::test]
async fn unidentified_notes_go_to_stderr_under_csv_and_tsv() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_any(
        &server,
        "/v2/team/9001/user",
        invite_reply("someone@example.com"),
    )
    .await;
    mount_any(
        &server,
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "items": []}}),
    )
    .await;
    for mode in ["csv", "tsv"] {
        for args in [
            &["user", "invite", "--email", "new@example.com"][..],
            &["checklist", "add-item", "cl1", "--name", "Ship"][..],
        ] {
            let out = clickup(dir.path(), &server)
                .args(["--output", mode])
                .args(args)
                .assert()
                .success()
                .get_output()
                .clone();
            assert!(
                out.stdout.is_empty(),
                "{mode} {args:?} stdout: {:?}",
                out.stdout
            );
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert!(
                stderr.contains("could not identify"),
                "{mode} {args:?}: {stderr}"
            );
        }
    }
}

#[tokio::test]
async fn checklist_add_item_without_dates_or_name_match_gets_note() {
    let dir = TempDir::new().unwrap();
    let server = MockServer::start().await;
    mount_any(
        &server,
        "/v2/checklist/cl1/checklist_item",
        json!({"checklist": {"id": "cl1", "items": [
            {"id": "a", "name": "First"}, {"id": "b", "name": "Second"}
        ]}}),
    )
    .await;
    let got = mcp_call(
        dir.path(),
        &server,
        "clickup_checklist_add_item",
        json!({"checklist_id": "cl1", "name": "Ship"}),
    );
    assert!(
        got["message"]
            .as_str()
            .unwrap()
            .contains("could not identify it"),
        "{got}"
    );
}
