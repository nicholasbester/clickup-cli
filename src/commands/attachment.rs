use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::error::CliError;
use crate::git;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum AttachmentCommands {
    /// Upload a file attachment to a task
    Upload {
        /// Path to the file to upload
        file: std::path::PathBuf,
        /// Task ID (auto-detected from git branch if omitted)
        #[arg(long)]
        task: Option<String>,
    },
    /// List attachments on a task (extracted from the Get Task response)
    List {
        /// Task ID (auto-detected from git branch if omitted)
        #[arg(long)]
        task: Option<String>,
    },
    /// List attachments of a task or File custom field via the v3 endpoint
    /// (cursor-paginated: honours --cursor/--all/--limit)
    #[command(name = "entity-list")]
    EntityList {
        /// Task ID (auto-detected from git branch if neither flag is given)
        #[arg(long, conflicts_with = "custom_field")]
        task: Option<String>,
        /// File-type custom field ID
        #[arg(long)]
        custom_field: Option<String>,
    },
    /// Upload a file to a task or File custom field via the v3 endpoint
    #[command(name = "entity-upload")]
    EntityUpload {
        /// Path to the file to upload
        file: std::path::PathBuf,
        /// Task ID (auto-detected from git branch if neither flag is given)
        #[arg(long, conflicts_with = "custom_field")]
        task: Option<String>,
        /// File-type custom field ID
        #[arg(long)]
        custom_field: Option<String>,
        /// Override the stored file name
        #[arg(long)]
        filename: Option<String>,
    },
}

/// `{entity_type}` path segment of the v3 attachment endpoints. ClickUp's
/// spec enum lists `attachments` for tasks, but the live API 404s on it and
/// answers on `tasks` (verified in #161), so tasks use `tasks`; File
/// custom fields use `custom_fields` as documented.
pub(crate) const V3_TASK_ENTITY: &str = "tasks";
pub(crate) const V3_CUSTOM_FIELD_ENTITY: &str = "custom_fields";

pub(crate) fn v3_attachments_path(ws: &str, entity_type: &str, entity_id: &str) -> String {
    format!(
        "/v3/workspaces/{}/{}/{}/attachments",
        ws,
        entity_type,
        crate::client::encode_path_segment(entity_id)
    )
}

const V3_ATTACHMENT_FIELDS: &[&str] = &["id", "title", "extension", "size", "url"];

/// Resolve the v3 entity (type, id) from --task / --custom-field, rejecting
/// custom task IDs (the v3 path has no custom-ID support).
fn v3_entity(
    cli: &Cli,
    task: Option<&str>,
    custom_field: Option<String>,
    operation: &str,
) -> Result<(&'static str, String), CliError> {
    if let Some(field) = custom_field {
        return Ok((V3_CUSTOM_FIELD_ENTITY, field));
    }
    let task = git::require_task(cli, task, true)?;
    if task.is_custom {
        return Err(CliError::ClientError {
            message: git::custom_id_unsupported(&task.raw, operation, "task get"),
            status: 0,
        });
    }
    Ok((V3_TASK_ENTITY, task.id))
}

const ATTACHMENT_FIELDS: &[&str] = &["id", "title", "url", "date"];

pub async fn execute(command: AttachmentCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::new(&token, cli.timeout)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        AttachmentCommands::Upload { task, file } => {
            let task = git::require_task(cli, task.as_deref(), true)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            let resp = client
                .upload_file(&format!("/v2/task/{}/attachment{}", task.id, q), &file)
                .await?;
            output.print_single(&resp, ATTACHMENT_FIELDS, "id");
            Ok(())
        }
        AttachmentCommands::List { task } => {
            // ClickUp has no dedicated list-attachments endpoint. The `attachments`
            // array is returned inline by GET /v2/task/{id}, per the API docs.
            let task = git::require_task(cli, task.as_deref(), true)?;
            let q = crate::commands::workspace::custom_task_query(cli, &task)?;
            let resp = client.get(&format!("/v2/task/{}{}", task.id, q)).await?;
            let attachments = resp
                .get("attachments")
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&attachments, ATTACHMENT_FIELDS, "id");
            Ok(())
        }
        AttachmentCommands::EntityList { task, custom_field } => {
            let (entity_type, entity_id) =
                v3_entity(cli, task.as_deref(), custom_field, "attachment entity-list")?;
            let ws = crate::commands::workspace::resolve_workspace(cli)?;
            let base = v3_attachments_path(&ws, entity_type, &entity_id);
            let items =
                crate::commands::pagination::walk_cursor(cli, &client, &["data"], |cursor| {
                    match cursor {
                        Some(c) => format!("{}?cursor={}", base, c),
                        None => base.clone(),
                    }
                })
                .await?;
            output.print_items(&items, V3_ATTACHMENT_FIELDS, "id");
            Ok(())
        }
        AttachmentCommands::EntityUpload {
            file,
            task,
            custom_field,
            filename,
        } => {
            let (entity_type, entity_id) = v3_entity(
                cli,
                task.as_deref(),
                custom_field,
                "attachment entity-upload",
            )?;
            let ws = crate::commands::workspace::resolve_workspace(cli)?;
            let fields: Vec<(&str, String)> =
                filename.into_iter().map(|f| ("filename", f)).collect();
            let resp = client
                .upload_file_with_fields(
                    &v3_attachments_path(&ws, entity_type, &entity_id),
                    &file,
                    &fields,
                )
                .await?;
            let resp = crate::output::unwrap_key(resp, "data");
            output.print_single(&resp, V3_ATTACHMENT_FIELDS, "id");
            Ok(())
        }
    }
}
