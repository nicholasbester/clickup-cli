use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::error::CliError;
use crate::git;
use crate::markdown_ops::LinkPreview;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum CommentCommands {
    /// List comments on a task, list, or view
    List {
        /// Task ID
        #[arg(long, conflicts_with_all = ["list", "view"])]
        task: Option<String>,
        /// List ID
        #[arg(long, conflicts_with_all = ["task", "view"])]
        list: Option<String>,
        /// View ID
        #[arg(long, conflicts_with_all = ["task", "list"])]
        view: Option<String>,
        /// Boundary timestamp in Unix ms for continuing a listing.
        /// Pair with --start-id.
        #[arg(long, requires = "start_id")]
        start: Option<i64>,
        /// Boundary comment id for continuing a listing. Pair with --start.
        #[arg(long = "start-id", requires = "start")]
        start_id: Option<String>,
    },
    /// Create a comment on a task, list, or view
    Create {
        /// Task ID
        #[arg(long, conflicts_with_all = ["list", "view"])]
        task: Option<String>,
        /// List ID
        #[arg(long, conflicts_with_all = ["task", "view"])]
        list: Option<String>,
        /// View ID
        #[arg(long, conflicts_with_all = ["task", "list"])]
        view: Option<String>,
        /// Comment text (use @path to read from a file, @- for stdin, @@ for a literal leading @). `@Display Name` / `<@user_id>` resolve to real ClickUp mentions (tag ops). Markdown is literal unless --markdown is set.
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        text: String,
        /// Assignee user ID (task and list comments; view comments have no assignee)
        #[arg(long, conflicts_with = "view")]
        assignee: Option<i64>,
        /// Also notify the comment's creator (watchers and assignees are always notified)
        #[arg(long)]
        notify_all: bool,
        /// Parse --text as markdown and submit ClickUp rich formatting
        /// (bold/italic/code/links, lists, code blocks; headings render
        /// bold, blockquotes indent, tables/strikethrough degrade to text)
        #[arg(long)]
        markdown: bool,
        /// Turn bare HTTP(S) URLs into inline link mentions or preview cards.
        /// Works with or without --markdown; Markdown links and code stay unchanged.
        #[arg(long, value_enum)]
        link_preview: Option<LinkPreview>,
    },
    /// Update a comment
    Update {
        /// Comment ID
        id: String,
        /// New comment text (use @path to read from a file, @- for stdin, @@ for a literal leading @). `@Display Name` / `<@user_id>` resolve to real ClickUp mentions (tag ops); the whole body is replaced, so restate every mention to keep. Markdown is literal unless --markdown is set.
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        text: String,
        /// Mark as resolved (`--resolved` or `--resolved=true`) or reopen it
        /// (`--resolved=false`). Omit to leave the resolved state unchanged.
        #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
        resolved: Option<bool>,
        /// Assignee user ID
        #[arg(long)]
        assignee: Option<i64>,
        /// Parse --text as markdown and submit ClickUp rich formatting
        /// (bold/italic/code/links, lists, code blocks; headings render
        /// bold, blockquotes indent, tables/strikethrough degrade to text)
        #[arg(long)]
        markdown: bool,
        /// Turn bare HTTP(S) URLs into inline link mentions or preview cards.
        /// Works with or without --markdown; Markdown links and code stay unchanged.
        #[arg(long, value_enum)]
        link_preview: Option<LinkPreview>,
    },
    /// Delete a comment
    Delete {
        /// Comment ID
        id: String,
    },
    /// List threaded replies on a comment
    Replies {
        /// Comment ID
        id: String,
        /// Boundary timestamp in Unix ms for continuing a listing.
        /// Pair with --start-id.
        #[arg(long, requires = "start_id")]
        start: Option<i64>,
        /// Boundary comment id for continuing a listing. Pair with --start.
        #[arg(long = "start-id", requires = "start")]
        start_id: Option<String>,
    },
    /// Reply to a comment
    Reply {
        /// Comment ID
        id: String,
        /// Reply text (use @path to read from a file, @- for stdin, @@ for a literal leading @). `@Display Name` / `<@user_id>` resolve to real ClickUp mentions (tag ops). Markdown is literal unless --markdown is set.
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        text: String,
        /// Assignee user ID
        #[arg(long)]
        assignee: Option<i64>,
        /// Also notify the reply's creator (watchers and assignees are always notified)
        #[arg(long)]
        notify_all: bool,
        /// Parse --text as markdown and submit ClickUp rich formatting
        /// (bold/italic/code/links, lists, code blocks; headings render
        /// bold, blockquotes indent, tables/strikethrough degrade to text)
        #[arg(long)]
        markdown: bool,
        /// Turn bare HTTP(S) URLs into inline link mentions or preview cards.
        /// Works with or without --markdown; Markdown links and code stay unchanged.
        #[arg(long, value_enum)]
        link_preview: Option<LinkPreview>,
    },
    /// List the workspace's subtype IDs for a comment type (e.g. the post
    /// subtypes Announcement/Discussion/Idea/Update used by chat posts)
    Subtypes {
        /// Comment type
        #[arg(long = "type", default_value = "post", value_parser = COMMENT_SUBTYPE_TYPES)]
        comment_type: String,
    },
}

