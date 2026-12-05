use crate::client::{encode_path_segment, encode_query_value, ClickUpClient};
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::git;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum TaskCommands {
    /// List tasks in a list
    List {
        /// List ID
        #[arg(long)]
        list: String,
        /// Filter by status
        #[arg(long)]
        status: Option<Vec<String>>,
        /// Filter by assignee
        #[arg(long)]
        assignee: Option<Vec<String>>,
        /// Filter by tag
        #[arg(long)]
        tag: Option<Vec<String>>,
        /// Include closed tasks
        #[arg(long)]
        include_closed: bool,
        /// Include subtasks
        #[arg(long)]
        subtasks: bool,
        /// Order by field
        #[arg(long)]
        order_by: Option<String>,
        /// Reverse sort order
        #[arg(long)]
        reverse: bool,
    },
    /// Search tasks across workspace
    Search {
        /// Filter by space
        #[arg(long)]
        space: Option<String>,
        /// Filter by folder
        #[arg(long)]
        folder: Option<String>,
        /// Filter by list
        #[arg(long)]
        list: Option<String>,
        /// Filter by status
        #[arg(long)]
        status: Option<Vec<String>>,
        /// Filter by assignee
        #[arg(long)]
        assignee: Option<Vec<String>>,
        /// Filter by tag
        #[arg(long)]
        tag: Option<Vec<String>>,
        /// Include closed tasks
        #[arg(long)]
        include_closed: bool,
        /// Include subtasks
        #[arg(long)]
        subtasks: bool,
    },
    /// Get task details
    Get {
        /// Task ID (auto-detected from git branch if omitted)
        id: Option<String>,
        /// Include subtasks
        #[arg(long)]
        subtasks: bool,
        /// Treat ID as custom task ID
        #[arg(long)]
        custom_task_id: bool,
        /// Include the raw `markdown_description` (preserves inline link URLs that
        /// the flattened `description`/`text_content` fields drop)
        #[arg(long)]
        markdown: bool,
    },
    /// Create a task
    Create {
        /// List ID
        #[arg(long)]
        list: String,
        /// Task name
        #[arg(long)]
        name: String,
        /// Description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        description: Option<String>,
        /// Status
        #[arg(long)]
        status: Option<String>,
        /// Priority (1=urgent, 2=high, 3=normal, 4=low)
        #[arg(long)]
        priority: Option<u8>,
        /// Assignee user ID
        #[arg(long)]
        assignee: Option<Vec<String>>,
        /// Tag name
        #[arg(long)]
        tag: Option<Vec<String>>,
        /// Due date: YYYY-MM-DD (local day), YYYY-MM-DDTHH:MM[:SS][Z|±HH:MM], or Unix ms
        #[arg(long)]
        due_date: Option<String>,
        /// Parent task ID (creates subtask)
        #[arg(long)]
        parent: Option<String>,
    },
    /// Update a task
    Update {
        /// Task ID (auto-detected from git branch if omitted)
        id: Option<String>,
        /// New name
        #[arg(long)]
        name: Option<String>,
        /// New status
        #[arg(long)]
        status: Option<String>,
        /// New priority (1-4)
        #[arg(long)]
        priority: Option<u8>,
        /// Add assignee
        #[arg(long)]
        add_assignee: Option<Vec<String>>,
        /// Remove assignee
        #[arg(long)]
        rem_assignee: Option<Vec<String>>,
        /// New description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        description: Option<String>,
        /// New time estimate in milliseconds
        #[arg(long)]
        time_estimate: Option<u64>,
        /// New due date: YYYY-MM-DD (local day), YYYY-MM-DDTHH:MM[:SS][Z|±HH:MM], or Unix ms
        #[arg(long)]
        due_date: Option<String>,
        /// Re-parent: parent task ID (converts this task into a subtask, or moves it between parents)
        #[arg(long)]
        parent: Option<String>,
    },
    /// Delete a task (explicit ID required — never reads the git branch or CLICKUP_TASK_ID)
    Delete {
        /// Task ID (required; never auto-detected from the branch or CLICKUP_TASK_ID)
        id: Option<String>,
    },
    /// Get time in status for task(s)
    TimeInStatus {
        /// Task ID(s) — multiple IDs triggers bulk mode
        ids: Vec<String>,
    },
    /// Add a tag to a task. Usage: add-tag <task_id> <tag_name>  OR  add-tag <tag_name> (task auto-detected from branch)
    AddTag {
        /// Task ID (or tag name if only one arg is given)
        task_or_tag: String,
        /// Tag name (when task_or_tag is a task ID)
        tag_name: Option<String>,
    },
    /// Remove a tag from a task. Usage: remove-tag <task_id> <tag_name>  OR  remove-tag <tag_name> (task auto-detected)
    RemoveTag {
        /// Task ID (or tag name if only one arg is given)
        task_or_tag: String,
        /// Tag name (when task_or_tag is a task ID)
        tag_name: Option<String>,
    },
    /// Add a dependency to a task
    #[command(name = "add-dep")]
    AddDep {
        /// Task ID (auto-detected from git branch if omitted)
        id: Option<String>,
        /// This task depends on another task (task is a blocker)
        #[arg(long, conflicts_with = "dependency_of")]
        depends_on: Option<String>,
        /// This task is a dependency of another task (task is blocked by)
        #[arg(long)]
        dependency_of: Option<String>,
    },
    /// Remove a dependency from a task
    #[command(name = "remove-dep")]
    RemoveDep {
        /// Task ID (auto-detected from git branch if omitted)
        id: Option<String>,
        /// Remove depends-on relationship with this task ID
        #[arg(long, conflicts_with = "dependency_of")]
        depends_on: Option<String>,
        /// Remove dependency-of relationship with this task ID
        #[arg(long)]
        dependency_of: Option<String>,
    },
    /// Link two tasks together
    Link {
        /// Task ID
        id: String,
        /// Target task ID to link to
        target_id: String,
    },
    /// Unlink two tasks
    Unlink {
        /// Task ID
        id: String,
        /// Target task ID to unlink from
        target_id: String,
    },
    /// Move a task to a different list (v3)
    Move {
        /// Destination list ID
        #[arg(long)]
        list: String,
        /// Task ID (auto-detected from git branch if omitted)
        id: Option<String>,
        /// Map a status of the current list to one in the destination list,
        /// as SOURCE_STATUS_ID:DESTINATION_STATUS_ID (repeatable). Required by
        /// ClickUp when the task's status does not exist in the new list.
        #[arg(long = "status-map")]
        status_map: Vec<String>,
        /// Add the current list's Custom Fields to the destination list
        #[arg(long)]
        move_custom_fields: bool,
        /// Only move these Custom Field IDs (repeatable; implies --move-custom-fields)
        #[arg(long = "custom-field")]
        custom_fields: Vec<String>,
    },
    /// Set time estimate on a task (v2 task-level or v3 per-user)
    #[command(name = "set-estimate")]
    SetEstimate {
        /// Assignee user ID, or `unassigned` (v3 per-user estimate). Omit for v2 task-level estimate.
        #[arg(long)]
        assignee: Option<String>,
        /// Time estimate in milliseconds
        #[arg(long)]
        time: u64,
        /// Task ID (auto-detected from git branch if omitted)
        #[arg(long)]
        id: Option<String>,
    },
    /// Replace all per-user time estimates on a task (v3).
    ///
    /// Requires a Business+ plan: the underlying v3
    /// `time_estimates_by_user` endpoint is gated to Business and Enterprise
    /// workspaces. On Free/Unlimited plans the request returns HTTP 400.
    /// Use `task set-estimate` (without `--assignee`) for the v2 task-level
    /// `time_estimate` field, which works on every plan.
    #[command(name = "replace-estimates")]
    ReplaceEstimates {
        /// Per-user estimate in the form ASSIGNEE:MS (repeat for each user).
        /// ASSIGNEE is a numeric user ID or the literal string `unassigned`.
        /// At least one --estimate is required unless --body is provided.
        /// This REPLACES the full set of per-user estimates on the task; any
        /// user not listed here is removed.
        #[arg(long = "estimate")]
        estimates: Vec<String>,
        /// Raw JSON body (overrides --estimate). Must be an array of
        /// {assignee, time} objects per ClickUp's spec.
        #[arg(long)]
        body: Option<String>,
        /// Task ID (auto-detected from git branch if omitted)
        #[arg(long)]
        id: Option<String>,
    },
    /// Merge source tasks into a target task (explicit IDs required; custom
    /// task IDs are not supported by this endpoint)
    Merge {
        /// Target task ID the sources are merged into
        target: String,
        /// Source task ID to merge into the target (repeatable)
        #[arg(long = "source", required = true)]
        sources: Vec<String>,
    },
    /// List legacy tracked time on a task (GET /v2/task/{id}/time)
    #[command(name = "time-list")]
    TimeList {
        /// Task ID (auto-detected from git branch if omitted)
        id: Option<String>,
    },
    /// Track time on a task (legacy endpoint)
    #[command(name = "time-add")]
    TimeAdd {
        /// Task ID (auto-detected from git branch if omitted)
        id: Option<String>,
        /// Start, Unix ms
        #[arg(long)]
        start: i64,
        /// End, Unix ms
        #[arg(long)]
        end: i64,
        /// Total time in ms (default: end - start)
        #[arg(long)]
        time: Option<i64>,
    },
    /// Edit a legacy tracked-time interval (explicit task ID required)
    #[command(name = "time-update")]
    TimeUpdate {
        /// Task ID
        id: String,
        /// Interval ID (from task time-list)
        interval: String,
        /// Start, Unix ms
        #[arg(long)]
        start: i64,
        /// End, Unix ms
        #[arg(long)]
        end: i64,
        /// Total time in ms (default: end - start)
        #[arg(long)]
        time: Option<i64>,
    },
    /// Delete a legacy tracked-time interval (explicit task ID required)
    #[command(name = "time-delete")]
    TimeDelete {
        /// Task ID
        id: String,
        /// Interval ID (from task time-list)
        interval: String,
    },
}

