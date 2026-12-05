use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::git;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum DocCommands {
    /// List docs in the workspace
    List {
        /// Filter by creator user ID
        #[arg(long)]
        creator: Option<String>,
        /// Include archived docs
        #[arg(long)]
        archived: bool,
    },
    /// Create a doc
    Create {
        /// Doc name
        #[arg(long)]
        name: String,
        /// Visibility: PUBLIC, PRIVATE, PERSONAL, or HIDDEN (case-insensitive)
        #[arg(long, value_parser = normalize_doc_visibility)]
        visibility: Option<String>,
        /// Parent type: SPACE (4), FOLDER (5), LIST (6), EVERYTHING (7), or
        /// WORKSPACE (12); sent as its number. Requires --parent-id.
        #[arg(long, requires = "parent_id", value_parser = parse_doc_parent_type)]
        parent_type: Option<i64>,
        /// Parent ID. Requires --parent-type.
        #[arg(long, requires = "parent_type")]
        parent_id: Option<String>,
    },
    /// Get a doc by ID
    Get {
        /// Doc ID
        id: String,
    },
    /// List pages in a doc
    Pages {
        /// Doc ID
        id: String,
        /// Include page content (uses the /pages endpoint; without it the
        /// lighter /page_listing metadata endpoint is used)
        #[arg(long)]
        content: bool,
        /// Maximum page depth (applies with or without --content)
        #[arg(long)]
        max_depth: Option<u32>,
    },
    /// Add a page to a doc
    #[command(name = "add-page")]
    AddPage {
        /// Doc ID
        doc_id: String,
        /// Page name
        #[arg(long)]
        name: String,
        /// Parent page ID
        #[arg(long)]
        parent_page: Option<String>,
        /// Page content (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        content: Option<String>,
    },
    /// Get a specific page from a doc
    Page {
        /// Doc ID
        doc_id: String,
        /// Page ID
        page_id: String,
    },
    /// Edit a doc page
    #[command(name = "edit-page")]
    EditPage {
        /// Doc ID
        doc_id: String,
        /// Page ID
        page_id: String,
        /// Page content (use @path to read from a file, @- for stdin, @@ for a literal leading @)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        content: String,
        /// Content edit mode: replace, append, or prepend
        #[arg(long, default_value = "replace", value_parser = ["replace", "append", "prepend"])]
        mode: String,
    },
    /// Upload an image and embed it inline in a doc page.
    ///
    /// The ClickUp API has no doc-level upload, so the image is stored as an
    /// attachment on a host task, then referenced from the page as markdown.
    #[command(name = "embed-image")]
    EmbedImage {
        /// Doc ID
        doc_id: String,
        /// Page ID
        page_id: String,
        /// Path to the image file to upload
        file: std::path::PathBuf,
        /// Host task that stores the image binary (auto-detected from git branch if omitted)
        #[arg(long)]
        via_task: Option<String>,
        /// Alt text for the image (defaults to the file name)
        #[arg(long)]
        alt: Option<String>,
        /// Where to insert the image relative to existing content
        #[arg(long, default_value = "append", value_parser = ["append", "prepend"])]
        mode: String,
    },
}

/// Normalise a doc visibility to the spec's string enum
/// (`PUBLIC` / `PRIVATE` / `PERSONAL` / `HIDDEN`), accepting any case. Shared
/// with the MCP `clickup_doc_create` tool.
pub(crate) fn normalize_doc_visibility(value: &str) -> Result<String, String> {
    let upper = value.trim().to_ascii_uppercase();
    match upper.as_str() {
        "PUBLIC" | "PRIVATE" | "PERSONAL" | "HIDDEN" => Ok(upper),
        _ => Err(format!(
            "invalid visibility '{}': expected PUBLIC, PRIVATE, PERSONAL, or HIDDEN",
            value
        )),
    }
}

/// Map a doc parent type name (or its number) to the numeric type the spec
/// requires.
fn parse_doc_parent_type(value: &str) -> Result<i64, String> {
    match value.trim().to_ascii_uppercase().as_str() {
        "SPACE" | "4" => Ok(4),
        "FOLDER" | "5" => Ok(5),
        "LIST" | "6" => Ok(6),
        "EVERYTHING" | "7" => Ok(7),
        "WORKSPACE" | "12" => Ok(12),
        _ => Err(format!(
            "invalid parent type '{}': expected SPACE, FOLDER, LIST, EVERYTHING, WORKSPACE \
             (or 4, 5, 6, 7, 12)",
            value
        )),
    }
}

