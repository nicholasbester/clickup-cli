use crate::client::{encode_path_segment, ClickUpClient};
use crate::commands::auth::resolve_token;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum FolderCommands {
    /// List folders in a space
    List {
        /// Space ID
        #[arg(long)]
        space: String,
        /// Include archived
        #[arg(long)]
        archived: bool,
        /// Only direct subfolders of this folder (filtered locally)
        #[arg(long)]
        parent: Option<String>,
    },
    /// Get folder details
    Get {
        /// Folder ID
        id: String,
    },
    /// Create a folder
    Create {
        /// Space ID
        #[arg(long)]
        space: String,
        /// Folder name
        #[arg(long)]
        name: String,
        /// Parent folder in the same space (requires workspace subfolder support)
        #[arg(long)]
        parent: Option<String>,
    },
    /// Update a folder
    Update {
        /// Folder ID
        id: String,
        /// New name
        #[arg(long)]
        name: String,
    },
    /// Delete a folder
    Delete {
        /// Folder ID
        id: String,
    },
    /// Move a folder: nest it in another folder (--parent) or make it a
    /// top-level folder of a space (--space)
    Move {
        /// Folder ID
        id: String,
        /// Destination parent folder (requires workspace subfolder support)
        #[arg(long, conflicts_with = "space")]
        parent: Option<String>,
        /// Destination space (the folder becomes top-level there)
        #[arg(long)]
        space: Option<String>,
        /// Position among siblings in the destination (default: top)
        #[arg(long)]
        position: Option<i32>,
        /// Task type remap SOURCE_TYPE_ID:DESTINATION_TYPE_ID (repeatable);
        /// needed when a task type used in the folder is unavailable at the
        /// destination
        #[arg(long = "type-map")]
        type_map: Vec<String>,
    },
}

/// Parse `--type-map SOURCE:DESTINATION` pairs; destination task type IDs
/// are integers per spec.
pub(crate) fn parse_type_map(raw: &[String]) -> Result<Vec<(String, i64)>, String> {
    raw.iter()
        .map(|r| {
            let (src, dst) = r
                .split_once(':')
                .filter(|(s, d)| !s.trim().is_empty() && !d.trim().is_empty())
                .ok_or_else(|| {
                    format!(
                        "--type-map must be SOURCE_TYPE_ID:DESTINATION_TYPE_ID (got '{}')",
                        r
                    )
                })?;
            let dst: i64 = dst.trim().parse().map_err(|_| {
                format!(
                    "destination task type id must be an integer (got '{}')",
                    dst.trim()
                )
            })?;
            Ok((src.trim().to_string(), dst))
        })
        .collect()
}

/// Body for PUT /v2/folder/{id}/position. Only the given fields are sent;
/// a destination (parent folder or space) or a position is required so the
/// request is never an empty no-op, and parent/space are mutually exclusive
/// (ClickUp would silently ignore space_id). Shared with the MCP tool.
pub(crate) fn move_folder_body(
    parent: Option<&str>,
    space: Option<&str>,
    position: Option<i64>,
    type_map: Vec<(String, i64)>,
) -> Result<serde_json::Value, String> {
    if parent.is_some() && space.is_some() {
        return Err("Pass only one destination: a parent folder or a space".into());
    }
    if parent.is_none() && space.is_none() && position.is_none() {
        return Err("Specify a destination parent folder or space (or a position)".into());
    }
    if let Some(p) = position {
        if !(0..=i32::MAX as i64).contains(&p) {
            return Err(format!(
                "position must be a non-negative integer (got {})",
                p
            ));
        }
    }
    let mut body = serde_json::Map::new();
    if let Some(p) = parent {
        body.insert("parent_folder_id".into(), serde_json::json!(p));
    }
    if let Some(s) = space {
        body.insert("space_id".into(), serde_json::json!(s));
    }
    if let Some(p) = position {
        body.insert("position".into(), serde_json::json!(p));
    }
    if !type_map.is_empty() {
        let map: serde_json::Map<String, serde_json::Value> = type_map
            .into_iter()
            .map(|(k, v)| (k, serde_json::json!(v)))
            .collect();
        body.insert("custom_type_map".into(), serde_json::Value::Object(map));
    }
    Ok(serde_json::Value::Object(body))
}

pub async fn execute(command: FolderCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::new(&token, cli.timeout)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        FolderCommands::List {
            space,
            archived,
            parent,
        } => {
            let resp = client
                .get(&format!("/v2/space/{}/folder?archived={}", space, archived))
                .await?;
            let folders = resp
                .get("folders")
                .and_then(|f| f.as_array())
                .cloned()
                .unwrap_or_default();
            // Derive list_count from the lists array length.
            let items: Vec<serde_json::Value> = folders
                .iter()
                .filter(|f| {
                    parent.as_deref().is_none_or(|id| {
                        f.get("parent_folder").and_then(|v| v.as_str()) == Some(id)
                    })
                })
                .map(|f| {
                    let list_count = f
                        .get("lists")
                        .and_then(|l| l.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    // Retain API fields for --output json and custom --fields.
                    let mut item = f.clone();
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("list_count".into(), serde_json::json!(list_count));
                    }
                    item
                })
                .collect();
            output.print_items(
                &items,
                &["id", "name", "parent_folder", "task_count", "list_count"],
                "id",
            );
            Ok(())
        }
        FolderCommands::Get { id } => {
            let resp = client.get(&format!("/v2/folder/{}", id)).await?;
            let list_count = resp
                .get("lists")
                .and_then(|l| l.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let mut item = resp.clone();
            item.as_object_mut()
                .map(|o| o.insert("list_count".into(), serde_json::json!(list_count)));
            output.print_single(
                &item,
                &["id", "name", "parent_folder", "task_count", "list_count"],
                "id",
            );
            Ok(())
        }
        FolderCommands::Create {
            space,
            name,
            parent,
        } => {
            let mut body = serde_json::json!({ "name": name });
            if let Some(parent) = parent {
                body["parent_folder_id"] = serde_json::json!(parent);
            }
            let resp = client
                .post(&format!("/v2/space/{}/folder", space), &body)
                .await?;
            output.print_single(&resp, &["id", "name"], "id");
            Ok(())
        }
        FolderCommands::Update { id, name } => {
            let body = serde_json::json!({ "name": name });
            let resp = client.put(&format!("/v2/folder/{}", id), &body).await?;
            output.print_single(&resp, &["id", "name"], "id");
            Ok(())
        }
        FolderCommands::Delete { id } => {
            client.delete(&format!("/v2/folder/{}", id)).await?;
            output.print_message(&format!("Folder {} deleted", id));
            Ok(())
        }
        FolderCommands::Move {
            id,
            parent,
            space,
            position,
            type_map,
        } => {
            let body = parse_type_map(&type_map)
                .and_then(|map| {
                    move_folder_body(
                        parent.as_deref(),
                        space.as_deref(),
                        position.map(i64::from),
                        map,
                    )
                })
                .map_err(|message| CliError::ClientError { message, status: 0 })?;
            let resp = client
                .put(
                    &format!("/v2/folder/{}/position", encode_path_segment(&id)),
                    &body,
                )
                .await?;
            if resp.get("id").is_some() {
                output.print_single(&resp, &["id", "name"], "id");
            } else {
                output.print_message(&format!("Folder {} moved", id));
            }
            Ok(())
        }
    }
}
