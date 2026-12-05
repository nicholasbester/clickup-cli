use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::error::CliError;
use crate::git;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum ChecklistCommands {
    /// Create a checklist on a task
    Create {
        /// Checklist name
        #[arg(long)]
        name: String,
        /// Task ID (auto-detected from git branch if omitted)
        #[arg(long)]
        task: Option<String>,
    },
    /// Update a checklist
    Update {
        /// Checklist ID
        id: String,
        /// New name
        #[arg(long)]
        name: Option<String>,
        /// Position
        #[arg(long)]
        position: Option<i64>,
    },
    /// Delete a checklist
    Delete {
        /// Checklist ID
        id: String,
    },
    /// Add an item to a checklist
    AddItem {
        /// Checklist ID
        id: String,
        /// Item name
        #[arg(long)]
        name: String,
        /// Assignee user ID
        #[arg(long)]
        assignee: Option<i64>,
    },
    /// Update a checklist item
    UpdateItem {
        /// Checklist ID
        id: String,
        /// Item ID
        item_id: String,
        /// New name
        #[arg(long)]
        name: Option<String>,
        /// Mark as resolved (`--resolved` or `--resolved=true`), or unresolved (`--resolved=false`)
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
        resolved: Option<bool>,
        /// Assignee user ID
        #[arg(long)]
        assignee: Option<i64>,
        /// Parent item ID (nest under another item)
        #[arg(long)]
        parent: Option<String>,
    },
    /// Delete a checklist item
    DeleteItem {
        /// Checklist ID
        id: String,
        /// Item ID
        item_id: String,
    },
}

/// Pick the item `add-item` just created out of the checklist ClickUp
/// returns (the endpoint answers with the whole checklist, not the item,
/// #174). Every item, nested `children` included, is a candidate.
///
/// A name match always wins: the newest item whose `name` equals `name`,
/// else the newest whose trimmed name equals the trimmed `name`. Items
/// added in parallel under other names are never reported, even when they
/// are newer. Only with no name match is the newest dated item used; when no
/// item has a `date_created`, `None`.
pub(crate) fn find_added_item(
    checklist: &serde_json::Value,
    name: &str,
) -> Option<serde_json::Value> {
    fn walk<'a>(items: &'a [serde_json::Value], out: &mut Vec<&'a serde_json::Value>) {
        for item in items {
            out.push(item);
            if let Some(children) = item.get("children").and_then(|c| c.as_array()) {
                walk(children, out);
            }
        }
    }
    let created = |item: &serde_json::Value| -> Option<i64> {
        match item.get("date_created")? {
            serde_json::Value::String(s) => s.trim().parse().ok(),
            serde_json::Value::Number(n) => n.as_i64(),
            _ => None,
        }
    };
    let item_name = |item: &serde_json::Value| -> String {
        item.get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let mut all = Vec::new();
    walk(checklist.get("items")?.as_array()?, &mut all);
    // max_by_key keeps the last of equal keys, i.e. the later item.
    let newest_matching = |pred: &dyn Fn(&serde_json::Value) -> bool| {
        all.iter()
            .copied()
            .filter(|i| pred(i))
            .max_by_key(|i| created(i))
    };
    let by_name = newest_matching(&|i| item_name(i) == name)
        .or_else(|| newest_matching(&|i| item_name(i).trim() == name.trim()));
    let newest_dated = all
        .iter()
        .copied()
        .filter_map(|i| created(i).map(|d| (d, i)))
        .max_by_key(|(d, _)| *d);
    let picked = match (by_name, newest_dated) {
        (Some(m), _) => m,
        (None, Some((_, n))) => n,
        (None, None) => return None,
    };
    Some(picked.clone())
}

/// Message shown when `add-item` cannot find any item in the returned
/// checklist.
pub(crate) fn added_item_missing_note(checklist_id: &str, name: &str) -> String {
    format!(
        "Added item '{}' to checklist {}; could not identify it in the response",
        name, checklist_id
    )
}

pub async fn execute(command: ChecklistCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        ChecklistCommands::Create { task, name } => {
            let task = git::require_task(cli, task.as_deref(), true)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            let body = serde_json::json!({ "name": name });
            let resp = client
                .post(&format!("/v2/task/{}/checklist{}", task.id, q), &body)
                .await?;
            let checklist = resp.get("checklist").cloned().unwrap_or(resp);
            output.print_single(&checklist, &["id", "name", "task_id", "orderindex"], "id");
            Ok(())
        }
        ChecklistCommands::Update { id, name, position } => {
            let mut body = serde_json::Map::new();
            if let Some(n) = name {
                body.insert("name".into(), serde_json::Value::String(n));
            }
            if let Some(p) = position {
                body.insert("position".into(), serde_json::json!(p));
            }
            if body.is_empty() {
                return Err(super::no_changes("checklist update", "--name, --position"));
            }
            let resp = client
                .put(
                    &format!("/v2/checklist/{}", id),
                    &serde_json::Value::Object(body),
                )
                .await?;
            let checklist = resp.get("checklist").cloned().unwrap_or(resp);
            output.print_single(&checklist, &["id", "name", "orderindex"], "id");
            Ok(())
        }
        ChecklistCommands::Delete { id } => {
            client.delete(&format!("/v2/checklist/{}", id)).await?;
            output.print_message(&format!("Checklist {} deleted", id));
            Ok(())
        }
        ChecklistCommands::AddItem { id, name, assignee } => {
            let mut body = serde_json::json!({ "name": name });
            if let Some(a) = assignee {
                body["assignee"] = serde_json::json!(a);
            }
            let resp = client
                .post(&format!("/v2/checklist/{}/checklist_item", id), &body)
                .await?;
            let checklist = resp.get("checklist").cloned().unwrap_or(resp);
            // Print the new item (its id feeds update-item/delete-item), not
            // the parent checklist (#174).
            match find_added_item(&checklist, &name) {
                Some(item) => {
                    output.print_single(&item, &["id", "name", "resolved", "assignee"], "id")
                }
                None => {
                    let note = added_item_missing_note(&id, &name);
                    let compact = serde_json::json!({ "message": note });
                    output.print_unresolved(&checklist, compact, &note);
                }
            }
            Ok(())
        }
        ChecklistCommands::UpdateItem {
            id,
            item_id,
            name,
            resolved,
            assignee,
            parent,
        } => {
            let mut body = serde_json::Map::new();
            if let Some(n) = name {
                body.insert("name".into(), serde_json::Value::String(n));
            }
            if let Some(r) = resolved {
                body.insert("resolved".into(), serde_json::Value::Bool(r));
            }
            if let Some(a) = assignee {
                body.insert("assignee".into(), serde_json::json!(a));
            }
            if let Some(p) = parent {
                body.insert("parent".into(), serde_json::Value::String(p));
            }
            if body.is_empty() {
                return Err(super::no_changes(
                    "checklist update-item",
                    "--name, --resolved, --assignee, --parent",
                ));
            }
            let resp = client
                .put(
                    &format!("/v2/checklist/{}/checklist_item/{}", id, item_id),
                    &serde_json::Value::Object(body),
                )
                .await?;
            let checklist = resp.get("checklist").cloned().unwrap_or(resp);
            output.print_single(&checklist, &["id", "name"], "id");
            Ok(())
        }
        ChecklistCommands::DeleteItem { id, item_id } => {
            client
                .delete(&format!("/v2/checklist/{}/checklist_item/{}", id, item_id))
                .await?;
            output.print_message(&format!("Checklist item {} deleted", item_id));
            Ok(())
        }
    }
}