/// Body for POST /v2/task/{id}/merge. Custom task IDs are rejected: the
/// endpoint documents no custom-ID support. `lookup` names the
/// surface-appropriate way to find the regular id.
pub(crate) fn merge_body(
    target: &git::ResolvedTask,
    sources: &[String],
    operation: &str,
    lookup: &str,
) -> Result<serde_json::Value, String> {
    if target.is_custom {
        return Err(git::custom_id_unsupported(&target.raw, operation, lookup));
    }
    if sources.is_empty() {
        return Err("Provide at least one source task to merge".into());
    }
    let mut ids = Vec::with_capacity(sources.len());
    for raw in sources {
        let source = git::parse_task_id(raw);
        if source.is_custom {
            return Err(git::custom_id_unsupported(&source.raw, operation, lookup));
        }
        if source.id.is_empty() {
            return Err("Source task IDs must not be empty".into());
        }
        if source.id == target.id {
            return Err(format!("Cannot merge task {} into itself", source.raw));
        }
        ids.push(serde_json::Value::String(source.id));
    }
    Ok(serde_json::json!({ "source_task_ids": ids }))
}

/// Body for the legacy Track time / Edit time tracked endpoints. The spec
/// requires all of start, end (Unix ms, int64) and time (ms, int32); `time`
/// defaults to end - start.
pub(crate) fn legacy_time_body(
    start: i64,
    end: i64,
    time: Option<i64>,
) -> Result<serde_json::Value, String> {
    if start < 0 || end < 0 {
        return Err("start and end must be non-negative Unix ms timestamps".into());
    }
    if end < start {
        return Err(format!(
            "end ({}) must not be before start ({})",
            end, start
        ));
    }
    let time = time.unwrap_or(end - start);
    if time < 0 || time > i32::MAX as i64 {
        return Err(format!(
            "time must be between 0 and {} ms (got {})",
            i32::MAX,
            time
        ));
    }
    Ok(serde_json::json!({ "start": start, "end": end, "time": time }))
}

