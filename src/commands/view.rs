use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum ViewCommands {
    /// List views (use one scope flag: --workspace-level, --space, --folder, --list)
    List {
        /// List workspace-level views
        #[arg(long = "workspace-level", conflicts_with_all = &["space", "folder", "list"])]
        workspace_level: bool,
        /// Space ID
        #[arg(long, conflicts_with_all = &["workspace_level", "folder", "list"])]
        space: Option<String>,
        /// Folder ID
        #[arg(long, conflicts_with_all = &["workspace_level", "space", "list"])]
        folder: Option<String>,
        /// List ID
        #[arg(long, conflicts_with_all = &["workspace_level", "space", "folder"])]
        list: Option<String>,
    },
    /// Get a view by ID
    Get {
        /// View ID
        id: String,
    },
    /// Create a view (use one scope flag: --workspace-level, --space, --folder, --list)
    Create {
        /// View name
        #[arg(long)]
        name: String,
        /// View type (list, board, calendar, gantt, activity, map, workload, table, doc, chat, embed)
        #[arg(long = "type", value_name = "TYPE", alias = "view-type")]
        view_type: String,
        /// Create workspace-level view
        #[arg(long = "workspace-level", conflicts_with_all = &["space", "folder", "list"])]
        workspace_level: bool,
        /// Space ID
        #[arg(long, conflicts_with_all = &["workspace_level", "folder", "list"])]
        space: Option<String>,
        /// Folder ID
        #[arg(long, conflicts_with_all = &["workspace_level", "space", "list"])]
        folder: Option<String>,
        /// List ID
        #[arg(long, conflicts_with_all = &["workspace_level", "space", "folder"])]
        list: Option<String>,
    },
    /// Update a view
    Update {
        /// View ID
        id: String,
        /// New name
        #[arg(long)]
        name: Option<String>,
    },
    /// Delete a view
    Delete {
        /// View ID
        id: String,
    },
    /// List tasks in a view. Honours global --all/--page/--limit for pagination.
    Tasks {
        /// View ID
        id: String,
    },
}

const VIEW_FIELDS: &[&str] = &["id", "name", "type"];

pub async fn execute(command: ViewCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        ViewCommands::List {
            workspace_level: workspace,
            space,
            folder,
            list,
        } => {
            let url = if workspace {
                let ws_id = resolve_workspace(cli)?;
                format!("/v2/team/{}/view", ws_id)
            } else if let Some(id) = space {
                format!("/v2/space/{}/view", id)
            } else if let Some(id) = folder {
                format!("/v2/folder/{}/view", id)
            } else if let Some(id) = list {
                format!("/v2/list/{}/view", id)
            } else {
                return Err(CliError::ClientError {
                    message:
                        "Specify a scope: --workspace-level, --space ID, --folder ID, or --list ID"
                            .into(),
                    status: 0,
                });
            };
            let resp = client.get(&url).await?;
            let views = resp
                .get("views")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&views, VIEW_FIELDS, "id");
            Ok(())
        }
        ViewCommands::Get { id } => {
            let resp = client.get(&format!("/v2/view/{}", id)).await?;
            let view = resp.get("view").cloned().unwrap_or(resp);
            output.print_single(&view, VIEW_FIELDS, "id");
            Ok(())
        }
        ViewCommands::Create {
            name,
            view_type,
            workspace_level: workspace,
            space,
            folder,
            list,
        } => {
            let url = if workspace {
                let ws_id = resolve_workspace(cli)?;
                format!("/v2/team/{}/view", ws_id)
            } else if let Some(id) = space {
                format!("/v2/space/{}/view", id)
            } else if let Some(id) = folder {
                format!("/v2/folder/{}/view", id)
            } else if let Some(id) = list {
                format!("/v2/list/{}/view", id)
            } else {
                return Err(CliError::ClientError {
                    message:
                        "Specify a scope: --workspace-level, --space ID, --folder ID, or --list ID"
                            .into(),
                    status: 0,
                });
            };
            let body = default_view_body(&name, &view_type);
            let resp = client.post(&url, &body).await?;
            let view = resp.get("view").cloned().unwrap_or(resp);
            output.print_single(&view, VIEW_FIELDS, "id");
            Ok(())
        }
        ViewCommands::Update { id, name } => {
            if name.is_none() {
                return Err(super::no_changes("view update", "--name"));
            }
            let body = full_view_update_body(&client, &id, name.as_deref(), None).await?;
            let resp = client.put(&format!("/v2/view/{}", id), &body).await?;
            let view = resp.get("view").cloned().unwrap_or(resp);
            output.print_single(&view, VIEW_FIELDS, "id");
            Ok(())
        }
        ViewCommands::Delete { id } => {
            client.delete(&format!("/v2/view/{}", id)).await?;
            output.print_message(&format!("View {} deleted", id));
            Ok(())
        }
        ViewCommands::Tasks { id } => {
            let tasks = crate::commands::pagination::walk_page(cli, &client, "tasks", |p| {
                format!("/v2/view/{}/task?page={}", id, p)
            })
            .await?;
            output.print_items(&tasks, &["id", "name", "status", "assignees"], "id");
            Ok(())
        }
    }
}