/// `comment_type` path enum of GET .../comments/types/{comment_type}/subtypes.
pub(crate) const COMMENT_SUBTYPE_TYPES: [&str; 4] = ["post", "ai", "syncup", "ai_via_brain"];

/// The spec leaves the subtypes response schema open, so accept a bare
/// array or an array under `data`/`subtypes`, else the whole object.
pub(crate) fn subtype_items(resp: serde_json::Value) -> Vec<serde_json::Value> {
    if let serde_json::Value::Array(items) = resp {
        return items;
    }
    for key in ["data", "subtypes"] {
        if let Some(items) = resp.get(key).and_then(|v| v.as_array()) {
            return items.clone();
        }
    }
    vec![resp]
}

const COMMENT_FIELDS: &[&str] = &["id", "user", "date", "comment_text"];

/// Load workspace members for @mention resolution.
async fn mention_users(
    client: &ClickUpClient,
    workspace_id: Option<&str>,
) -> Result<Vec<crate::markdown_ops::MentionUser>, CliError> {
    let resp = client.get("/v2/team").await?;
    Ok(crate::markdown_ops::users_from_teams(&resp, workspace_id))
}

/// Build a comment body and resolve its @mentions against the workspace
/// roster. Returns the body plus a warning when the roster lookup failed:
/// the comment still posts, but `@Name` stays plain text and notifies
/// nobody, so callers must surface the warning (#177).
pub(crate) async fn comment_body_enriched(
    client: &ClickUpClient,
    workspace_id: Option<&str>,
    markdown: bool,
    text: &str,
    link_preview: Option<crate::markdown_ops::LinkPreview>,
) -> (serde_json::Value, Option<String>) {
    let mut body = crate::markdown_ops::comment_body(markdown, text, link_preview);
    let mut warning = None;
    if text.contains('@') {
        match mention_users(client, workspace_id).await {
            Ok(users) => body = crate::markdown_ops::apply_mentions_to_body(body, &users),
            // Only warn when there is a text mention the lookup would have
            // resolved: not for email addresses, nor when the only mentions
            // are `[@Name](user:id)` links, which need no lookup.
            Err(e) if crate::markdown_ops::has_text_mention_candidate(&body) => {
                let mut err = e.to_string();
                if err.chars().count() > 200 {
                    err = format!("{}…", err.chars().take(200).collect::<String>());
                }
                warning = Some(format!(
                    "could not load workspace members ({err}); @Name, @id and <@id> text \
                     mentions were not resolved and will notify nobody \
                     ([@Name](user:id) links are unaffected)"
                ))
            }
            Err(_) => {}
        }
    }
    (body, warning)
}

/// CLI wrapper of [`comment_body_enriched`] that prints the lookup warning
/// on stderr.
async fn cli_comment_body(
    client: &ClickUpClient,
    workspace_id: Option<&str>,
    markdown: bool,
    text: &str,
    link_preview: Option<crate::markdown_ops::LinkPreview>,
) -> serde_json::Value {
    let (body, warning) =
        comment_body_enriched(client, workspace_id, markdown, text, link_preview).await;
    if let Some(w) = warning {
        crate::output::warning(
            "mention_lookup_failed",
            &format!("Warning: {w}"),
            serde_json::Value::Null,
        );
    }
    body
}

