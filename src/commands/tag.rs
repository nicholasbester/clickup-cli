use crate::client::{encode_path_segment, ClickUpClient};
use crate::commands::auth::resolve_token;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum TagCommands {
    /// List tags in a space
    List {
        /// Space ID
        #[arg(long)]
        space: String,
    },
    /// Create a tag in a space
    Create {
        /// Space ID
        #[arg(long)]
        space: String,
        /// Tag name
        #[arg(long)]
        name: String,
        /// Foreground color (hex)
        #[arg(long)]
        fg_color: Option<String>,
        /// Background color (hex)
        #[arg(long)]
        bg_color: Option<String>,
    },
    /// Update a tag in a space
    Update {
        /// Space ID
        #[arg(long)]
        space: String,
        /// Tag name (current)
        #[arg(long)]
        tag: String,
        /// New tag name
        #[arg(long)]
        name: Option<String>,
        /// New foreground color (hex)
        #[arg(long)]
        fg_color: Option<String>,
        /// New background color (hex)
        #[arg(long)]
        bg_color: Option<String>,
    },
    /// Delete a tag from a space
    Delete {
        /// Space ID
        #[arg(long)]
        space: String,
        /// Tag name
        #[arg(long)]
        tag: String,
    },
}

const TAG_FIELDS: &[&str] = &["name", "tag_fg", "tag_bg"];

/// Default foreground colour for a tag when none is given. ClickUp's create
/// and edit endpoints both require the colours (#161).
pub(crate) const DEFAULT_TAG_FG: &str = "#FFFFFF";
/// Default background colour for a tag when none is given.
pub(crate) const DEFAULT_TAG_BG: &str = "#7C68EE";

/// Body for POST /v2/space/{id}/tag: the spec requires tag_fg and tag_bg.
pub(crate) fn tag_create_body(
    name: &str,
    fg_color: Option<&str>,
    bg_color: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "tag": {
            "name": name,
            "tag_fg": fg_color.unwrap_or(DEFAULT_TAG_FG),
            "tag_bg": bg_color.unwrap_or(DEFAULT_TAG_BG),
        }
    })
}

/// Build the body for PUT /v2/space/{id}/tag/{name}. The spec requires name,
/// fg_color and bg_color, so a missing name keeps the current one and missing
/// colours are read from the tag's current values (one GET, only when a colour
/// is missing). If the tag isn't listed the update fails locally rather than
/// overwriting its colours with defaults.
///
/// Returns the body and the tag name for the PUT path: the stored spelling
/// when a lookup matched, otherwise the caller's. An exact match is preferred
/// over a case-insensitive one.
pub(crate) async fn tag_update_body(
    client: &ClickUpClient,
    space: &str,
    tag: &str,
    name: Option<&str>,
    fg_color: Option<&str>,
    bg_color: Option<&str>,
) -> Result<(serde_json::Value, String), CliError> {
    // With a lookup, an omitted name keeps the stored spelling, so a
    // case-insensitive match never renames the tag.
    let mut stored_name: Option<String> = None;
    let (fg, bg) = match (fg_color, bg_color) {
        (Some(fg), Some(bg)) => (fg.to_string(), bg.to_string()),
        _ => {
            let resp = client.get(&format!("/v2/space/{}/tag", space)).await?;
            let current = resp
                .get("tags")
                .and_then(|t| t.as_array())
                .and_then(|tags| {
                    let name_of = |t: &&serde_json::Value| {
                        t.get("name").and_then(|n| n.as_str()).map(str::to_string)
                    };
                    tags.iter()
                        .find(|t| name_of(t).as_deref() == Some(tag))
                        .or_else(|| {
                            tags.iter()
                                .find(|t| name_of(t).is_some_and(|n| n.eq_ignore_ascii_case(tag)))
                        })
                })
                .ok_or_else(|| CliError::ClientError {
                    message: format!(
                        "Tag '{}' not found in space {}; pass both --fg-color and --bg-color \
                         (MCP: tag_fg and tag_bg) to update it without a lookup",
                        tag, space
                    ),
                    status: 0,
                })?;
            stored_name = current
                .get("name")
                .and_then(|n| n.as_str())
                .map(str::to_string);
            let current_colour = |key: &str, default: &str| {
                current
                    .get(key)
                    .and_then(|v| v.as_str())
                    .unwrap_or(default)
                    .to_string()
            };
            (
                fg_color
                    .map(str::to_string)
                    .unwrap_or_else(|| current_colour("tag_fg", DEFAULT_TAG_FG)),
                bg_color
                    .map(str::to_string)
                    .unwrap_or_else(|| current_colour("tag_bg", DEFAULT_TAG_BG)),
            )
        }
    };
    let path_name = stored_name.clone().unwrap_or_else(|| tag.to_string());
    // NOTE: Update uses fg_color/bg_color (not tag_fg/tag_bg like Create)
    let body = serde_json::json!({
        "tag": {
            "name": name.map(str::to_string).or(stored_name).unwrap_or_else(|| tag.to_string()),
            "fg_color": fg,
            "bg_color": bg,
        }
    });
    Ok((body, path_name))
}

pub async fn execute(command: TagCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::new(&token, cli.timeout)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);

    match command {
        TagCommands::List { space } => {
            let resp = client.get(&format!("/v2/space/{}/tag", space)).await?;
            let tags = resp
                .get("tags")
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            output.print_items(&tags, TAG_FIELDS, "name");
            Ok(())
        }
        TagCommands::Create {
            space,
            name,
            fg_color,
            bg_color,
        } => {
            let body = tag_create_body(&name, fg_color.as_deref(), bg_color.as_deref());
            let resp = client
                .post(&format!("/v2/space/{}/tag", space), &body)
                .await?;
            output.print_single(&resp, TAG_FIELDS, "name");
            Ok(())
        }
        TagCommands::Update {
            space,
            tag,
            name,
            fg_color,
            bg_color,
        } => {
            let (body, path_name) = tag_update_body(
                &client,
                &space,
                &tag,
                name.as_deref(),
                fg_color.as_deref(),
                bg_color.as_deref(),
            )
            .await?;
            let resp = client
                .put(
                    &format!(
                        "/v2/space/{}/tag/{}",
                        space,
                        encode_path_segment(&path_name)
                    ),
                    &body,
                )
                .await?;
            // Update answers {tag: {name, fg_color, bg_color}}; map the colour
            // names back to the tag_fg/tag_bg columns that list/create use.
            let mut resp = crate::output::unwrap_key(resp, "tag");
            if let Some(obj) = resp.as_object_mut() {
                for (from, to) in [("fg_color", "tag_fg"), ("bg_color", "tag_bg")] {
                    if !obj.contains_key(to) {
                        if let Some(v) = obj.get(from).cloned() {
                            obj.insert(to.into(), v);
                        }
                    }
                }
            }
            output.print_single(&resp, TAG_FIELDS, "name");
            Ok(())
        }
        TagCommands::Delete { space, tag } => {
            client
                .delete(&format!(
                    "/v2/space/{}/tag/{}",
                    space,
                    encode_path_segment(&tag)
                ))
                .await?;
            output.print_message(&format!("Tag '{}' deleted from space {}", tag, space));
            Ok(())
        }
    }
}
