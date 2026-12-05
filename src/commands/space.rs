use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum SpaceCommands {
    /// List spaces in workspace
    List {
        /// Include archived spaces
        #[arg(long)]
        archived: bool,
    },
    /// Get space details
    Get {
        /// Space ID
        id: String,
    },
    /// Create a new space
    Create {
        /// Space name
        #[arg(long)]
        name: String,
        /// Make space private (ClickUp ignores this on create, so the CLI
        /// applies it with a follow-up update)
        #[arg(long)]
        private: bool,
        /// Allow multiple assignees
        #[arg(long)]
        multiple_assignees: bool,
    },
    /// Update a space (its other settings, such as multiple assignees, are kept)
    Update {
        /// Space ID
        id: String,
        /// New name
        #[arg(long)]
        name: Option<String>,
        /// Color hex
        #[arg(long)]
        color: Option<String>,
        /// Make the space private (true) or public (false)
        #[arg(long, value_name = "true|false")]
        private: Option<bool>,
    },
    /// Delete a space
    Delete {
        /// Space ID
        id: String,
    },
}

/// Feature set sent on space create. ClickUp's CreateSpacerequest requires
/// `features` with every one of these keys (#161); `priorities` isn't in the
/// spec but is honoured and was sent before, so it is kept.
pub(crate) fn default_space_features() -> serde_json::Value {
    serde_json::json!({
        "due_dates": {
            "enabled": true,
            "start_date": false,
            "remap_due_dates": false,
            "remap_closed_due_date": false,
        },
        "time_tracking": { "enabled": true },
        "tags": { "enabled": true },
        "time_estimates": { "enabled": true },
        "checklists": { "enabled": true },
        "custom_fields": { "enabled": true },
        "remap_dependencies": { "enabled": true },
        "dependency_warning": { "enabled": true },
        "portfolios": { "enabled": true },
        "priorities": { "enabled": true },
    })
}

/// Settings ClickUp's Update Space (PUT /v2/space/{id}) requires. A field
/// left out is not kept: a missing `multiple_assignees` is applied as
/// false (#176, confirmed live), so each one is sent back from the
/// current space.
const SPACE_UPDATE_FIELDS: &[&str] = &[
    "name",
    "color",
    "private",
    "admin_can_manage",
    "multiple_assignees",
    "features",
];

/// Build a complete Update Space body: fetch the space, carry its current
/// settings over, and apply `changes` on top. Refuses (sending nothing)
/// when the read doesn't return the settings that would otherwise be
/// reset, rather than sending a partial body.
pub(crate) async fn full_space_update_body(
    client: &ClickUpClient,
    space_id: &str,
    changes: serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Value, CliError> {
    let current = client.get(&format!("/v2/space/{}", space_id)).await?;
    let readable = current.get("name").is_some_and(|v| v.is_string())
        && current
            .get("multiple_assignees")
            .is_some_and(|v| v.is_boolean())
        && current.get("features").is_some_and(|v| v.is_object());
    if !readable {
        return Err(CliError::ClientError {
            message: format!(
                "could not read the current settings of space {}; refusing to send a partial \
                 update that would reset multiple_assignees and features",
                space_id
            ),
            status: 0,
        });
    }
    let mut body = serde_json::Map::new();
    for &key in SPACE_UPDATE_FIELDS {
        if let Some(v) = current.get(key).filter(|v| !v.is_null()) {
            body.insert(key.to_string(), v.clone());
        }
    }
    body.extend(changes);
    Ok(serde_json::Value::Object(body))
}

/// ClickUp ignores `private: true` on Create Space (#176, confirmed live:
/// the space comes back public). When privacy was asked for and the new
/// space isn't private, apply it with a full Update Space and return the
/// updated space. Under --dry-run the create returns no id, so there is
/// nothing to follow up.
pub(crate) async fn apply_private_after_create(
    client: &ClickUpClient,
    private: bool,
    created: serde_json::Value,
) -> Result<serde_json::Value, CliError> {
    if !private || created.get("private") == Some(&serde_json::Value::Bool(true)) {
        return Ok(created);
    }
    let id = match created.get("id") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => return Ok(created),
    };
    let mut changes = serde_json::Map::new();
    changes.insert("private".into(), serde_json::Value::Bool(true));
    let result = match full_space_update_body(client, &id, changes).await {
        Ok(body) => client.put(&format!("/v2/space/{}", id), &body).await,
        Err(e) => Err(e),
    };
    // The space exists by now: a failed follow-up must say so, or a retry
    // creates a second public space. The error keeps its exit code.
    result.map_err(|e| {
        e.map_message(|cause| {
            format!(
                "space {id} was created but is NOT private: {cause}. Do not retry the create; \
                 run `space update {id} --private true` (MCP: clickup_space_update with \
                 private=true), or fix permissions first"
            )
        })
    })
}

pub async fn execute(command: SpaceCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        SpaceCommands::List { archived } => {
            let ws_id = resolve_workspace(cli)?;
            let resp = client
                .get(&format!("/v2/team/{}/space?archived={}", ws_id, archived))
                .await?;
            let spaces = resp
                .get("spaces")
                .and_then(|s| s.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&spaces, &["id", "name", "private", "archived"], "id");
            Ok(())
        }
        SpaceCommands::Get { id } => {
            let resp = client.get(&format!("/v2/space/{}", id)).await?;
            output.print_single(&resp, &["id", "name", "private", "archived"], "id");
            Ok(())
        }
        SpaceCommands::Create {
            name,
            private,
            multiple_assignees,
        } => {
            let ws_id = resolve_workspace(cli)?;
            let body = serde_json::json!({
                "name": name,
                "multiple_assignees": multiple_assignees,
                "features": default_space_features(),
                "private": private,
            });
            let resp = client
                .post(&format!("/v2/team/{}/space", ws_id), &body)
                .await?;
            if private && client.is_dry_run() {
                crate::output::note(
                    "dry_run_followup",
                    "note: a real run also sends PUT /v2/space/<new id> (after reading the new \
                     space) to apply privacy, because ClickUp ignores private on create",
                    serde_json::json!({ "method": "PUT", "path": "/v2/space/<new id>" }),
                );
            }
            let resp = apply_private_after_create(&client, private, resp).await?;
            output.print_single(&resp, &["id", "name", "private"], "id");
            Ok(())
        }
        SpaceCommands::Update {
            id,
            name,
            color,
            private,
        } => {
            let mut changes = serde_json::Map::new();
            if let Some(n) = name {
                changes.insert("name".into(), serde_json::Value::String(n));
            }
            if let Some(c) = color {
                changes.insert("color".into(), serde_json::Value::String(c));
            }
            if let Some(p) = private {
                changes.insert("private".into(), serde_json::Value::Bool(p));
            }
            if changes.is_empty() {
                return Err(super::no_changes(
                    "space update",
                    "--name, --color, --private",
                ));
            }
            let body = full_space_update_body(&client, &id, changes).await?;
            let resp = client.put(&format!("/v2/space/{}", id), &body).await?;
            output.print_single(&resp, &["id", "name", "private"], "id");
            Ok(())
        }
        SpaceCommands::Delete { id } => {
            client.delete(&format!("/v2/space/{}", id)).await?;
            output.print_message(&format!("Space {} deleted", id));
            Ok(())
        }
    }
}
