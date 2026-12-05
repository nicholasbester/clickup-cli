use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum GoalCommands {
    /// List goals in workspace
    List {
        /// Include completed goals
        #[arg(long)]
        include_completed: bool,
    },
    /// Get a goal by ID
    Get {
        /// Goal ID
        id: String,
    },
    /// Create a goal
    Create {
        /// Goal name
        #[arg(long)]
        name: String,
        /// Due date: YYYY-MM-DD (local day), YYYY-MM-DDTHH:MM[:SS][Z|±HH:MM], or Unix ms
        #[arg(long)]
        due_date: String,
        /// Description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        description: Option<String>,
        /// Color hex (default #32a852)
        #[arg(long)]
        color: Option<String>,
        /// Owner user ID (repeatable)
        #[arg(long)]
        owner: Vec<i64>,
    },
    /// Update a goal
    Update {
        /// Goal ID
        id: String,
        /// New name
        #[arg(long)]
        name: Option<String>,
        /// New due date: YYYY-MM-DD (local day), YYYY-MM-DDTHH:MM[:SS][Z|±HH:MM], or Unix ms
        #[arg(long)]
        due_date: Option<String>,
        /// New description (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        description: Option<String>,
        /// New color hex
        #[arg(long)]
        color: Option<String>,
        /// Add owner by user ID (repeatable)
        #[arg(long)]
        add_owner: Vec<i64>,
        /// Remove owner by user ID (repeatable)
        #[arg(long)]
        rem_owner: Vec<i64>,
    },
    /// Delete a goal
    Delete {
        /// Goal ID
        id: String,
    },
    /// Add a key result to a goal
    AddKr {
        /// Goal ID
        goal_id: String,
        /// Key result name
        #[arg(long)]
        name: String,
        /// Type: number, currency, boolean, percentage, automatic
        #[arg(long = "type", value_name = "TYPE", alias = "kr-type")]
        kr_type: String,
        /// Starting step value
        #[arg(long)]
        steps_start: i64,
        /// Target step value
        #[arg(long)]
        steps_end: i64,
        /// Unit label (e.g. "tasks")
        #[arg(long)]
        unit: Option<String>,
        /// Owner user ID (repeatable)
        #[arg(long)]
        owner: Vec<i64>,
        /// Task ID linked to this key result (repeatable; for type automatic)
        #[arg(long = "task-id")]
        task_id: Vec<String>,
        /// List ID linked to this key result (repeatable; for type automatic)
        #[arg(long = "list-id")]
        list_id: Vec<String>,
    },
    /// Update a key result
    UpdateKr {
        /// Key result ID
        kr_id: String,
        /// Current step value
        #[arg(long)]
        steps_current: i64,
        /// Note
        #[arg(long)]
        note: Option<String>,
    },
    /// Delete a key result
    DeleteKr {
        /// Key result ID
        kr_id: String,
    },
}

/// Colour sent on goal create when none is given (the spec requires one).
pub(crate) const DEFAULT_GOAL_COLOR: &str = "#32a852";

const GOAL_FIELDS: &[&str] = &["id", "name", "percent_completed", "due_date"];

/// Build a complete Update Goal body. ClickUp's spec requires name,
/// due_date, description, color, add_owners and rem_owners, so the goal is
/// fetched and its current values sent back under `changes` (#176), the
/// same way `space update` keeps unchanged settings. The read must return
/// the goal's name, or nothing is sent.
pub(crate) async fn full_goal_update_body(
    client: &ClickUpClient,
    goal_id: &str,
    changes: serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Value, CliError> {
    let resp = client.get(&format!("/v2/goal/{}", goal_id)).await?;
    let current = resp.get("goal").cloned().unwrap_or(resp);
    let name = current
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CliError::ClientError {
            message: format!(
                "could not read the current settings of goal {}; refusing to send a partial update",
                goal_id
            ),
            status: 0,
        })?;
    let mut body = serde_json::Map::new();
    body.insert("name".into(), serde_json::json!(name));
    // GET returns due_date as a string of Unix ms; the PUT wants an integer.
    let due = current.get("due_date").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
    });
    if let Some(d) = due {
        body.insert("due_date".into(), serde_json::json!(d));
    }
    body.insert(
        "description".into(),
        serde_json::json!(current
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()),
    );
    if let Some(c) = current.get("color").and_then(|v| v.as_str()) {
        body.insert("color".into(), serde_json::json!(c));
    }
    body.insert("add_owners".into(), serde_json::json!([]));
    body.insert("rem_owners".into(), serde_json::json!([]));
    body.extend(changes);
    Ok(serde_json::Value::Object(body))
}

