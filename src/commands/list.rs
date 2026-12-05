use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum ListCommands {
    /// List lists in a folder or space
    List {
        /// Folder ID
        #[arg(long)]
        folder: Option<String>,
        /// Space ID (folderless lists)
        #[arg(long)]
        space: Option<String>,
        /// Include archived
        #[arg(long)]
        archived: bool,
    },
    /// Get list details
    Get {
        /// List ID
        id: String,
    },
    /// Create a list
    Create {
        /// Folder ID
        #[arg(long)]
        folder: Option<String>,
        /// Space ID (folderless)
        #[arg(long)]
        space: Option<String>,
        /// List name
        #[arg(long)]
        name: String,
        /// List content/description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        content: Option<String>,
        /// Priority (1-4)
        #[arg(long)]
        priority: Option<u8>,
        /// Due date: YYYY-MM-DD (local day), YYYY-MM-DDTHH:MM[:SS][Z|±HH:MM], or Unix ms
        #[arg(long)]
        due_date: Option<String>,
    },
    /// Update a list
    Update {
        /// List ID
        id: String,
        /// New name
        #[arg(long)]
        name: Option<String>,
        /// New content (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        content: Option<String>,
    },
    /// Delete a list
    Delete {
        /// List ID
        id: String,
    },
    /// Add a task to this list
    AddTask {
        /// List ID
        list_id: String,
        /// Task ID
        task_id: String,
    },
    /// Remove a task from this list
    RemoveTask {
        /// List ID
        list_id: String,
        /// Task ID
        task_id: String,
    },
}

/// Complete an Update List body. ClickUp's spec requires `name`, so when
/// the change doesn't rename the list its current name is fetched and sent
/// back (#176); a read without a name refuses rather than sending a
/// nameless body.
pub(crate) async fn list_update_body(
    client: &ClickUpClient,
    list_id: &str,
    mut changes: serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Value, CliError> {
    if !changes.contains_key("name") {
        let current = client.get(&format!("/v2/list/{}", list_id)).await?;
        let name = current
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CliError::ClientError {
                message: format!(
                    "could not read the current name of list {}; pass the name (--name) with the update",
                    list_id
                ),
                status: 0,
            })?;
        changes.insert("name".into(), serde_json::json!(name));
    }
    Ok(serde_json::Value::Object(changes))
}

pub async fn execute(command: ListCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
    let default_fields = &["id", "name", "task_count", "status", "due_date"];

    match command {
        ListCommands::List {
            folder,
            space,
            archived,
        } => {
            let path = match (&folder, &space) {
                (Some(f), _) => format!("/v2/folder/{}/list?archived={}", f, archived),
                (_, Some(s)) => format!("/v2/space/{}/list?archived={}", s, archived),
                _ => {
                    return Err(CliError::ClientError {
                        message: "Provide --folder or --space".into(),
                        status: 0,
                    });
                }
            };
            let resp = client.get(&path).await?;
            let lists = resp
                .get("lists")
                .and_then(|l| l.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&lists, default_fields, "id");
            Ok(())
        }
        ListCommands::Get { id } => {
            let resp = client.get(&format!("/v2/list/{}", id)).await?;
            output.print_single(&resp, default_fields, "id");
            Ok(())
        }
        ListCommands::Create {
            folder,
            space,
            name,
            content,
            priority,
            due_date,
        } => {
            let path = match (&folder, &space) {
                (Some(f), _) => format!("/v2/folder/{}/list", f),
                (_, Some(s)) => format!("/v2/space/{}/list", s),
                _ => {
                    return Err(CliError::ClientError {
                        message: "Provide --folder or --space".into(),
                        status: 0,
                    });
                }
            };
            let mut body = serde_json::json!({ "name": name });
            if let Some(c) = content {
                body["markdown_content"] = serde_json::Value::String(c);
            }
            if let Some(p) = priority {
                body["priority"] = serde_json::json!(p);
            }
            if let Some(d) = due_date {
                let due = crate::dates::parse_due_date(&d)?;
                body["due_date"] = serde_json::json!(due.ms);
                if due.has_time {
                    body["due_date_time"] = serde_json::Value::Bool(true);
                }
            }
            let resp = client.post(&path, &body).await?;
            output.print_single(&resp, default_fields, "id");
            Ok(())
        }
        ListCommands::Update { id, name, content } => {
            let mut changes = serde_json::Map::new();
            if let Some(n) = name {
                changes.insert("name".into(), serde_json::Value::String(n));
            }
            if let Some(c) = content {
                changes.insert("markdown_content".into(), serde_json::Value::String(c));
            }
            if changes.is_empty() {
                return Err(super::no_changes("list update", "--name, --content"));
            }
            let body = list_update_body(&client, &id, changes).await?;
            let resp = client.put(&format!("/v2/list/{}", id), &body).await?;
            output.print_single(&resp, default_fields, "id");
            Ok(())
        }
        ListCommands::Delete { id } => {
            client.delete(&format!("/v2/list/{}", id)).await?;
            output.print_message(&format!("List {} deleted", id));
            Ok(())
        }
        ListCommands::AddTask { list_id, task_id } => {
            let task = crate::git::parse_task_id(&task_id);
            if task.is_custom {
                return Err(CliError::ClientError {
                    message: crate::git::custom_id_unsupported(
                        &task.raw,
                        "list add-task",
                        "task get",
                    ),
                    status: 0,
                });
            }
            client
                .post(
                    &format!("/v2/list/{}/task/{}", list_id, task.id),
                    &serde_json::json!({}),
                )
                .await?;
            output.print_message(&format!("Task {} added to list {}", task.raw, list_id));
            Ok(())
        }
        ListCommands::RemoveTask { list_id, task_id } => {
            let task = crate::git::parse_task_id(&task_id);
            if task.is_custom {
                return Err(CliError::ClientError {
                    message: crate::git::custom_id_unsupported(
                        &task.raw,
                        "list remove-task",
                        "task get",
                    ),
                    status: 0,
                });
            }
            client
                .delete(&format!("/v2/list/{}/task/{}", list_id, task.id))
                .await?;
            output.print_message(&format!("Task {} removed from list {}", task.raw, list_id));
            Ok(())
        }
    }
}