/// Flatten GET /v2/task/{id}/time (`{data: [{user, time, intervals}]}`)
/// into one row per interval, tagged with its user.
pub(crate) fn flatten_tracked_time(resp: &serde_json::Value) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    let users = resp
        .get("data")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();
    for entry in users {
        let user = entry.get("user");
        let intervals = entry
            .get("intervals")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default();
        for interval in intervals {
            let mut row = interval.clone();
            if let Some(obj) = row.as_object_mut() {
                obj.insert(
                    "user".into(),
                    user.and_then(|u| u.get("username"))
                        .cloned()
                        .unwrap_or_default(),
                );
                obj.insert(
                    "user_id".into(),
                    user.and_then(|u| u.get("id")).cloned().unwrap_or_default(),
                );
            }
            rows.push(row);
        }
    }
    rows
}

const TRACKED_TIME_FIELDS: &[&str] = &["id", "user", "user_id", "start", "end", "time", "source"];

/// Parse `--status-map SOURCE:DESTINATION` into a home_list status mapping.
pub(crate) fn parse_status_mapping(raw: &str) -> Result<serde_json::Value, String> {
    match raw.split_once(':') {
        Some((src, dst)) if !src.trim().is_empty() && !dst.trim().is_empty() => {
            Ok(serde_json::json!({
                "source_status_id": src.trim(),
                "destination_status_id": dst.trim(),
            }))
        }
        _ => Err(format!(
            "--status-map must be SOURCE_STATUS_ID:DESTINATION_STATUS_ID (got '{}')",
            raw
        )),
    }
}

/// Body for PUT /v3/workspaces/{ws}/tasks/{id}/home_list/{list}. Only the
/// options that were asked for are sent, so a plain move is still `{}`.
pub(crate) fn move_task_body(
    move_custom_fields: bool,
    custom_fields: Vec<serde_json::Value>,
    status_mappings: Vec<serde_json::Value>,
) -> serde_json::Value {
    let mut body = serde_json::Map::new();
    if move_custom_fields || !custom_fields.is_empty() {
        body.insert("move_custom_fields".into(), serde_json::Value::Bool(true));
    }
    if !custom_fields.is_empty() {
        body.insert(
            "custom_fields_to_move".into(),
            serde_json::Value::Array(custom_fields),
        );
    }
    if !status_mappings.is_empty() {
        body.insert(
            "status_mappings".into(),
            serde_json::Value::Array(status_mappings),
        );
    }
    serde_json::Value::Object(body)
}

/// Parse a per-user estimate assignee: a numeric user id (sent as an
/// integer) or the literal `unassigned`, per the time_estimates_by_user spec.
pub(crate) fn estimate_assignee(raw: &str) -> Result<serde_json::Value, String> {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("unassigned") {
        return Ok(serde_json::Value::String("unassigned".to_string()));
    }
    raw.parse::<i64>()
        .map(|n| serde_json::json!(n))
        .map_err(|_| {
            format!(
                "ASSIGNEE must be a numeric user id or 'unassigned' (got '{}')",
                raw
            )
        })
}

const TASK_FIELDS: &[&str] = &["id", "name", "status", "priority", "assignees", "due_date"];