/// Validate an MCP doc `parent` object: the spec requires a string `id` and
/// a numeric `type`. A numeric id is accepted and stringified.
pub(crate) fn validate_doc_parent(parent: &serde_json::Value) -> Result<serde_json::Value, String> {
    let obj = parent
        .as_object()
        .ok_or("parent must be an object: {\"id\": \"<id>\", \"type\": <int>}")?;
    let id = match obj.get("id") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => return Err("parent.id is required and must be a non-empty string".to_string()),
    };
    let ty = obj
        .get("type")
        .and_then(|v| v.as_i64())
        .ok_or("parent.type is required and must be an integer (4=space, 5=folder, 6=list, 7=everything, 12=workspace)")?;
    Ok(serde_json::json!({"id": id, "type": ty}))
}

const DOC_FIELDS: &[&str] = &["id", "name", "public", "date_created"];
const PAGE_FIELDS: &[&str] = &["id", "name", "date_created", "date_updated"];
/// `doc pages --content` columns (`/pages` carries the dates).
const PAGE_CONTENT_FIELDS: &[&str] = &[
    "id",
    "name",
    "parent_page_id",
    "date_created",
    "date_updated",
];
/// `doc pages` columns: `/page_listing` returns no dates.
const PAGE_LISTING_FIELDS: &[&str] = &["id", "name", "parent_page_id"];

/// Flatten a doc's page tree (`/pages` and `/page_listing` nest subpages
/// under each page's `pages` array) into one depth-first list, so subpage
/// IDs are reachable (#174). Each entry drops its nested `pages` and gains
/// `parent_page_id` when the API left it out.
pub(crate) fn flatten_doc_pages(pages: &[serde_json::Value]) -> Vec<serde_json::Value> {
    fn walk(pages: &[serde_json::Value], parent: Option<&str>, out: &mut Vec<serde_json::Value>) {
        for page in pages {
            let mut entry = page.clone();
            let children = entry
                .as_object_mut()
                .and_then(|o| o.remove("pages"))
                .and_then(|p| match p {
                    serde_json::Value::Array(a) => Some(a),
                    _ => None,
                })
                .unwrap_or_default();
            if let (Some(obj), Some(parent)) = (entry.as_object_mut(), parent) {
                if obj.get("parent_page_id").is_none_or(|v| v.is_null()) {
                    obj.insert("parent_page_id".into(), serde_json::json!(parent));
                }
            }
            let id = entry.get("id").and_then(|v| v.as_str()).map(str::to_string);
            out.push(entry);
            walk(&children, id.as_deref(), out);
        }
    }
    let mut out = Vec::new();
    walk(pages, None, &mut out);
    out
}

