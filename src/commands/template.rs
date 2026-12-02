use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum TemplateCommands {
    /// List templates for the workspace (task templates by default).
    /// Task templates honour global --all/--page/--limit; list and folder
    /// templates come back in one unpaginated response (--limit still caps).
    List {
        /// Template kind: task (default), list or folder
        #[arg(long = "type", default_value = "task", value_parser = ["task", "list", "folder"])]
        kind: String,
    },
    /// Apply a task template to a list
    #[command(name = "apply-task")]
    ApplyTask {
        /// Template ID
        template_id: String,
        /// List ID to create the task in
        #[arg(long)]
        list: String,
        /// Task name
        #[arg(long)]
        name: String,
    },
    /// Apply a list template to a folder or space
    #[command(name = "apply-list")]
    ApplyList {
        /// Template ID
        template_id: String,
        /// Folder ID (mutually exclusive with --space)
        #[arg(long, conflicts_with = "space")]
        folder: Option<String>,
        /// Space ID (mutually exclusive with --folder)
        #[arg(long)]
        space: Option<String>,
        /// List name
        #[arg(long)]
        name: String,
    },
    /// Apply a folder template to a space
    #[command(name = "apply-folder")]
    ApplyFolder {
        /// Template ID
        template_id: String,
        /// Space ID
        #[arg(long)]
        space: String,
        /// Folder name
        #[arg(long)]
        name: String,
    },
}

const TEMPLATE_FIELDS: &[&str] = &["id", "name"];

/// Path segment under /v2/team/{id}/ for the unpaginated list/folder
/// template endpoints; `None` means the paginated task-template endpoint.
pub(crate) fn template_list_endpoint(kind: &str) -> Option<&'static str> {
    match kind {
        "list" => Some("list_template"),
        "folder" => Some("folder_template"),
        _ => None,
    }
}

pub async fn execute(command: TemplateCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::new(&token, cli.timeout)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        TemplateCommands::List { kind } => {
            let ws_id = resolve_workspace(cli)?;
            let templates = match template_list_endpoint(&kind) {
                None => {
                    crate::commands::pagination::walk_page(cli, &client, "templates", |p| {
                        format!("/v2/team/{}/taskTemplate?page={}", ws_id, p)
                    })
                    .await?
                }
                Some(endpoint) => {
                    if cli.page.is_some() {
                        return Err(CliError::ClientError {
                            message: format!(
                                "--page does not apply to {} templates: ClickUp returns them in one unpaginated response",
                                kind
                            ),
                            status: 0,
                        });
                    }
                    let resp = client
                        .get(&format!("/v2/team/{}/{}", ws_id, endpoint))
                        .await?;
                    let mut items = resp
                        .get("templates")
                        .and_then(|t| t.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if let Some(limit) = cli.limit {
                        items.truncate(limit);
                    }
                    items
                }
            };
            output.print_items(&templates, TEMPLATE_FIELDS, "id");
            Ok(())
        }
        TemplateCommands::ApplyTask {
            template_id,
            list,
            name,
        } => {
            let body = serde_json::json!({ "name": name });
            let resp = client
                .post(
                    &format!("/v2/list/{}/taskTemplate/{}", list, template_id),
                    &body,
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&resp).unwrap());
            Ok(())
        }
        TemplateCommands::ApplyList {
            template_id,
            folder,
            space,
            name,
        } => {
            let body = serde_json::json!({ "name": name });
            let path = if let Some(f) = folder {
                format!("/v2/folder/{}/list_template/{}", f, template_id)
            } else if let Some(s) = space {
                format!("/v2/space/{}/list_template/{}", s, template_id)
            } else {
                return Err(CliError::ClientError {
                    message: "Specify --folder or --space".into(),
                    status: 0,
                });
            };
            let resp = client.post(&path, &body).await?;
            println!("{}", serde_json::to_string_pretty(&resp).unwrap());
            Ok(())
        }
        TemplateCommands::ApplyFolder {
            template_id,
            space,
            name,
        } => {
            let body = serde_json::json!({ "name": name });
            let resp = client
                .post(
                    &format!("/v2/space/{}/folder_template/{}", space, template_id),
                    &body,
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&resp).unwrap());
            Ok(())
        }
    }
}