pub async fn execute(command: TaskCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        TaskCommands::List {
            list,
            status,
            assignee,
            tag,
            include_closed,
            subtasks,
            order_by,
            reverse,
        } => {
            let mut params = Vec::new();
            if include_closed {
                params.push("include_closed=true".to_string());
            }
            if subtasks {
                params.push("subtasks=true".to_string());
            }
            if let Some(statuses) = &status {
                for s in statuses {
                    params.push(format!("statuses[]={}", encode_query_value(s)));
                }
            }
            if let Some(assignees) = &assignee {
                for a in assignees {
                    params.push(format!("assignees[]={}", encode_query_value(a)));
                }
            }
            if let Some(tags) = &tag {
                for t in tags {
                    params.push(format!("tags[]={}", encode_query_value(t)));
                }
            }
            if let Some(ob) = &order_by {
                params.push(format!("order_by={}", encode_query_value(ob)));
            }
            if reverse {
                params.push("reverse=true".to_string());
            }
            // The shared walker owns page/--all/--limit handling and the
            // documented 100-page hard cap (the previous hand-rolled loop
            // here had no cap).
            let base_qs = params.join("&");
            let tasks = crate::commands::pagination::walk_page(cli, &client, "tasks", |page| {
                if base_qs.is_empty() {
                    format!("/v2/list/{}/task?page={}", list, page)
                } else {
                    format!("/v2/list/{}/task?{}&page={}", list, base_qs, page)
                }
            })
            .await?;
            output.print_items(&tasks, TASK_FIELDS, "id");
            Ok(())
        }
        TaskCommands::Search {
            space,
            folder,
            list,
            status,
            assignee,
            tag,
            include_closed,
            subtasks,
        } => {
            let ws_id = resolve_workspace(cli)?;
            let mut params = Vec::new();
            if include_closed {
                params.push("include_closed=true".to_string());
            }
            if subtasks {
                params.push("subtasks=true".to_string());
            }
            if let Some(s) = &space {
                params.push(format!("space_ids[]={}", encode_query_value(s)));
            }
            if let Some(f) = &folder {
                params.push(format!("project_ids[]={}", encode_query_value(f)));
            }
            if let Some(l) = &list {
                params.push(format!("list_ids[]={}", encode_query_value(l)));
            }
            if let Some(statuses) = &status {
                for s in statuses {
                    params.push(format!("statuses[]={}", encode_query_value(s)));
                }
            }
            if let Some(assignees) = &assignee {
                for a in assignees {
                    params.push(format!("assignees[]={}", encode_query_value(a)));
                }
            }
            if let Some(tags) = &tag {
                for t in tags {
                    params.push(format!("tags[]={}", encode_query_value(t)));
                }
            }
            // Shared walker: honors --page/--all/--limit and the 100-page
            // cap. Previously this was a single request that ignored --all,
            // contradicting the documented pagination contract.
            let base_qs = params.join("&");
            let tasks = crate::commands::pagination::walk_page(cli, &client, "tasks", |page| {
                if base_qs.is_empty() {
                    format!("/v2/team/{}/task?page={}", ws_id, page)
                } else {
                    format!("/v2/team/{}/task?{}&page={}", ws_id, base_qs, page)
                }
            })
            .await?;
            output.print_items(&tasks, TASK_FIELDS, "id");
            Ok(())
        }
        TaskCommands::Get {
            id,
            subtasks,
            custom_task_id,
            markdown,
        } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            let mut params = Vec::new();
            if subtasks {
                params.push("include_subtasks=true".to_string());
            }
            if markdown {
                params.push("include_markdown_description=true".to_string());
            }
            if custom_task_id || task.is_custom {
                params.push("custom_task_ids=true".to_string());
                let ws_id = resolve_workspace(cli)?;
                params.push(format!("team_id={}", ws_id));
            }
            let query = if params.is_empty() {
                String::new()
            } else {
                format!("?{}", params.join("&"))
            };
            let resp = client
                .get(&format!("/v2/task/{}{}", task.id, query))
                .await?;
            // In json mode the full raw object (including markdown_description) is
            // printed as-is. For table/csv/json-compact, surface the field by
            // appending it to whatever columns are in effect — including an
            // explicit `--fields` list — so `--markdown` reliably shows it rather
            // than being silently dropped when the user also passes `--fields`.
            if markdown {
                let mut effective = output.clone();
                let mut fields: Vec<String> = effective
                    .fields
                    .take()
                    .unwrap_or_else(|| TASK_FIELDS.iter().map(|s| s.to_string()).collect());
                if !fields.iter().any(|f| f == "markdown_description") {
                    fields.push("markdown_description".to_string());
                }
                effective.fields = Some(fields);
                effective.print_single(&resp, TASK_FIELDS, "id");
            } else {
                output.print_single(&resp, TASK_FIELDS, "id");
            }
            Ok(())
        }
        TaskCommands::Create {
            list,
            name,
            description,
            status,
            priority,
            assignee,
            tag,
            due_date,
            parent,
        } => {
            let mut body = serde_json::json!({ "name": name });
            if let Some(d) = description {
                body["markdown_content"] = serde_json::Value::String(d);
            }
            if let Some(s) = status {
                body["status"] = serde_json::Value::String(s);
            }
            if let Some(p) = priority {
                body["priority"] = serde_json::json!(p);
            }
            if let Some(assignees) = assignee {
                body["assignees"] = assignee_ids(&assignees, "--assignee")?;
            }
            if let Some(tags) = tag {
                body["tags"] = serde_json::json!(tags);
            }
            if let Some(d) = due_date {
                let due = crate::dates::parse_due_date(&d)?;
                body["due_date"] = serde_json::json!(due.ms);
                if due.has_time {
                    body["due_date_time"] = serde_json::Value::Bool(true);
                }
            }
            if let Some(p) = parent {
                body["parent"] = serde_json::Value::String(p);
            }
            let resp = client
                .post(&format!("/v2/list/{}/task", list), &body)
                .await?;
            output.print_single(&resp, TASK_FIELDS, "id");
            Ok(())
        }
        TaskCommands::Update {
            id,
            name,
            status,
            priority,
            add_assignee,
            rem_assignee,
            description,
            time_estimate,
            due_date,
            parent,
        } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            let mut body = serde_json::Map::new();
            if let Some(n) = name {
                body.insert("name".into(), serde_json::Value::String(n));
            }
            if let Some(s) = status {
                body.insert("status".into(), serde_json::Value::String(s));
            }
            if let Some(p) = priority {
                body.insert("priority".into(), serde_json::json!(p));
            }
            if let Some(d) = description {
                body.insert("markdown_content".into(), serde_json::Value::String(d));
            }
            if let Some(te) = time_estimate {
                body.insert("time_estimate".into(), serde_json::json!(te));
            }
            if let Some(d) = due_date {
                crate::dates::parse_due_date(&d)?.apply_to(&mut body);
            }
            if let Some(p) = parent {
                body.insert("parent".into(), serde_json::Value::String(p));
            }
            // Assignee add/remove uses nested object
            // The spec's assignees object requires both add and rem.
            if add_assignee.is_some() || rem_assignee.is_some() {
                let add = assignee_ids(&add_assignee.unwrap_or_default(), "--add-assignee")?;
                let rem = assignee_ids(&rem_assignee.unwrap_or_default(), "--rem-assignee")?;
                body.insert(
                    "assignees".into(),
                    serde_json::json!({ "add": add, "rem": rem }),
                );
            }
            if body.is_empty() {
                return Err(super::no_changes(
                    "task update",
                    "--name, --status, --priority, --description, --time-estimate, \
                     --due-date, --parent, --add-assignee, --rem-assignee",
                ));
            }
            let path = format!(
                "/v2/task/{}{}",
                task.id,
                crate::commands::workspace::custom_task_query(cli, &task)?
            );
            let resp = client.put(&path, &serde_json::Value::Object(body)).await?;
            output.print_single(&resp, TASK_FIELDS, "id");
            Ok(())
        }
        TaskCommands::Delete { id } => {
            let task = git::require_task(cli, id.as_deref(), false)?;
            let path = format!(
                "/v2/task/{}{}",
                task.id,
                crate::commands::workspace::custom_task_query(cli, &task)?
            );
            client.delete(&path).await?;
            output.print_message(&format!("Task {} deleted", task.raw));
            Ok(())
        }
        TaskCommands::AddTag {
            task_or_tag,
            tag_name,
        } => {
            let (task, tag_name) = resolve_task_tag(cli, task_or_tag, tag_name)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            client
                .post(
                    &format!(
                        "/v2/task/{}/tag/{}{}",
                        task.id,
                        encode_path_segment(&tag_name),
                        q
                    ),
                    &serde_json::json!({}),
                )
                .await?;
            output.print_message(&format!("Tag '{}' added to task {}", tag_name, task.raw));
            Ok(())
        }
        TaskCommands::RemoveTag {
            task_or_tag,
            tag_name,
        } => {
            let (task, tag_name) = resolve_task_tag(cli, task_or_tag, tag_name)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            client
                .delete(&format!(
                    "/v2/task/{}/tag/{}{}",
                    task.id,
                    encode_path_segment(&tag_name),
                    q
                ))
                .await?;
            output.print_message(&format!(
                "Tag '{}' removed from task {}",
                tag_name, task.raw
            ));
            Ok(())
        }
        TaskCommands::AddDep {
            id,
            depends_on,
            dependency_of,
        } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            let body = if let Some(other) = depends_on {
                serde_json::json!({ "depends_on": other })
            } else if let Some(other) = dependency_of {
                serde_json::json!({ "dependency_of": other })
            } else {
                return Err(CliError::ClientError {
                    message: "Specify --depends-on or --dependency-of".into(),
                    status: 0,
                });
            };
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            client
                .post(&format!("/v2/task/{}/dependency{}", task.id, q), &body)
                .await?;
            output.print_message(&format!("Dependency added to task {}", task.raw));
            Ok(())
        }
        TaskCommands::RemoveDep {
            id,
            depends_on,
            dependency_of,
        } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            let (direction, other) = if let Some(other) = depends_on {
                ("depends_on", other)
            } else if let Some(other) = dependency_of {
                ("dependency_of", other)
            } else {
                return Err(CliError::ClientError {
                    message: "Specify --depends-on or --dependency-of".into(),
                    status: 0,
                });
            };
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            // Delete Dependency uses query parameters, unlike Add Dependency.
            let separator = if q.is_empty() { "?" } else { "&" };
            client
                .delete(&format!(
                    "/v2/task/{}/dependency{}{}{}={}",
                    task.id,
                    q,
                    separator,
                    direction,
                    encode_query_value(&other)
                ))
                .await?;
            output.print_message(&format!("Dependency removed from task {}", task.raw));
            Ok(())
        }
        TaskCommands::Link { id, target_id } => {
            let path = link_path(cli, &id, &target_id)?;
            client.post(&path, &serde_json::json!({})).await?;
            output.print_message(&format!("Task {} linked to {}", id, target_id));
            Ok(())
        }
        TaskCommands::Unlink { id, target_id } => {
            let path = link_path(cli, &id, &target_id)?;
            client.delete(&path).await?;
            output.print_message(&format!("Task {} unlinked from {}", id, target_id));
            Ok(())
        }
        TaskCommands::Move {
            id,
            list,
            status_map,
            move_custom_fields,
            custom_fields,
        } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            if task.is_custom {
                return Err(CliError::ClientError {
                    message: git::custom_id_unsupported(&task.raw, "task move", "task get"),
                    status: 0,
                });
            }
            let mappings = status_map
                .iter()
                .map(|raw| parse_status_mapping(raw))
                .collect::<Result<Vec<_>, String>>()
                .map_err(|message| CliError::ClientError { message, status: 0 })?;
            let body = move_task_body(
                move_custom_fields,
                custom_fields
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
                mappings,
            );
            let ws_id = resolve_workspace(cli)?;
            client
                .put(
                    &format!(
                        "/v3/workspaces/{}/tasks/{}/home_list/{}",
                        ws_id, task.id, list
                    ),
                    &body,
                )
                .await?;
            output.print_message(&format!("Task {} moved to list {}", task.raw, list));
            Ok(())
        }
        TaskCommands::SetEstimate { id, assignee, time } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            let resp = if let Some(assignee) = assignee {
                // Per-user estimates use an undocumented v3 endpoint with no
                // custom-ID support; the flag-less v2 branch below handles
                // custom IDs via custom_task_query.
                if task.is_custom {
                    return Err(CliError::ClientError {
                        message: git::custom_id_unsupported(
                            &task.raw,
                            "task set-estimate --assignee",
                            "task get",
                        ),
                        status: 0,
                    });
                }
                let ws_id = resolve_workspace(cli)?;
                // Spec body is a bare array of {assignee, time} (#161); the
                // old {time_estimates: [{user_id, time_estimate}]} shape was
                // not recognised.
                let assignee = estimate_assignee(&assignee)
                    .map_err(|message| CliError::ClientError { message, status: 0 })?;
                let body = serde_json::json!([{"assignee": assignee, "time": time}]);
                client
                    .patch(
                        &format!(
                            "/v3/workspaces/{}/tasks/{}/time_estimates_by_user",
                            ws_id, task.id
                        ),
                        &body,
                    )
                    .await?
            } else {
                let body = serde_json::json!({
                    "time_estimate": time
                });
                let path = format!(
                    "/v2/task/{}{}",
                    task.id,
                    crate::commands::workspace::custom_task_query(cli, &task)?
                );
                client.put(&path, &body).await?
            };
            if resp.get("data").is_some_and(|d| d.is_object()) {
                // v3 per-user branch: {data: {total_time_estimate, updated_estimates}}
                let resp = crate::output::unwrap_key(resp, "data");
                output.print_single(
                    &resp,
                    &["total_time_estimate", "updated_estimates"],
                    "total_time_estimate",
                );
            } else {
                output.print_single(&resp, TASK_FIELDS, "id");
            }
            Ok(())
        }
        TaskCommands::ReplaceEstimates {
            id,
            estimates,
            body: raw_body,
            ..
        } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            if task.is_custom {
                return Err(CliError::ClientError {
                    message: git::custom_id_unsupported(
                        &task.raw,
                        "task replace-estimates",
                        "task get",
                    ),
                    status: 0,
                });
            }
            let ws_id = resolve_workspace(cli)?;

            // ClickUp's spec for this endpoint:
            //   PUT /v3/workspaces/{ws}/tasks/{id}/time_estimates_by_user
            //   body: [ { assignee: int|"unassigned", time: ms_int }, ... ]
            // The previous implementation wrapped a single entry in
            // {time_estimates: [{user_id, time_estimate}]} which is neither
            // the right shape nor the right field names. Worse, it accepted
            // only one assignee at a time, so calling "replace" silently
            // erased every other user's estimate. This rebuild accepts an
            // array.
            let body: serde_json::Value = if let Some(raw) = raw_body {
                serde_json::from_str(&raw).map_err(|e| CliError::ClientError {
                    message: format!("Invalid JSON body: {}", e),
                    status: 0,
                })?
            } else {
                if estimates.is_empty() {
                    return Err(CliError::ClientError {
                        message: "Provide at least one --estimate ASSIGNEE:MS or use --body for the raw JSON array.".into(),
                        status: 0,
                    });
                }
                let entries: Result<Vec<serde_json::Value>, CliError> = estimates
                    .into_iter()
                    .map(|raw| {
                        let (assignee_raw, ms_raw) =
                            raw.split_once(':').ok_or_else(|| CliError::ClientError {
                                message: format!("--estimate must be ASSIGNEE:MS (got '{}')", raw),
                                status: 0,
                            })?;
                        let ms =
                            ms_raw
                                .trim()
                                .parse::<i64>()
                                .map_err(|_| CliError::ClientError {
                                    message: format!(
                                        "--estimate MS must be a non-negative integer (got '{}')",
                                        ms_raw
                                    ),
                                    status: 0,
                                })?;
                        let assignee_val = estimate_assignee(assignee_raw).map_err(|message| {
                            CliError::ClientError {
                                message: format!("--estimate {}", message),
                                status: 0,
                            }
                        })?;
                        Ok(serde_json::json!({"assignee": assignee_val, "time": ms}))
                    })
                    .collect();
                serde_json::Value::Array(entries?)
            };

            let resp = client
                .put(
                    &format!(
                        "/v3/workspaces/{}/tasks/{}/time_estimates_by_user",
                        ws_id, task.id
                    ),
                    &body,
                )
                .await?;
            // {data: {total_time_estimate, assignee_estimates}}
            let resp = crate::output::unwrap_key(resp, "data");
            output.print_single(
                &resp,
                &["total_time_estimate", "assignee_estimates"],
                "total_time_estimate",
            );
            Ok(())
        }
        TaskCommands::Merge { target, sources } => {
            let target = git::require_task(cli, Some(&target), false)?;
            let body = merge_body(&target, &sources, "task merge", "task get")
                .map_err(|message| CliError::ClientError { message, status: 0 })?;
            client
                .post(
                    &format!("/v2/task/{}/merge", encode_path_segment(&target.id)),
                    &body,
                )
                .await?;
            output.print_message(&format!(
                "Merged {} task(s) into {}",
                sources.len(),
                target.raw
            ));
            Ok(())
        }
        TaskCommands::TimeList { id } => {
            let task = git::require_task(cli, id.as_deref(), true)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            let resp = client
                .get(&format!(
                    "/v2/task/{}/time{}",
                    encode_path_segment(&task.id),
                    q
                ))
                .await?;
            output.print_items(&flatten_tracked_time(&resp), TRACKED_TIME_FIELDS, "id");
            Ok(())
        }
        TaskCommands::TimeAdd {
            id,
            start,
            end,
            time,
        } => {
            let body = legacy_time_body(start, end, time)
                .map_err(|message| CliError::ClientError { message, status: 0 })?;
            let task = git::require_task(cli, id.as_deref(), true)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            let resp = client
                .post(
                    &format!("/v2/task/{}/time{}", encode_path_segment(&task.id), q),
                    &body,
                )
                .await?;
            output.print_single(&resp, &["id"], "id");
            Ok(())
        }
        TaskCommands::TimeUpdate {
            id,
            interval,
            start,
            end,
            time,
        } => {
            let body = legacy_time_body(start, end, time)
                .map_err(|message| CliError::ClientError { message, status: 0 })?;
            let task = git::require_task(cli, Some(&id), false)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            client
                .put(
                    &format!(
                        "/v2/task/{}/time/{}{}",
                        encode_path_segment(&task.id),
                        encode_path_segment(&interval),
                        q
                    ),
                    &body,
                )
                .await?;
            output.print_message(&format!(
                "Interval {} on task {} updated",
                interval, task.raw
            ));
            Ok(())
        }
        TaskCommands::TimeDelete { id, interval } => {
            let task = git::require_task(cli, Some(&id), false)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            client
                .delete(&format!(
                    "/v2/task/{}/time/{}{}",
                    encode_path_segment(&task.id),
                    encode_path_segment(&interval),
                    q
                ))
                .await?;
            output.print_message(&format!(
                "Interval {} on task {} deleted",
                interval, task.raw
            ));
            Ok(())
        }
        TaskCommands::TimeInStatus { ids } => {
            // Every id (explicit or auto-detected) is normalised: CU- is
            // stripped and custom ids get custom_task_ids/team_id.
            let tasks: Vec<git::ResolvedTask> = if ids.is_empty() {
                vec![git::require_task(cli, None, true)?]
            } else {
                ids.iter().map(|id| git::parse_task_id(id)).collect()
            };
            if tasks.len() == 1 {
                let task = &tasks[0];
                let q = crate::commands::workspace::custom_task_query(cli, task)?;
                let resp = client
                    .get(&format!("/v2/task/{}/time_in_status{}", task.id, q))
                    .await?;
                // Raw response only for `json`; json-compact gets the
                // structured rows below (#170).
                if cli.output == "json" {
                    crate::output::print_json(&resp);
                } else {
                    // ClickUp reports `total_time.by_minute` in minutes (an
                    // earlier version labelled it `ms`, #170).
                    let row = |s: &serde_json::Value, current: bool| {
                        let total = s.get("total_time");
                        serde_json::json!({
                            "status": s.get("status").cloned().unwrap_or(serde_json::Value::Null),
                            "minutes": total
                                .and_then(|t| t.get("by_minute"))
                                .cloned()
                                .unwrap_or(serde_json::Value::Null),
                            "since": total
                                .and_then(|t| t.get("since"))
                                .cloned()
                                .unwrap_or(serde_json::Value::Null),
                            "current": current,
                        })
                    };
                    let mut rows: Vec<serde_json::Value> = Vec::new();
                    if let Some(cur) = resp.get("current_status").filter(|v| v.is_object()) {
                        rows.push(row(cur, true));
                    }
                    if let Some(history) = resp.get("status_history").and_then(|v| v.as_array()) {
                        rows.extend(history.iter().map(|s| row(s, false)));
                    }
                    if output.mode == "table" && !output.quiet && output.fields.is_none() {
                        let minutes =
                            |r: &serde_json::Value| crate::output::flatten_value(r.get("minutes"));
                        let name =
                            |r: &serde_json::Value| crate::output::flatten_value(r.get("status"));
                        for r in &rows {
                            if r["current"] == true {
                                println!("Current: {} ({} min)", name(r), minutes(r));
                            } else {
                                println!("  {} — {} min", name(r), minutes(r));
                            }
                        }
                    } else {
                        output.print_items(
                            &rows,
                            &["status", "minutes", "since", "current"],
                            "status",
                        );
                    }
                }
            } else {
                // Bulk mode. ClickUp's endpoint requires repeated `task_ids=`
                // query params, not a comma-joined list; a comma-joined value
                // is treated as a single unknown ID.
                let custom = tasks.iter().filter(|t| t.is_custom).count();
                if custom != 0 && custom != tasks.len() {
                    return Err(CliError::ClientError {
                        message: "time-in-status cannot mix custom task IDs (e.g. PROJ-42) with regular task IDs in one bulk request — query them separately"
                            .into(),
                        status: 0,
                    });
                }
                let mut query = tasks
                    .iter()
                    .map(|t| format!("task_ids={}", encode_query_value(&t.id)))
                    .collect::<Vec<_>>()
                    .join("&");
                if custom != 0 {
                    let ws_id = resolve_workspace(cli)?;
                    query.push_str(&format!(
                        "&custom_task_ids=true&team_id={}",
                        encode_query_value(&ws_id)
                    ));
                }
                let resp = client
                    .get(&format!("/v2/task/bulk_time_in_status/task_ids?{}", query))
                    .await?;
                // Raw response only for `json`; json-compact gets the
                // structured rows below (#170).
                if cli.output == "json" {
                    crate::output::print_json(&resp);
                } else {
                    // Per-task current status. Text for the table; rows for
                    // json-compact/csv/tsv so they stay machine-readable (#170).
                    let rows: Vec<serde_json::Value> = resp
                        .as_object()
                        .map(|obj| {
                            obj.iter()
                                .map(|(task_id, data)| {
                                    let cur = data.get("current_status");
                                    let total = cur.and_then(|c| c.get("total_time"));
                                    serde_json::json!({
                                        "task_id": task_id,
                                        "status": cur.and_then(|c| c.get("status")).cloned(),
                                        "minutes": total.and_then(|t| t.get("by_minute")).cloned(),
                                        "since": total.and_then(|t| t.get("since")).cloned(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if output.mode == "table" && !output.quiet && output.fields.is_none() {
                        for r in &rows {
                            println!(
                                "{}: {}",
                                crate::output::flatten_value(r.get("task_id")),
                                crate::output::flatten_value(r.get("status"))
                            );
                        }
                    } else {
                        output.print_items(
                            &rows,
                            &["task_id", "status", "minutes", "since"],
                            "task_id",
                        );
                    }
                }
            }
            Ok(())
        }
    }
}

/// Parse user-id flag values as integers, rejecting non-numeric input locally
/// instead of sending a bogus 0 to ClickUp.
fn assignee_ids(raw: &[String], flag: &str) -> Result<serde_json::Value, CliError> {
    raw.iter()
        .map(|a| {
            a.trim()
                .parse::<i64>()
                .map(|n| serde_json::json!(n))
                .map_err(|_| CliError::ClientError {
                    message: format!("{} must be a numeric user id (got '{}')", flag, a),
                    status: 0,
                })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(serde_json::Value::Array)
}

/// Path for POST/DELETE /v2/task/{id}/link/{target}. Explicit ids only (no
/// branch detection): CU- is stripped and custom ids add
/// custom_task_ids=true&team_id=<ws>, matching the MCP tools. ClickUp applies
/// custom_task_ids to both path ids, so a custom/regular mix is rejected.
fn link_path(cli: &Cli, id: &str, target_id: &str) -> Result<String, CliError> {
    link_path_with(id, target_id, || resolve_workspace(cli))
}

/// Shared by the CLI and the MCP `clickup_task_link` / `clickup_task_unlink`
/// tools. `workspace` is only called for custom ids.
pub(crate) fn link_path_with<E: From<CliError>>(
    id: &str,
    target_id: &str,
    workspace: impl FnOnce() -> Result<String, E>,
) -> Result<String, E> {
    let task = git::parse_task_id(id);
    let target = git::parse_task_id(target_id);
    if task.is_custom != target.is_custom {
        return Err(CliError::ClientError {
            message: format!(
                "cannot mix a custom task ID with a regular one ('{}' and '{}'): \
                 custom_task_ids applies to both — pass two regular ids or two custom ids",
                task.raw, target.raw
            ),
            status: 0,
        }
        .into());
    }
    let q = if task.is_custom {
        let ws_id = workspace()?;
        format!(
            "?custom_task_ids=true&team_id={}",
            crate::client::encode_query_value(&ws_id)
        )
    } else {
        String::new()
    };
    Ok(format!(
        "/v2/task/{}/link/{}{}",
        crate::client::encode_path_segment(&task.id),
        crate::client::encode_path_segment(&target.id),
        q
    ))
}

/// Disambiguate `add-tag` / `remove-tag` positionals:
/// - Two args: `<task_id> <tag_name>` — explicit ID, parsed through `parse_task_id`.
/// - One arg: `<tag_name>` — task auto-detected from branch.
fn resolve_task_tag(
    cli: &Cli,
    task_or_tag: String,
    tag_name: Option<String>,
) -> Result<(git::ResolvedTask, String), CliError> {
    match tag_name {
        Some(tag) => Ok((git::parse_task_id(&task_or_tag), tag)),
        None => {
            let task = git::require_task(cli, None, true)?;
            Ok((task, task_or_tag))
        }
    }
}