pub async fn execute(command: CommentCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        CommentCommands::List {
            task,
            list,
            view,
            start,
            start_id,
        } => {
            let base = if let Some(id) = list {
                format!("/v2/list/{}/comment", id)
            } else if let Some(id) = view {
                format!("/v2/view/{}/comment", id)
            } else if let Some(resolved) = git::resolve_task(cli, task.as_deref(), true)? {
                let q = crate::commands::workspace::custom_task_query(cli, &resolved)?;
                format!("/v2/task/{}/comment{}", resolved.id, q)
            } else {
                return Err(CliError::ClientError {
                    message: "One of --task, --list, or --view is required".to_string(),
                    status: 0,
                });
            };
            // The base may already carry the custom-task-id query pair.
            let boundary_sep = if base.contains('?') { '&' } else { '?' };
            let comments = crate::commands::pagination::walk_start_id(
                cli,
                &client,
                start,
                start_id,
                "comments",
                |start, start_id| match (start, start_id) {
                    (Some(s), Some(sid)) => {
                        format!("{}{}start={}&start_id={}", base, boundary_sep, s, sid)
                    }
                    _ => base.clone(),
                },
            )
            .await?;
            // Shorten the text only for the human table; json, json-compact,
            // csv and tsv carry the full comment (#170).
            let truncate = output.mode == "table";
            let truncated: Vec<serde_json::Value> = comments
                .into_iter()
                .map(|mut c| {
                    if !truncate {
                        return c;
                    }
                    if let Some(text) = c.get("comment_text").and_then(|v| v.as_str()) {
                        // Truncate by chars (not bytes) so the 60-byte boundary
                        // can't land inside a multibyte UTF-8 codepoint.
                        let truncated = if text.chars().count() > 60 {
                            let head: String = text.chars().take(60).collect();
                            format!("{}…", head)
                        } else {
                            text.to_string()
                        };
                        c["comment_text"] = serde_json::Value::String(truncated);
                    }
                    c
                })
                .collect();
            output.print_items(&truncated, COMMENT_FIELDS, "id");
            Ok(())
        }
        CommentCommands::Create {
            task,
            list,
            view,
            text,
            assignee,
            notify_all,
            markdown,
            link_preview,
        } => {
            let ws = crate::commands::workspace::resolve_workspace(cli).ok();
            // notify_all is required on all three endpoints; list and task
            // comments also take an assignee. --list/--view used to drop
            // both flags silently (#161).
            let resp = if let Some(id) = list {
                let mut body =
                    cli_comment_body(&client, ws.as_deref(), markdown, &text, link_preview).await;
                body["notify_all"] = serde_json::json!(notify_all);
                if let Some(a) = assignee {
                    body["assignee"] = serde_json::json!(a);
                }
                client
                    .post(&format!("/v2/list/{}/comment", id), &body)
                    .await?
            } else if let Some(id) = view {
                let mut body =
                    cli_comment_body(&client, ws.as_deref(), markdown, &text, link_preview).await;
                body["notify_all"] = serde_json::json!(notify_all);
                client
                    .post(&format!("/v2/view/{}/comment", id), &body)
                    .await?
            } else if let Some(resolved) = git::resolve_task(cli, task.as_deref(), true)? {
                let mut body =
                    cli_comment_body(&client, ws.as_deref(), markdown, &text, link_preview).await;
                body["notify_all"] = serde_json::json!(notify_all);
                if let Some(a) = assignee {
                    body["assignee"] = serde_json::json!(a);
                }
                let q = crate::commands::workspace::custom_task_query(cli, &resolved)?;
                client
                    .post(&format!("/v2/task/{}/comment{}", resolved.id, q), &body)
                    .await?
            } else {
                return Err(CliError::ClientError {
                    message: "One of --task, --list, or --view is required".to_string(),
                    status: 0,
                });
            };
            output.print_single(&resp, COMMENT_FIELDS, "id");
            Ok(())
        }
        CommentCommands::Update {
            id,
            text,
            resolved,
            assignee,
            markdown,
            link_preview,
        } => {
            // Same @mention resolution as create/reply. The body is replaced
            // whole, so mentions that should stay must be restated.
            let ws = crate::commands::workspace::resolve_workspace(cli).ok();
            let mut body =
                cli_comment_body(&client, ws.as_deref(), markdown, &text, link_preview).await;
            if let Some(r) = resolved {
                body["resolved"] = serde_json::Value::Bool(r);
            }
            if let Some(a) = assignee {
                body["assignee"] = serde_json::json!(a);
            }
            let resp = client.put(&format!("/v2/comment/{}", id), &body).await?;
            output.print_single(&resp, COMMENT_FIELDS, "id");
            Ok(())
        }
        CommentCommands::Subtypes { comment_type } => {
            let ws = crate::commands::workspace::resolve_workspace(cli)?;
            let resp = client
                .get(&format!(
                    "/v3/workspaces/{}/comments/types/{}/subtypes",
                    ws,
                    crate::client::encode_path_segment(&comment_type)
                ))
                .await?;
            output.print_items(&subtype_items(resp), &["id", "name"], "id");
            Ok(())
        }
        CommentCommands::Delete { id } => {
            client.delete(&format!("/v2/comment/{}", id)).await?;
            output.print_message(&format!("Comment {} deleted", id));
            Ok(())
        }
        CommentCommands::Replies {
            id,
            start,
            start_id,
        } => {
            let comments = crate::commands::pagination::walk_start_id(
                cli,
                &client,
                start,
                start_id,
                "comments",
                |start, start_id| match (start, start_id) {
                    (Some(s), Some(sid)) => {
                        format!("/v2/comment/{}/reply?start={}&start_id={}", id, s, sid)
                    }
                    _ => format!("/v2/comment/{}/reply", id),
                },
            )
            .await?;
            output.print_items(&comments, COMMENT_FIELDS, "id");
            Ok(())
        }
        CommentCommands::Reply {
            id,
            text,
            assignee,
            notify_all,
            markdown,
            link_preview,
        } => {
            let ws = crate::commands::workspace::resolve_workspace(cli).ok();
            let mut body =
                cli_comment_body(&client, ws.as_deref(), markdown, &text, link_preview).await;
            if let Some(a) = assignee {
                body["assignee"] = serde_json::json!(a);
            }
            // notify_all is a required field of Create Threaded Comment (#161).
            body["notify_all"] = serde_json::json!(notify_all);
            let resp = client
                .post(&format!("/v2/comment/{}/reply", id), &body)
                .await?;
            output.print_single(&resp, COMMENT_FIELDS, "id");
            Ok(())
        }
    }
}