/// Build the minimal create-view body that ClickUp's v2 spec accepts.
///
/// All of `grouping`, `divide`, `sorting`, `filters`, `columns`,
/// `team_sidebar`, and `settings` are marked required by the OpenAPI spec.
/// Sending only `{name, type}` 400s. We populate them with the documented
/// neutral defaults so a basic `view create --name X --type list ...` call
/// succeeds; the resulting view can be reshaped in the ClickUp UI afterwards.
/// Fields ClickUp's Update View (PUT /v2/view/{id}) requires. The endpoint
/// replaces the whole view, so sending only `{name}` (as earlier releases
/// did, #161) is rejected or resets the view's configuration.
const VIEW_UPDATE_FIELDS: &[&str] = &[
    "name",
    "type",
    "parent",
    "grouping",
    "divide",
    "sorting",
    "filters",
    "columns",
    "team_sidebar",
    "settings",
];

/// Build a complete Update View body: fetch the current view, keep its
/// configuration, and apply the requested name/type changes on top.
/// Fields the GET response lacks fall back to the defaults used by
/// `view create`.
pub(crate) async fn full_view_update_body(
    client: &ClickUpClient,
    view_id: &str,
    name: Option<&str>,
    view_type: Option<&str>,
) -> Result<serde_json::Value, CliError> {
    let resp = client.get(&format!("/v2/view/{}", view_id)).await?;
    let current = match resp.get("view") {
        Some(v @ serde_json::Value::Object(_)) => v.clone(),
        _ => resp,
    };
    // An empty or unrecognised read would merge into the create defaults
    // (and `name: ""`), resetting the view's configuration (#176): refuse.
    let (Some(cur_name), Some(cur_type)) = (
        current
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty()),
        current
            .get("type")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty()),
    ) else {
        return Err(CliError::ClientError {
            message: format!(
                "could not read the current settings of view {}; refusing to send an update \
                 that would reset its configuration",
                view_id
            ),
            status: 0,
        });
    };
    let defaults = default_view_body(cur_name, cur_type);
    let mut body = serde_json::Map::new();
    for &key in VIEW_UPDATE_FIELDS {
        let value = current
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| defaults.get(key))
            .cloned();
        if let Some(v) = value {
            body.insert(key.to_string(), v);
        }
    }
    if let Some(n) = name {
        body.insert("name".into(), serde_json::json!(n));
    }
    if let Some(t) = view_type {
        body.insert("type".into(), serde_json::json!(t));
    }
    Ok(serde_json::Value::Object(body))
}

pub(crate) fn default_view_body(name: &str, view_type: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "type": view_type,
        "grouping": {
            "field": null,
            "dir": 1,
            "collapsed": [],
            "ignore": false
        },
        "divide": {
            "field": null,
            "dir": null,
            "collapsed": []
        },
        "sorting": {"fields": []},
        "filters": {
            "op": "AND",
            "fields": [],
            "search": "",
            "show_closed": false
        },
        "columns": {"fields": []},
        "team_sidebar": {
            "assignees": [],
            "assigned_comments": false,
            "unassigned_tasks": false
        },
        "settings": {
            "show_task_locations": false,
            "show_subtasks": 3,
            "show_subtask_parent_names": false,
            "show_closed_subtasks": false,
            "show_assignees": true,
            "show_images": true,
            "collapse_empty_columns": null,
            "me_comments": true,
            "me_subtasks": true,
            "me_checklists": true
        }
    })
}
