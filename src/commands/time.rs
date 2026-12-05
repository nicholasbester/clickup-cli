use crate::client::{encode_query_value, ClickUpClient};
use crate::commands::auth::resolve_token;
use crate::commands::workspace::{custom_task_query, resolve_workspace};
use crate::dates::{self, RangeBound};
use crate::error::CliError;
use crate::git;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum TimeCommands {
    /// List time entries
    List {
        /// Filter by start date: YYYY-MM-DD (start of that local day),
        /// YYYY-MM-DDTHH:MM[:SS] (local time), with Z or ±HH:MM for an exact
        /// instant, or Unix ms (12+ digits)
        #[arg(long)]
        start_date: Option<String>,
        /// Filter by end date: YYYY-MM-DD (end of that local day),
        /// YYYY-MM-DDTHH:MM[:SS] (local time), with Z or ±HH:MM for an exact
        /// instant, or Unix ms (12+ digits)
        #[arg(long)]
        end_date: Option<String>,
        /// Filter by assignee user ID
        #[arg(long)]
        assignee: Option<String>,
        /// Filter by task ID
        #[arg(long)]
        task: Option<String>,
    },
    /// Get a time entry by ID
    Get {
        /// Time entry ID
        id: String,
    },
    /// Get the currently running timer
    Current,
    /// Create a time entry
    Create {
        /// Start time (Unix ms)
        #[arg(long)]
        start: i64,
        /// Duration in milliseconds
        #[arg(long)]
        duration: i64,
        /// Task ID
        #[arg(long)]
        task: Option<String>,
        /// Description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        description: Option<String>,
        /// Mark as billable
        #[arg(long)]
        billable: bool,
    },
    /// Update a time entry
    Update {
        /// Time entry ID
        id: String,
        /// New start time (Unix ms). ClickUp requires --end with it.
        #[arg(long, requires = "end")]
        start: Option<i64>,
        /// New end time (Unix ms). ClickUp requires --start with it.
        #[arg(long, requires = "start")]
        end: Option<i64>,
        /// New description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        description: Option<String>,
        /// Mark as billable
        #[arg(long)]
        billable: Option<bool>,
    },
    /// Delete a time entry
    Delete {
        /// Time entry ID
        id: String,
    },
    /// Start a timer
    Start {
        /// Task ID to associate with the timer
        #[arg(long)]
        task: Option<String>,
        /// Description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        description: Option<String>,
        /// Mark as billable
        #[arg(long)]
        billable: bool,
    },
    /// Stop the currently running timer
    Stop,
    /// List time entry tags for workspace
    Tags,
    /// Add tags to a time entry
    AddTags {
        /// Time entry ID
        #[arg(long)]
        entry_id: String,
        /// Tag name(s) to add (repeatable; at least one)
        #[arg(long = "tag", required = true)]
        tags: Vec<String>,
        /// Foreground colour (hex, e.g. #FFFFFF) applied to every tag
        /// (default: the tag's existing colour, else #FFFFFF)
        #[arg(long)]
        tag_fg: Option<String>,
        /// Background colour (hex, e.g. #000000) applied to every tag
        /// (default: the tag's existing colour, else #000000)
        #[arg(long)]
        tag_bg: Option<String>,
    },
    /// Remove tags from a time entry
    RemoveTags {
        /// Time entry ID
        #[arg(long)]
        entry_id: String,
        /// Tag name(s) to remove
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Rename a time entry tag
    RenameTag {
        /// Current tag name
        #[arg(long)]
        name: String,
        /// New tag name
        #[arg(long)]
        new_name: String,
        /// New background colour as a hex string (required by ClickUp's spec, e.g. #000000)
        #[arg(long)]
        tag_bg: String,
        /// New foreground colour as a hex string (required by ClickUp's spec, e.g. #FFFFFF)
        #[arg(long)]
        tag_fg: String,
    },
    /// Get history for a time entry
    History {
        /// Time entry ID
        id: String,
    },
}

const TIME_FIELDS: &[&str] = &["id", "task", "duration", "start", "billable"];

/// Flatten a time entry's "task" field from object to name string if needed.
fn flatten_task_field(mut entry: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = entry.as_object_mut() {
        if let Some(task_val) = obj.get("task").cloned() {
            if let Some(name) = task_val.get("name").and_then(|n| n.as_str()) {
                obj.insert(
                    "task".to_string(),
                    serde_json::Value::String(name.to_string()),
                );
            }
        }
    }
    entry
}

/// Colours used for a brand-new time-entry tag when none are given.
pub(crate) const DEFAULT_TAG_FG: &str = "#FFFFFF";
pub(crate) const DEFAULT_TAG_BG: &str = "#000000";

/// Tag objects for Add Tags to Time Entries. ClickUp's spec requires
/// `tag_fg` and `tag_bg` on every tag (#176). A colour not given is taken
/// from the workspace's existing tag of that name (exact match first, then
/// case-insensitive), so adding an existing tag doesn't recolour it, and
/// otherwise defaults to white on black. The workspace's tags are only
/// fetched when a colour is missing; if that read fails nothing is sent,
/// since guessing could recolour an existing tag.
pub(crate) async fn time_tag_objects(
    client: &ClickUpClient,
    ws_id: &str,
    names: &[String],
    tag_fg: Option<&str>,
    tag_bg: Option<&str>,
) -> Result<Vec<serde_json::Value>, CliError> {
    let existing = if tag_fg.is_some() && tag_bg.is_some() {
        Vec::new()
    } else {
        client
            .get(&format!("/v2/team/{}/time_entries/tags", ws_id))
            .await
            .map_err(|e| {
                e.map_message(|cause| {
                    format!(
                        "could not read the workspace's time-entry tags to keep their colours \
                         (ClickUp requires tag_fg and tag_bg on every tag); nothing was sent. \
                         Pass both --tag-fg and --tag-bg (MCP: tag_fg and tag_bg) to skip the \
                         lookup: {cause}"
                    )
                })
            })?
            .get("data")
            .and_then(|d| d.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let tag_name =
        |t: &serde_json::Value| t.get("name").and_then(|n| n.as_str()).map(str::to_string);
    let colour = |name: &str, key: &str, given: Option<&str>, default: &str| -> String {
        given
            .map(str::to_string)
            .or_else(|| {
                existing
                    .iter()
                    .find(|t| tag_name(t).as_deref() == Some(name))
                    .or_else(|| {
                        existing.iter().find(|t| {
                            tag_name(t).is_some_and(|n| n.to_lowercase() == name.to_lowercase())
                        })
                    })
                    .and_then(|t| t.get(key))
                    .and_then(|c| c.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| default.to_string())
    };
    Ok(names
        .iter()
        .map(|n| {
            serde_json::json!({
                "name": n,
                "tag_fg": colour(n, "tag_fg", tag_fg, DEFAULT_TAG_FG),
                "tag_bg": colour(n, "tag_bg", tag_bg, DEFAULT_TAG_BG),
            })
        })
        .collect())
}

pub async fn execute(command: TimeCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
    let ws_id = resolve_workspace(cli)?;

    match command {
        TimeCommands::List {
            start_date,
            end_date,
            assignee,
            task,
        } => {
            let mut params = Vec::new();
            if let Some(s) = start_date {
                let ms = dates::parse_range_bound(&s, RangeBound::Start)?;
                params.push(format!("start_date={}", ms));
            }
            if let Some(e) = end_date {
                let ms = dates::parse_range_bound(&e, RangeBound::End)?;
                params.push(format!("end_date={}", ms));
            }
            if let Some(a) = assignee {
                params.push(format!("assignee={}", a));
            }
            if let Some(t) = git::resolve_task(cli, task.as_deref(), true)? {
                params.push(format!("task_id={}", encode_query_value(&t.id)));
                if t.is_custom {
                    params.push("custom_task_ids=true".to_string());
                    params.push(format!("team_id={}", ws_id));
                }
            }
            let query = if params.is_empty() {
                String::new()
            } else {
                format!("?{}", params.join("&"))
            };
            let resp = client
                .get(&format!("/v2/team/{}/time_entries{}", ws_id, query))
                .await?;
            let entries: Vec<serde_json::Value> = resp
                .get("data")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(flatten_task_field)
                .collect();
            output.print_items(&entries, TIME_FIELDS, "id");
            Ok(())
        }
        TimeCommands::Get { id } => {
            let resp = client
                .get(&format!("/v2/team/{}/time_entries/{}", ws_id, id))
                .await?;
            let entry = resp
                .get("data")
                .cloned()
                .map(flatten_task_field)
                .unwrap_or(resp);
            output.print_single(&entry, TIME_FIELDS, "id");
            Ok(())
        }
        TimeCommands::Current => {
            let resp = client
                .get(&format!("/v2/team/{}/time_entries/current", ws_id))
                .await?;
            // No running timer comes back as `{"data": null}` (or without a
            // `data` key): say so in the table and return an empty list
            // elsewhere, instead of a row of dashes / `[null]` (#170).
            let entry = resp
                .get("data")
                .filter(|d| !d.is_null())
                .map(|d| flatten_task_field(d.clone()));
            match entry {
                Some(entry) => output.print_single(&entry, TIME_FIELDS, "id"),
                None if output.mode == "table" && !output.quiet => {
                    output.print_message("No timer running")
                }
                None => output.print_items(&[], TIME_FIELDS, "id"),
            }
            Ok(())
        }
        TimeCommands::Create {
            start,
            duration,
            task,
            description,
            billable,
        } => {
            let mut body = serde_json::json!({
                "start": start,
                "duration": duration,
                "billable": billable,
            });
            let mut query = String::new();
            if let Some(t) = git::resolve_task(cli, task.as_deref(), true)? {
                query = custom_task_query(cli, &t)?;
                body["tid"] = serde_json::Value::String(t.id);
            }
            if let Some(d) = description {
                body["description"] = serde_json::Value::String(d);
            }
            let resp = client
                .post(&format!("/v2/team/{}/time_entries{}", ws_id, query), &body)
                .await?;
            let entry = resp
                .get("data")
                .cloned()
                .map(flatten_task_field)
                .unwrap_or(resp);
            output.print_single(&entry, TIME_FIELDS, "id");
            Ok(())
        }
        TimeCommands::Update {
            id,
            start,
            end,
            description,
            billable,
        } => {
            if start.is_none() && description.is_none() && billable.is_none() {
                return Err(super::no_changes(
                    "time update",
                    "--start/--end, --description, --billable",
                ));
            }
            // Spec: `tags` is required and start/end are integers (#161).
            // An empty "add" leaves the entry's tags untouched; tag changes
            // go through `time add-tags` / `time remove-tags`.
            let mut body = serde_json::Map::new();
            body.insert("tags".into(), serde_json::json!([]));
            body.insert("tag_action".into(), serde_json::json!("add"));
            if let Some(s) = start {
                body.insert("start".into(), serde_json::json!(s));
            }
            if let Some(e) = end {
                body.insert("end".into(), serde_json::json!(e));
            }
            if let Some(d) = description {
                body.insert("description".into(), serde_json::Value::String(d));
            }
            if let Some(b) = billable {
                body.insert("billable".into(), serde_json::Value::Bool(b));
            }
            let resp = client
                .put(
                    &format!("/v2/team/{}/time_entries/{}", ws_id, id),
                    &serde_json::Value::Object(body),
                )
                .await?;
            let entry = resp
                .get("data")
                .cloned()
                .map(flatten_task_field)
                .unwrap_or(resp);
            output.print_single(&entry, TIME_FIELDS, "id");
            Ok(())
        }
        TimeCommands::Delete { id } => {
            client
                .delete(&format!("/v2/team/{}/time_entries/{}", ws_id, id))
                .await?;
            output.print_message(&format!("Time entry {} deleted", id));
            Ok(())
        }
        TimeCommands::Start {
            task,
            description,
            billable,
        } => {
            let mut body = serde_json::json!({ "billable": billable });
            let mut query = String::new();
            if let Some(t) = git::resolve_task(cli, task.as_deref(), true)? {
                query = custom_task_query(cli, &t)?;
                body["tid"] = serde_json::Value::String(t.id);
            }
            if let Some(d) = description {
                body["description"] = serde_json::Value::String(d);
            }
            let resp = client
                .post(
                    &format!("/v2/team/{}/time_entries/start{}", ws_id, query),
                    &body,
                )
                .await?;
            let entry = resp
                .get("data")
                .cloned()
                .map(flatten_task_field)
                .unwrap_or(resp);
            output.print_single(&entry, TIME_FIELDS, "id");
            Ok(())
        }
        TimeCommands::Stop => {
            let body = serde_json::json!({});
            let resp = client
                .post(&format!("/v2/team/{}/time_entries/stop", ws_id), &body)
                .await?;
            let entry = resp
                .get("data")
                .cloned()
                .map(flatten_task_field)
                .unwrap_or(resp);
            output.print_single(&entry, TIME_FIELDS, "id");
            Ok(())
        }
        TimeCommands::Tags => {
            let resp = client
                .get(&format!("/v2/team/{}/time_entries/tags", ws_id))
                .await?;
            let tags = resp
                .get("data")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&tags, &["name"], "name");
            Ok(())
        }
        TimeCommands::AddTags {
            entry_id,
            tags,
            tag_fg,
            tag_bg,
        } => {
            let tag_objects =
                time_tag_objects(&client, &ws_id, &tags, tag_fg.as_deref(), tag_bg.as_deref())
                    .await?;
            let body = serde_json::json!({
                "time_entry_ids": [entry_id],
                "tags": tag_objects,
            });
            client
                .post(&format!("/v2/team/{}/time_entries/tags", ws_id), &body)
                .await?;
            output.print_message("Tags added");
            Ok(())
        }
        TimeCommands::RemoveTags { entry_id, tags } => {
            let tag_objects: Vec<serde_json::Value> = tags
                .iter()
                .map(|n| serde_json::json!({ "name": n }))
                .collect();
            let body = serde_json::json!({
                "time_entry_ids": [entry_id],
                "tags": tag_objects,
            });
            client
                .delete_with_body(&format!("/v2/team/{}/time_entries/tags", ws_id), &body)
                .await?;
            output.print_message("Tags removed");
            Ok(())
        }
        TimeCommands::RenameTag {
            name,
            new_name,
            tag_bg,
            tag_fg,
        } => {
            // ClickUp's spec for PUT /v2/team/{ws}/time_entries/tags marks
            // tag_bg and tag_fg as required even on a pure rename.
            let body = serde_json::json!({
                "name": name,
                "new_name": new_name,
                "tag_bg": tag_bg,
                "tag_fg": tag_fg,
            });
            client
                .put(&format!("/v2/team/{}/time_entries/tags", ws_id), &body)
                .await?;
            output.print_message(&format!("Tag '{}' renamed to '{}'", name, new_name));
            Ok(())
        }
        TimeCommands::History { id } => {
            let resp = client
                .get(&format!("/v2/team/{}/time_entries/{}/history", ws_id, id))
                .await?;
            let history = resp
                .get("data")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&history, &["id", "date", "field", "before", "after"], "id");
            Ok(())
        }
    }
}