pub async fn execute(command: GoalCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        GoalCommands::List { include_completed } => {
            let ws_id = resolve_workspace(cli)?;
            let resp = client
                .get(&format!(
                    "/v2/team/{}/goal?include_completed={}",
                    ws_id, include_completed
                ))
                .await?;
            let goals = resp
                .get("goals")
                .and_then(|g| g.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&goals, GOAL_FIELDS, "id");
            Ok(())
        }
        GoalCommands::Get { id } => {
            let resp = client.get(&format!("/v2/goal/{}", id)).await?;
            let goal = resp.get("goal").cloned().unwrap_or(resp);
            output.print_single(&goal, GOAL_FIELDS, "id");
            Ok(())
        }
        GoalCommands::Create {
            name,
            due_date,
            description,
            color,
            owner,
        } => {
            let ws_id = resolve_workspace(cli)?;
            // CreateGoalrequest requires every one of these fields (#161):
            // due_date is Unix ms (integer) and owners are integer user ids.
            let due = crate::dates::parse_due_date(&due_date)?;
            let body = serde_json::json!({
                "name": name,
                "due_date": due.ms,
                "description": description.unwrap_or_default(),
                "multiple_owners": owner.len() > 1,
                "owners": owner,
                "color": color.unwrap_or_else(|| DEFAULT_GOAL_COLOR.to_string()),
            });
            let resp = client
                .post(&format!("/v2/team/{}/goal", ws_id), &body)
                .await?;
            let goal = resp.get("goal").cloned().unwrap_or(resp);
            output.print_single(&goal, GOAL_FIELDS, "id");
            Ok(())
        }
        GoalCommands::Update {
            id,
            name,
            due_date,
            description,
            color,
            add_owner,
            rem_owner,
        } => {
            let mut body = serde_json::Map::new();
            if let Some(n) = name {
                body.insert("name".into(), serde_json::Value::String(n));
            }
            if let Some(d) = due_date {
                let due = crate::dates::parse_due_date(&d)?;
                body.insert("due_date".into(), serde_json::json!(due.ms));
            }
            if let Some(d) = description {
                body.insert("description".into(), serde_json::Value::String(d));
            }
            if let Some(c) = color {
                body.insert("color".into(), serde_json::Value::String(c));
            }
            if !add_owner.is_empty() {
                body.insert("add_owners".into(), serde_json::json!(add_owner));
            }
            if !rem_owner.is_empty() {
                body.insert("rem_owners".into(), serde_json::json!(rem_owner));
            }
            if body.is_empty() {
                return Err(super::no_changes(
                    "goal update",
                    "--name, --due-date, --description, --color, --add-owner, --rem-owner",
                ));
            }
            let body = full_goal_update_body(&client, &id, body).await?;
            let resp = client.put(&format!("/v2/goal/{}", id), &body).await?;
            let goal = resp.get("goal").cloned().unwrap_or(resp);
            output.print_single(&goal, GOAL_FIELDS, "id");
            Ok(())
        }
        GoalCommands::Delete { id } => {
            client.delete(&format!("/v2/goal/{}", id)).await?;
            output.print_message(&format!("Goal {} deleted", id));
            Ok(())
        }
        GoalCommands::AddKr {
            goal_id,
            name,
            kr_type,
            steps_start,
            steps_end,
            unit,
            owner,
            task_id,
            list_id,
        } => {
            // CreateKeyResultrequest requires owners, unit, task_ids and
            // list_ids alongside the step values (#161).
            let body = serde_json::json!({
                "name": name,
                "owners": owner,
                "type": kr_type,
                "steps_start": steps_start,
                "steps_end": steps_end,
                "unit": unit.unwrap_or_default(),
                "task_ids": task_id,
                "list_ids": list_id,
            });
            let resp = client
                .post(&format!("/v2/goal/{}/key_result", goal_id), &body)
                .await?;
            let kr = resp.get("key_result").cloned().unwrap_or(resp);
            output.print_single(
                &kr,
                &["id", "name", "type", "steps_start", "steps_end"],
                "id",
            );
            Ok(())
        }
        GoalCommands::UpdateKr {
            kr_id,
            steps_current,
            note,
        } => {
            // EditKeyResultrequest requires both steps_current and note.
            let body = serde_json::json!({
                "steps_current": steps_current,
                "note": note.unwrap_or_default(),
            });
            let resp = client
                .put(&format!("/v2/key_result/{}", kr_id), &body)
                .await?;
            let kr = resp.get("key_result").cloned().unwrap_or(resp);
            output.print_single(&kr, &["id", "name", "steps_current", "steps_end"], "id");
            Ok(())
        }
        GoalCommands::DeleteKr { kr_id } => {
            client.delete(&format!("/v2/key_result/{}", kr_id)).await?;
            output.print_message(&format!("Key result {} deleted", kr_id));
            Ok(())
        }
    }
}