pub async fn execute(command: DocCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let ws_id = resolve_workspace(cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
    let base = format!("/v3/workspaces/{}/docs", ws_id);

    match command {
        DocCommands::List { creator, archived } => {
            let docs = crate::commands::pagination::walk_cursor(
                cli,
                &client,
                &["data", "docs"],
                |cursor| {
                    let mut params: Vec<String> = Vec::new();
                    if let Some(c) = &creator {
                        params.push(format!("creator={}", c));
                    }
                    if archived {
                        params.push("archived=true".to_string());
                    }
                    if let Some(c) = cursor {
                        params.push(format!("cursor={}", c));
                    }
                    if params.is_empty() {
                        base.clone()
                    } else {
                        format!("{}?{}", base, params.join("&"))
                    }
                },
            )
            .await?;
            output.print_items(&docs, DOC_FIELDS, "id");
            Ok(())
        }
        DocCommands::Create {
            name,
            visibility,
            parent_type,
            parent_id,
        } => {
            let mut body = serde_json::json!({ "name": name });
            if let Some(v) = visibility {
                body["visibility"] = serde_json::Value::String(v);
            }
            // clap's `requires` guarantees both or neither: the spec needs
            // parent.id (string) and parent.type (number) together (#161).
            if let (Some(pt), Some(pi)) = (parent_type, parent_id) {
                body["parent"] = serde_json::json!({ "id": pi, "type": pt });
            }
            let resp = client.post(&base, &body).await?;
            output.print_single(&resp, DOC_FIELDS, "id");
            Ok(())
        }
        DocCommands::Get { id } => {
            let resp = client.get(&format!("{}/{}", base, id)).await?;
            output.print_single(&resp, DOC_FIELDS, "id");
            Ok(())
        }
        DocCommands::Pages {
            id,
            content,
            max_depth,
        } => {
            // Spec: /pages (getDocPagesPublic) returns page content and takes
            // only max_page_depth + content_format; /page_listing
            // (getDocPageListingPublic) returns metadata and takes
            // max_page_depth. Neither accepts `content=true` (#161).
            let endpoint = if content { "pages" } else { "page_listing" };
            let query = match max_depth {
                Some(depth) => format!("?max_page_depth={}", depth),
                None => String::new(),
            };
            let resp = client
                .get(&format!("{}/{}/{}{}", base, id, endpoint, query))
                .await?;
            let top = resp
                .get("pages")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_else(|| resp.as_array().cloned().unwrap_or_default());
            let mut pages = flatten_doc_pages(&top);
            if let Some(limit) = cli.limit {
                pages.truncate(limit);
            }
            let fields = if content {
                PAGE_CONTENT_FIELDS
            } else {
                PAGE_LISTING_FIELDS
            };
            output.print_items(&pages, fields, "id");
            Ok(())
        }
        DocCommands::AddPage {
            doc_id,
            name,
            parent_page,
            content,
        } => {
            let mut body = serde_json::json!({ "name": name });
            if let Some(pp) = parent_page {
                body["parent_page_id"] = serde_json::Value::String(pp);
            }
            if let Some(c) = content {
                body["content"] = serde_json::Value::String(c);
            }
            let resp = client
                .post(&format!("{}/{}/pages", base, doc_id), &body)
                .await?;
            output.print_single(&resp, PAGE_FIELDS, "id");
            Ok(())
        }
        DocCommands::Page { doc_id, page_id } => {
            let resp = client
                .get(&format!("{}/{}/pages/{}", base, doc_id, page_id))
                .await?;
            output.print_single(&resp, PAGE_FIELDS, "id");
            Ok(())
        }
        DocCommands::EditPage {
            doc_id,
            page_id,
            content,
            mode,
        } => {
            let body = serde_json::json!({
                "content": content,
                "content_edit_mode": mode,
            });
            let resp = client
                .put(&format!("{}/{}/pages/{}", base, doc_id, page_id), &body)
                .await?;
            output.print_single(&resp, PAGE_FIELDS, "id");
            Ok(())
        }
        DocCommands::EmbedImage {
            doc_id,
            page_id,
            file,
            via_task,
            alt,
            mode,
        } => {
            let task = git::require_task(cli, via_task.as_deref(), true).map_err(|_| {
                CliError::BranchDetect {
                    message:
                        "ClickUp has no doc-level upload; the image must be attached to a host \
                         task."
                            .into(),
                    hint: "Pass --via-task TASK_ID, set CLICKUP_TASK_ID, or run from a branch \
                           containing a task ID (e.g. feat/CU-abc123-...)."
                        .into(),
                }
            })?;
            let upload_path = format!(
                "/v2/task/{}/attachment{}",
                task.id,
                crate::commands::workspace::custom_task_query(cli, &task)?
            );
            let uploaded = client.upload_file(&upload_path, &file).await?;
            let url = uploaded
                .get("url")
                .and_then(|u| u.as_str())
                // The file was uploaded: retrying would attach it twice.
                .ok_or_else(|| CliError::ClientError {
                    message: format!(
                        "The image was uploaded to task {} but ClickUp returned no attachment URL; check the task's attachments before retrying, or the image will be attached twice",
                        task.id
                    ),
                    status: 0,
                })?
                .to_string();
            let alt = alt.unwrap_or_else(|| {
                file.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            let body = serde_json::json!({
                "content": embed_snippet(&alt, &url),
                "content_edit_mode": mode,
            });
            let edit = client
                .put(&format!("{}/{}/pages/{}", base, doc_id, page_id), &body)
                .await;
            if let Err(e) = edit {
                // The binary is already on the CDN; tell the caller how to
                // finish the embed without re-uploading.
                crate::output::warning(
                    "embed_failed",
                    &format!(
                        "Image uploaded to {} but embedding it in page {} failed.\n\
                         Retry without re-uploading: clickup-cli doc edit-page {} {} \
                         --content \"![{}]({})\" --mode {} \
                         (keep the image markdown on its own line so ClickUp converts it)",
                        url, page_id, doc_id, page_id, alt, url, mode
                    ),
                    serde_json::json!({ "url": url, "doc_id": doc_id, "page_id": page_id }),
                );
                return Err(e);
            }
            let result = serde_json::json!({
                "url": url,
                "page_id": page_id,
                "mode": mode,
            });
            output.print_single(&result, &["url", "page_id", "mode"], "url");
            Ok(())
        }
    }
}

/// Markdown snippet ClickUp converts into a native inline image block.
/// Surrounding newlines keep the image out of adjacent paragraphs.
pub(crate) fn embed_snippet(alt: &str, url: &str) -> String {
    format!("\n![{}]({})\n", alt, url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_wraps_image_in_newlines() {
        assert_eq!(
            embed_snippet("chart", "https://example.com/i.png"),
            "\n![chart](https://example.com/i.png)\n"
        );
    }

    #[test]
    fn snippet_allows_empty_alt() {
        assert_eq!(
            embed_snippet("", "https://x.test/a.png"),
            "\n![](https://x.test/a.png)\n"
        );
    }
}
