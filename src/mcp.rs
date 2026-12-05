use crate::client::{encode_path_segment, encode_query_value, ClickUpClient};
use crate::config::Config;
use crate::git;
use crate::output::{compact_items, flatten_value};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

pub mod classify;
pub mod filter;
pub mod pagination;

fn comment_link_preview(args: &Value) -> Result<Option<crate::markdown_ops::LinkPreview>, String> {
    args.get("link_preview")
        .map(|value| {
            serde_json::from_value(value.clone())
                .map_err(|_| "link_preview must be inline or card".to_string())
        })
        .transpose()
}

/// Attach a failed @mention roster lookup to a comment tool's result, so
/// the caller learns the mentions were posted as plain text (#177).
fn with_mention_warning(mut result: Value, warning: Option<String>) -> Value {
    if let Some(w) = warning {
        result["warning"] = json!(w);
    }
    result
}

// ── JSON-RPC helpers ──────────────────────────────────────────────────────────

fn ok_response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn tool_result(text: String) -> Value {
    json!({"content":[{"type":"text","text":text}]})
}

fn tool_error(msg: String) -> Value {
    json!({"content":[{"type":"text","text":msg}],"isError":true})
}

/// String error wrapper so shared CLI helpers (which return `CliError`) can be
/// used from MCP handlers.
struct LinkErr(String);

impl From<crate::error::CliError> for LinkErr {
    fn from(e: crate::error::CliError) -> Self {
        LinkErr(e.to_string())
    }
}

/// Read an optional integer argument. Whole-number JSON values (`5` or
/// `5.0`) are accepted; fractional numbers and non-numbers are rejected so a
/// float is never sent where ClickUp's spec wants an integer.
fn integer_arg(args: &Value, key: &str) -> Result<Option<i64>, String> {
    let Some(v) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    if let Some(n) = v.as_i64() {
        return Ok(Some(n));
    }
    match v.as_f64() {
        Some(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Ok(Some(f as i64)),
        _ => Err(format!("{} must be an integer (got {})", key, v)),
    }
}

fn push_query_param(params: &mut Vec<String>, name: &str, value: impl ToString) {
    params.push(format!(
        "{}={}",
        name,
        encode_query_value(&value.to_string())
    ));
}

fn push_string_array_query_params(
    params: &mut Vec<String>,
    args: &Value,
    arg_name: &str,
    query_name: &str,
) {
    if let Some(values) = args.get(arg_name).and_then(|v| v.as_array()) {
        for value in values {
            if let Some(value) = value.as_str() {
                push_query_param(params, query_name, value);
            }
        }
    }
}

fn push_number_array_query_params(
    params: &mut Vec<String>,
    args: &Value,
    arg_name: &str,
    query_name: &str,
) {
    if let Some(values) = args.get(arg_name).and_then(|v| v.as_array()) {
        for value in values {
            if let Some(value) = value.as_i64() {
                push_query_param(params, query_name, value);
            }
        }
    }
}

fn push_bool_query_param(params: &mut Vec<String>, args: &Value, arg_name: &str, query_name: &str) {
    if let Some(value) = args.get(arg_name).and_then(|v| v.as_bool()) {
        push_query_param(params, query_name, value);
    }
}

fn push_i64_query_param(params: &mut Vec<String>, args: &Value, arg_name: &str, query_name: &str) {
    if let Some(value) = args.get(arg_name).and_then(|v| v.as_i64()) {
        push_query_param(params, query_name, value);
    }
}

fn push_string_query_param(
    params: &mut Vec<String>,
    args: &Value,
    arg_name: &str,
    query_name: &str,
) {
    if let Some(value) = args.get(arg_name).and_then(|v| v.as_str()) {
        push_query_param(params, query_name, value);
    }
}

fn task_search_query_params(args: &Value) -> Vec<String> {
    let mut params = Vec::new();

    push_string_array_query_params(&mut params, args, "space_ids", "space_ids[]");
    push_string_array_query_params(&mut params, args, "project_ids", "project_ids[]");
    push_string_array_query_params(&mut params, args, "list_ids", "list_ids[]");
    push_string_array_query_params(&mut params, args, "statuses", "statuses[]");
    push_string_array_query_params(&mut params, args, "assignees", "assignees[]");
    push_string_array_query_params(&mut params, args, "tags", "tags[]");
    push_number_array_query_params(&mut params, args, "custom_items", "custom_items[]");

    for key in [
        "include_closed",
        "subtasks",
        "reverse",
        "include_markdown_description",
    ] {
        push_bool_query_param(&mut params, args, key, key);
    }

    for key in [
        "due_date_gt",
        "due_date_lt",
        "date_created_gt",
        "date_created_lt",
        "date_updated_gt",
        "date_updated_lt",
        "date_done_gt",
        "date_done_lt",
    ] {
        push_i64_query_param(&mut params, args, key, key);
    }

    push_string_query_param(&mut params, args, "parent", "parent");
    push_string_query_param(&mut params, args, "order_by", "order_by");

    if let Some(custom_fields) = args.get("custom_fields").and_then(|v| v.as_array()) {
        push_query_param(
            &mut params,
            "custom_fields",
            serde_json::to_string(custom_fields).unwrap_or_else(|_| "[]".to_string()),
        );
    }

    params
}

/// Inspects a `tools/call` request and returns a JSON-RPC response when the
/// request can be resolved WITHOUT executing the tool itself (missing tool
/// name, or tool is filtered out). Returns `None` when the caller should
/// proceed to invoke the tool.
pub fn handle_tools_call_early(
    id: &Value,
    params: &Value,
    filter: &filter::Filter,
) -> Option<Value> {
    let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");

    if tool_name.is_empty() {
        return Some(ok_response(id, tool_error("Missing tool name".to_string())));
    }

    if !filter.allows(tool_name) {
        return Some(error_response(
            id,
            -32601,
            &format!("Method not found: {} (filtered out at startup)", tool_name),
        ));
    }

    None
}

// ── Tool definitions ──────────────────────────────────────────────────────────

pub fn tool_list() -> Value {
    json!([
        {
            "name": "clickup_whoami",
            "description": "Get the currently authenticated ClickUp user",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "required": []
            }
        },
        {
            "name": "clickup_workspace_list",
            "description": "List all ClickUp workspaces (teams) accessible to the current user",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "required": []
            }
        },
        {
            "name": "clickup_space_list",
            "description": "List all spaces in a ClickUp workspace. Spaces are the top-level containers below the workspace and hold folders, lists, and tasks. Returns a compact array of space objects (id, name, private, archived). Use clickup_folder_list or clickup_list_list with a space_id to drill down.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config (defaults.workspace_id)."},
                    "archived": {"type": "boolean", "description": "true = include archived spaces in the result; false or omitted = only active spaces. Defaults to false."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_folder_list",
            "description": "List all folders in a ClickUp space. Folders are optional groupings that contain lists; a space may also have folderless lists (use clickup_list_list with space_id for those). Returns a compact array of folder objects (id, name, parent_folder, task_count, list_count).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the parent space. Obtain from clickup_space_list (field: id)."},
                    "parent_folder_id": {"type": "string", "description": "Only return direct subfolders of this folder. Filters the space response locally; omit to return all folders."},
                    "archived": {"type": "boolean", "description": "true = include archived folders; false or omitted = only active folders. Defaults to false."}
                },
                "required": ["space_id"]
            }
        },
        {
            "name": "clickup_list_list",
            "description": "List ClickUp lists under either a folder or a space (folderless lists). Exactly one of folder_id or space_id must be provided. Returns a compact array of list objects (id, name, task_count, archived). Use clickup_task_list to drill into a specific list.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the parent folder. Obtain from clickup_folder_list (field: id). Mutually exclusive with space_id."},
                    "space_id": {"type": "string", "description": "ID of a space — returns only the folderless lists attached directly to the space. Obtain from clickup_space_list (field: id). Mutually exclusive with folder_id."},
                    "archived": {"type": "boolean", "description": "true = include archived lists; false or omitted = only active lists. Defaults to false."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_task_list",
            "description": "List tasks in a specific ClickUp list with optional status/assignee filters. Returns the first page of task objects in compact form (id, name, status, assignees, due_date; custom_id when the task has one). Pass `page`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. For cross-list or cross-space queries use clickup_task_search instead; for a single task use clickup_task_get.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list to read tasks from. Obtain from clickup_list_list (field: id)."},
                    "subtasks": {"type": "boolean", "description": "true = include subtasks in the results (ClickUp's subtasks=true query param); false or omitted = top-level tasks only."},
                    "statuses": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Status names to include (e.g. ['open','in progress']). Case-sensitive, must match a status defined on the list. Omit to return tasks in any open status."
                    },
                    "assignees": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "User IDs (as strings) to filter assignees. Obtain from clickup_member_list or clickup_user_get. Omit to return tasks regardless of assignee."
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Tag names to filter by (tasks with any of these tags). Obtain from clickup_tag_list (field: name). Omit to return tasks regardless of tags."
                    },
                    "include_closed": {"type": "boolean", "description": "true = include tasks whose status is in the 'closed' group; false or omitted = exclude closed tasks from the response."},
                    "page": {"type": "integer", "minimum": 0, "description": "Zero-based ClickUp page index. Omit for page 0. When all=true, this is the starting page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until ClickUp reports last_page=true or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["list_id"]
            }
        },
        {
            "name": "clickup_task_get",
            "description": "Fetch a single ClickUp task as a compact object: id, custom_id (when set), name, status, priority, assignees, due_date, time_estimate (ms, when set), description, parent (when set), tags (names), checklists (with item ids), custom_fields that hold a value (users/tasks/attachments compacted, drop_down/labels as option names), and subtasks when include_subtasks is true. Use clickup_task_list or clickup_task_search to find a task_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to fetch. Obtain from clickup_task_list (field: id) or clickup_task_search."},
                    "include_subtasks": {"type": "boolean", "description": "true = include the task's subtasks in the response under the 'subtasks' field; false or omitted = return only the parent task."},
                    "include_markdown_description": {"type": "boolean", "description": "true = include the raw `markdown_description` field, which preserves inline link URLs (e.g. `[label](https://…)`) that the flattened `description` drops. Use this when you need to extract URLs or other markdown from the task body. Omit for a leaner response."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_task_create",
            "description": "Create a new task in a ClickUp list. The task starts in the list's default status unless 'status' is supplied. Returns the created task object including its new id, which you can pass to clickup_task_update, clickup_task_get, etc.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list the task will live in. Obtain from clickup_list_list (field: id)."},
                    "name": {"type": "string", "description": "Task title shown in the list view. Required and non-empty."},
                    "description": {"type": "string", "description": "Task body. Markdown supported (headings, links, checkboxes, @mentions). Omit to create the task with no description."},
                    "status": {"type": "string", "description": "Status name to start in (case-sensitive; must match a status configured on the list). Omit to use the list's default initial status."},
                    "priority": {"type": "integer", "description": "Task priority: 1=Urgent, 2=High, 3=Normal, 4=Low. Omit for no priority."},
                    "assignees": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "User IDs to assign to the task. Obtain from clickup_member_list or clickup_user_get. Omit for an unassigned task."
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Tag names to apply. Tags must already exist in the parent space (use clickup_tag_list to see available tags or clickup_tag_create to add new ones)."
                    },
                    "due_date": {"type": "integer", "description": "Due date as a Unix timestamp in milliseconds (e.g. 1735689600000 for 2025-01-01). Omit for no due date."},
                    "parent": {"type": "string", "description": "ID of a parent task. When set, the new task is created as a subtask of that parent. Obtain from clickup_task_list/clickup_task_search/clickup_task_create. Omit to create a top-level task. The parent must live in the same workspace."}
                },
                "required": ["list_id", "name"]
            }
        },
        {
            "name": "clickup_task_update",
            "description": "Update fields on an existing ClickUp task — name, description, status, priority, due date, and incrementally add/remove assignees. Only provided fields are changed; omitted fields keep their current value. For tags use clickup_task_add_tag/remove_tag; for moving between lists use clickup_task_move. Returns the updated task object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to update. Obtain from clickup_task_list (field: id) or clickup_task_search."},
                    "name": {"type": "string", "description": "New task title. Omit to keep current name."},
                    "status": {"type": "string", "description": "New status name (case-sensitive, must match a status defined on the parent list). Omit to keep current status."},
                    "priority": {"type": "integer", "description": "New priority: 1=Urgent, 2=High, 3=Normal, 4=Low. Omit to keep current priority."},
                    "description": {"type": "string", "description": "New task body — replaces the current description entirely. Markdown supported. Omit to keep current description."},
                    "add_assignees": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "User IDs to add as assignees (additive; does not replace existing assignees). Obtain from clickup_member_list."
                    },
                    "rem_assignees": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "User IDs to remove from assignees (no-op if the user is not currently assigned)."
                    },
                    "time_estimate": {"type": "integer", "description": "New total time estimate in milliseconds. Omit to keep current estimate."},
                    "due_date": {"type": "integer", "description": "New due date as a Unix timestamp in milliseconds (e.g. 1735689600000 for 2025-01-01). ClickUp snaps a due date with no `due_date_time` to 04:00 in the workspace timezone of whichever day the instant falls on, so pass an instant inside the intended local day (midday is safest). Omit to keep the current due date."},
                    "parent": {"type": "string", "description": "ID of a parent task to re-parent this task under, converting a top-level task into a subtask or moving a subtask between parents. Obtain from clickup_task_list/clickup_task_search. Omit to leave the task's position unchanged. ClickUp does not support detaching a subtask back to top-level via this field."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_task_delete",
            "description": "Permanently delete a ClickUp task along with all its subtasks, comments, checklists, attachments, and time entries. Destructive, irreversible, and cascading — confirm with the user before calling. To mark a task done without deleting, use clickup_task_update with a 'closed' status instead. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to delete. Obtain from clickup_task_list (field: id) or clickup_task_search. All subtasks, comments, checklists, attachments, and time entries on this task are deleted with it."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_task_search",
            "description": "Search tasks across an entire ClickUp workspace with ClickUp's filtered team tasks endpoint. Supports hierarchy, assignee, status, tag, date range, custom field, custom item type, parent/subtask, and ordering filters. Returns a compact array of task objects (custom_id included when set). Pass `page`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. For tasks in a single list, prefer clickup_task_list (fewer parameters, same shape).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID to search within. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "space_ids": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "Restrict results to these space IDs. Obtain from clickup_space_list (field: id). Omit to search all spaces."
                    },
                    "project_ids": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "Restrict results to these folder/project IDs. ClickUp's API parameter is project_ids[]. Obtain IDs from clickup_folder_list."
                    },
                    "list_ids": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "Restrict results to these list IDs. Obtain from clickup_list_list (field: id). Omit to search all lists."
                    },
                    "statuses": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Status names to include (e.g. ['open','in review']). Case-sensitive. Omit for any open status."
                    },
                    "assignees": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "User IDs (as strings) to restrict to tasks assigned to them. Obtain from clickup_member_list. Omit to return tasks regardless of assignee."
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Tag names to filter by. Tags must match ClickUp tag names in the relevant spaces."
                    },
                    "include_closed": {"type": "boolean", "description": "true = include tasks in closed statuses; false or omitted = exclude closed tasks."},
                    "subtasks": {"type": "boolean", "description": "true = include subtasks in search results; false or omitted = exclude subtasks unless parent is provided."},
                    "parent": {"type": "string", "description": "Parent task ID. When set, returns subtasks under this parent task."},
                    "order_by": {"type": "string", "description": "Sort field supported by ClickUp, such as id, created, updated, or due_date."},
                    "reverse": {"type": "boolean", "description": "true = reverse the selected sort order."},
                    "due_date_gt": {"type": "integer", "description": "Filter tasks with due_date greater than this Unix timestamp in milliseconds."},
                    "due_date_lt": {"type": "integer", "description": "Filter tasks with due_date less than this Unix timestamp in milliseconds."},
                    "date_created_gt": {"type": "integer", "description": "Filter tasks created after this Unix timestamp in milliseconds."},
                    "date_created_lt": {"type": "integer", "description": "Filter tasks created before this Unix timestamp in milliseconds."},
                    "date_updated_gt": {"type": "integer", "description": "Filter tasks updated after this Unix timestamp in milliseconds."},
                    "date_updated_lt": {"type": "integer", "description": "Filter tasks updated before this Unix timestamp in milliseconds."},
                    "date_done_gt": {"type": "integer", "description": "Filter tasks completed after this Unix timestamp in milliseconds."},
                    "date_done_lt": {"type": "integer", "description": "Filter tasks completed before this Unix timestamp in milliseconds."},
                    "custom_fields": {
                        "type": "array",
                        "items": {"type": "object"},
                        "description": "ClickUp custom field filters. Each object is sent inside the custom_fields JSON query parameter, e.g. [{\"field_id\":\"...\",\"operator\":\"=\",\"value\":\"...\"}]. Use operators supported by ClickUp, including IS NULL / IS NOT NULL for unset/set checks."
                    },
                    "custom_items": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "Filter by ClickUp custom task type IDs. Include 0 for regular tasks, 1 for milestones, or workspace-defined custom item type IDs."
                    },
                    "include_markdown_description": {"type": "boolean", "description": "true = ask ClickUp to return task descriptions in Markdown format."},
                    "page": {"type": "integer", "minimum": 0, "description": "Zero-based ClickUp page index. Omit for page 0. When all=true, this is the starting page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until ClickUp reports last_page=true or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_comment_list",
            "description": "List comments on a ClickUp task, list or view in chronological order (newest first). Pass exactly one of task_id, list_id or view_id. Only top-level comments are returned; use clickup_comment_replies to fetch a threaded reply chain. Returns a compact array of comment objects (id, comment_text, user, date). Pass `start`/`start_id`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. ClickUp's comment endpoints use start-id-based pagination: to fetch the next page, pass the previous response's `pagination.next_start` and `pagination.next_start_id`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to read comments from. Obtain from clickup_task_list (field: id) or clickup_task_search. Exactly one of task_id, list_id or view_id."},
                    "list_id": {"type": "string", "description": "ID of the list whose list-level comments to read. Obtain from clickup_list_list (field: id). Exactly one of task_id, list_id or view_id."},
                    "view_id": {"type": "string", "description": "ID of the chat view whose comments to read. Obtain from clickup_view_list (field: id). Exactly one of task_id, list_id or view_id."},
                    "start": {"type": "integer", "description": "Unix millisecond timestamp of the boundary comment — pass the previous response's `pagination.next_start`. Required as a pair with `start_id`. Omit for the first page."},
                    "start_id": {"type": "string", "description": "Comment ID matching the `start` timestamp — pass the previous response's `pagination.next_start_id`. Required as a pair with `start`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until the server returns a short page (< 25 items) or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_comment_create",
            "description": "Post a new top-level comment on a ClickUp task, list or view (pass exactly one of task_id, list_id or view_id). @mentions are recognised by ClickUp. Note: ClickUp's v2 comment API does not render markdown syntax in plain text comments; set markdown: true to submit rich formatting instead — otherwise tokens like `**bold**` appear as literal characters in the UI. Returns the created comment object including its new id, which you can pass to clickup_comment_reply, clickup_comment_update, etc.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to comment on. Obtain from clickup_task_list (field: id) or clickup_task_search. Exactly one of task_id, list_id or view_id."},
                    "list_id": {"type": "string", "description": "ID of the list to comment on (a list-level comment). Obtain from clickup_list_list (field: id). Exactly one of task_id, list_id or view_id."},
                    "view_id": {"type": "string", "description": "ID of the chat view to comment on. Obtain from clickup_view_list (field: id). View comments take no assignee. Exactly one of task_id, list_id or view_id."},
                    "text": {"type": "string", "description": "Comment body. To ping someone, write `@Display Name` (exact ClickUp username, spaces OK) or `<@user_id>`; these resolve to real tag ops that notify the member. Unresolved @tokens stay plain text and notify nobody. Markdown is NOT rendered by ClickUp's v2 comment API. Markdown syntax is stored as literal text, unless markdown is true."},
                    "markdown": {"type": "boolean", "description": "true = parse `text` as markdown and submit ClickUp rich formatting (bold/italic/code/links, lists, code blocks; headings render bold, blockquotes indent, unsupported constructs degrade to plain text). false or omitted = literal text."},
                    "link_preview": {"type": "string", "enum": ["inline", "card"], "description": "Turn bare HTTP(S) URLs in text into inline link mentions or preview cards. Works with or without markdown; Markdown links, images, code and mentions stay unchanged."},
                    "assignee": {"type": "integer", "description": "Optional user ID to assign the comment to — they will receive a notification. Task and list comments only. Obtain from clickup_member_list."},
                    "notify_all": {"type": "boolean", "description": "true = also notify the comment's creator (watchers and assignees are always notified). Defaults to false."}
                },
                "required": ["text"]
            }
        },
        {
            "name": "clickup_field_list",
            "description": "List the custom field definitions available on a ClickUp list, folder, space or workspace (pass exactly one of list_id, folder_id, space_id or workspace_level: true) — field id, name, type (text, number, drop_down, labels, date, url, email, phone, money, progress, formula, etc.), and for drop_down/labels fields the permitted option values extracted from type_config.options. Use this before clickup_field_set to learn the correct field_id, option ids, and value shape. Returns an array of custom field definitions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list whose custom fields to enumerate (including fields inherited from its folder/space). Obtain from clickup_list_list (field: id)."},
                    "folder_id": {"type": "string", "description": "ID of a folder: list the fields defined at folder level. Obtain from clickup_folder_list (field: id)."},
                    "space_id": {"type": "string", "description": "ID of a space: list the fields defined at space level. Obtain from clickup_space_list (field: id)."},
                    "workspace_level": {"type": "boolean", "description": "true = list the fields defined at workspace level (in team_id or the default workspace)."},
                    "team_id": {"type": "string", "description": "Workspace (team) ID for workspace_level. Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_field_set",
            "description": "Set or overwrite a single custom field value on a ClickUp task. The value's JSON shape must match the field type (string for text/url/email and for a drop_down option id, number for number/currency/progress, array of option ids for labels, Unix ms for date, etc.). Use clickup_field_list first to see the field type and option ids. Use clickup_field_unset to clear a value. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task whose field value should change. Obtain from clickup_task_list (field: id)."},
                    "field_id": {"type": "string", "description": "ID of the custom field to set. Obtain from clickup_field_list (field: id) or clickup_task_get (custom_fields[].id)."},
                    "value": {"description": "New value; the accepted type depends on the custom field type. On a text-type field (text, short_text, email, phone, url) a number or boolean is sent as a string, re-serialised from JSON (1.50 becomes \"1.5\"; pass a string to keep exact text); this reads the task first. Examples: 'hello' (text), 42 (number), 'option-uuid' (drop_down), ['option-uuid'] (labels), 1735689600000 (date as Unix ms). See clickup_field_list for the field's type and option ids."}
                },
                "required": ["task_id", "field_id", "value"]
            }
        },
        {
            "name": "clickup_time_start",
            "description": "Start a live time-tracking timer for the authenticated user. If a timer is already running it will be stopped first. Pair with clickup_time_stop to end the timer and record the entry. Use clickup_time_current to inspect the running timer. Returns the newly started time entry object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "ID of the task to attribute this timer to. Obtain from clickup_task_list (field: id). Omit to track time without a task."},
                    "description": {"type": "string", "description": "Free-text description shown on the time entry (e.g. 'pair debugging session'). Optional."},
                    "billable": {"type": "boolean", "description": "true = mark this time entry as billable (shows as $ in reports); false or omitted = non-billable."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_time_stop",
            "description": "Stop the currently running time tracking entry",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_time_list",
            "description": "List historical time tracking entries for a workspace, optionally filtered by date range and/or task. Covers both manually-created entries and stopped timers. Returns a compact array of time entry objects (id, user, task, start, duration, billable, description).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "start_date": {"type": "integer", "description": "Inclusive lower bound as a Unix timestamp in milliseconds (e.g. 1735689600000 for 2025-01-01). Omit for no lower bound."},
                    "end_date": {"type": "integer", "description": "Inclusive upper bound as a Unix timestamp in milliseconds. Omit for no upper bound. Note: ClickUp caps the range to ~30 days by default."},
                    "task_id": {"type": "string", "description": "Return only entries attributed to this task. Obtain from clickup_task_list (field: id). Omit to list entries across all tasks."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_checklist_create",
            "description": "Create a new checklist (to-do group) on a ClickUp task. The checklist starts empty — add items via clickup_checklist_add_item. A task can have multiple checklists. Returns the created checklist object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to attach the checklist to. Obtain from clickup_task_list (field: id)."},
                    "name": {"type": "string", "description": "Display name for the checklist (e.g. 'Launch prep', 'QA steps'). Shown as a heading above the items."}
                },
                "required": ["task_id", "name"]
            }
        },
        {
            "name": "clickup_checklist_delete",
            "description": "Permanently delete an entire checklist from a ClickUp task, including all its items. Destructive and irreversible. To remove a single item instead, use clickup_checklist_delete_item. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checklist_id": {"type": "string", "description": "ID of the checklist to delete. Obtain from clickup_task_get (field: checklists[].id). All items on this checklist are deleted with it."}
                },
                "required": ["checklist_id"]
            }
        },
        {
            "name": "clickup_goal_list",
            "description": "List all ClickUp goals in a workspace. Each goal represents an OKR-style objective and can have multiple key results (sub-targets). Returns a compact array of goal objects (id, name, percent_completed, due_date). Use clickup_goal_get for the full goal including its key_results.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_goal_get",
            "description": "Fetch a single ClickUp goal including its key results, owners, due date, and current percent-complete. Returns the goal object with its key_results array populated.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal_id": {"type": "string", "description": "ID of the goal to fetch. Obtain from clickup_goal_list (field: id). The authenticated user must have view access to the goal's workspace."}
                },
                "required": ["goal_id"]
            }
        },
        {
            "name": "clickup_goal_create",
            "description": "Create a new OKR-style goal in a workspace. The goal starts with zero key results — add them via clickup_goal_add_kr. The goal's percent-complete is auto-calculated from the average progress of its key results. Returns the created goal object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "name": {"type": "string", "description": "Goal title (e.g. 'Q1 revenue target'). Required and non-empty."},
                    "due_date": {"type": "integer", "description": "Target completion date as a Unix timestamp in milliseconds (e.g. 1735689600000 for 2025-01-01)."},
                    "description": {"type": "string", "description": "Goal description / rationale. Markdown supported. Omit for no description (sent as an empty string)."},
                    "color": {"type": "string", "description": "Goal colour as a hex string (e.g. #32a852). Omit for the default #32a852."},
                    "owner_ids": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "User IDs to assign as goal owners (they receive notifications about progress). Obtain from clickup_member_list. Omit for no owners."
                    }
                },
                "required": ["name", "due_date"]
            }
        },
        {
            "name": "clickup_goal_update",
            "description": "Modify a ClickUp goal's top-level fields (name, description, due date). Reads the goal first (one extra GET) and re-sends its current name, due date, description and color with the change, since ClickUp requires them all; refuses if the goal cannot be read, and errors with nothing to update when no field is given. To change progress, update the goal's key results instead via clickup_goal_update_kr — the goal's percent complete is derived automatically. Returns the updated goal object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal_id": {"type": "string", "description": "ID of the goal to update. Obtain from clickup_goal_list (field: id)."},
                    "name": {"type": "string", "description": "New goal title. Omit to keep current name."},
                    "due_date": {"type": "integer", "description": "New due date as a Unix timestamp in milliseconds (e.g. 1735689600000 for 2025-01-01)."},
                    "description": {"type": "string", "description": "New goal description. Markdown supported."},
                    "color": {"type": "string", "description": "New goal colour as a hex string (e.g. #32a852). Omit to keep current colour."},
                    "add_owners": {"type": "array", "items": {"type": "integer"}, "description": "User IDs to add as goal owners. Obtain from clickup_member_list."},
                    "rem_owners": {"type": "array", "items": {"type": "integer"}, "description": "User IDs to remove from the goal's owners."}
                },
                "required": ["goal_id"]
            }
        },
        {
            "name": "clickup_view_list",
            "description": "List saved views (board, list, calendar, gantt, timeline, etc.) attached to a space, folder, list, or the whole workspace. Exactly one of space_id/folder_id/list_id must be provided — or omit all three to list workspace-level views. Returns a compact array of view objects (id, name, type).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "Space ID whose views to list. Obtain from clickup_space_list. Mutually exclusive with folder_id/list_id."},
                    "folder_id": {"type": "string", "description": "Folder ID whose views to list. Obtain from clickup_folder_list. Mutually exclusive with space_id/list_id."},
                    "list_id": {"type": "string", "description": "List ID whose views to list. Obtain from clickup_list_list. Mutually exclusive with space_id/folder_id."},
                    "team_id": {"type": "string", "description": "Workspace (team) ID — used when all three scope IDs are omitted, to return workspace-level (Everything) views. Obtain from clickup_workspace_list. Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_view_tasks",
            "description": "Fetch the tasks currently visible in a ClickUp view, honouring the view's configured filters, sort order, and grouping. Returns a compact array of task objects (custom_id included when set). Pass `page`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. Use clickup_view_list to discover view IDs and clickup_view_get for the view's definition.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view_id": {"type": "string", "description": "ID of the view to read tasks from. Obtain from clickup_view_list (field: id)."},
                    "page": {"type": "integer", "minimum": 0, "description": "Zero-based ClickUp page index. Omit for page 0. When all=true, this is the starting page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until ClickUp reports last_page=true or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["view_id"]
            }
        },
        {
            "name": "clickup_doc_list",
            "description": "List all ClickUp docs in a workspace. Docs are long-form markdown documents separate from tasks and can contain nested pages. Returns a compact array of doc objects (id, name, date_created, date_updated). Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. Use clickup_doc_get for a single doc or clickup_doc_pages to list a doc's pages.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_doc_get",
            "description": "Fetch metadata for a single ClickUp doc — name, parent, dates, type. Does not return the page bodies; use clickup_doc_pages (with content=true) or clickup_doc_get_page for the markdown content. Returns the doc object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "doc_id": {"type": "string", "description": "ID of the doc to fetch. Obtain from clickup_doc_list (field: id)."}
                },
                "required": ["doc_id"]
            }
        },
        {
            "name": "clickup_doc_pages",
            "description": "List the pages inside a ClickUp doc, including any nested subpages. Returns a flat array of page objects (id, name, parent_page_id for subpages, and content when content is true), in depth-first tree order.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "doc_id": {"type": "string", "description": "ID of the parent doc. Obtain from clickup_doc_list (field: id)."},
                    "content": {"type": "boolean", "description": "true = include each page's full markdown body in the 'content' field; false or omitted = return page metadata only (faster, smaller payload)."}
                },
                "required": ["doc_id"]
            }
        },
        {
            "name": "clickup_tag_list",
            "description": "List all tags defined in a ClickUp space. Tags are space-scoped labels (with foreground/background hex colours) that can be applied to tasks within that space. Returns an array of tag objects (name, tag_fg, tag_bg, creator).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the space whose tags to list. Obtain from clickup_space_list (field: id). Tags are defined per-space, not workspace-wide."}
                },
                "required": ["space_id"]
            }
        },
        {
            "name": "clickup_task_add_tag",
            "description": "Attach an existing tag to a ClickUp task. The tag must already be defined in the task's parent space — use clickup_tag_list to check and clickup_tag_create to add a new tag first. Tags are identified by name, not ID. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to tag. Obtain from clickup_task_list (field: id)."},
                    "tag_name": {"type": "string", "description": "Name of the tag to apply (case-sensitive, must already exist in the task's space). Obtain from clickup_tag_list."}
                },
                "required": ["task_id", "tag_name"]
            }
        },
        {
            "name": "clickup_task_remove_tag",
            "description": "Detach a tag from a ClickUp task. The tag definition itself is preserved in the space — only this task's association with it is removed. No-op if the tag was not on the task. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to untag. Obtain from clickup_task_list (field: id) or clickup_task_get."},
                    "tag_name": {"type": "string", "description": "Name of the tag to remove (case-sensitive). See clickup_task_get (field: tags[].name) for tags currently on the task."}
                },
                "required": ["task_id", "tag_name"]
            }
        },
        {
            "name": "clickup_webhook_list",
            "description": "List all webhooks registered on a ClickUp workspace. Each webhook specifies a target endpoint, subscribed events, and optional scope. Returns an array of webhook objects (id, endpoint, events, status, secret, health). Use clickup_webhook_create/update/delete to manage them.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_member_list",
            "description": "List members (users with direct access) of a specific task or list. Exactly one of task_id or list_id must be provided. Returns an array of user objects (id, username, email, color). Use clickup_user_invite to add people to the workspace first; use clickup_guest_share_task/list to add guests.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "Task ID whose members to list. Obtain from clickup_task_list (field: id). Mutually exclusive with list_id."},
                    "list_id": {"type": "string", "description": "List ID whose members to list. Obtain from clickup_list_list (field: id). Mutually exclusive with task_id."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap members returned. When given, the response becomes {items, pagination} with pagination.truncated=true if members were dropped."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_template_list",
            "description": "List the templates available in a workspace: task templates (default), list templates or folder templates (`type`). Task templates can be applied via clickup_template_apply_task, list templates via clickup_template_apply_list, folder templates via clickup_template_apply_folder. Returns a compact array of template objects (id, name). For task templates pass `page`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. List and folder templates come back in one unpaginated response (`limit` still caps it and returns the `{items, pagination}` envelope with `truncated`; `page` is rejected).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "type": {"type": "string", "enum": ["task", "list", "folder"], "description": "Template kind. Defaults to task."},
                    "page": {"type": "integer", "minimum": 0, "description": "Zero-based ClickUp page index. Omit for page 0. When all=true, this is the starting page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until ClickUp reports last_page=true or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_space_get",
            "description": "Fetch the full object for a single ClickUp space — name, privacy, statuses, features (time tracking, tags, due dates enabled, etc.), and members. Returns the space object. Use clickup_folder_list or clickup_list_list to enumerate the space's contents.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the space to fetch. Obtain from clickup_space_list (field: id)."}
                },
                "required": ["space_id"]
            }
        },
        {
            "name": "clickup_space_create",
            "description": "Create a new top-level space in a ClickUp workspace. The new space enables the standard ClickUp features (due dates, time tracking, tags, time estimates, checklists, custom fields, dependencies, portfolios, priorities) and uses the workspace's default statuses — customise later via the web UI or by creating folders/lists under it. Returns the created space object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "name": {"type": "string", "description": "Display name for the space (shown in the sidebar)."},
                    "private": {"type": "boolean", "description": "true = private space (only explicit members see it); false or omitted = visible to the whole workspace. ClickUp ignores this on create, so true is applied by reading the new space and sending a follow-up update (one GET and one PUT). If that follow-up fails, the tool errors with a message naming the new space id: the space exists but is public, so do not create it again; call clickup_space_update with private=true instead."},
                    "multiple_assignees": {"type": "boolean", "description": "true = tasks in this space may have more than one assignee. Default false."}
                },
                "required": ["name"]
            }
        },
        {
            "name": "clickup_space_update",
            "description": "Modify a ClickUp space — rename it, toggle privacy, or archive/unarchive it. Reads the space first (one extra GET) and re-sends its current settings (multiple_assignees, private, features, etc., when the read returns them) with the change, because ClickUp resets settings left out; refuses if the space cannot be read, and errors with nothing to update when no field is given. Archiving is the reversible alternative to deletion: archived spaces are hidden from default views but retain all their folders, lists, and tasks. Returns the updated space object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the space to update. Obtain from clickup_space_list (field: id)."},
                    "name": {"type": "string", "description": "New space name. Omit to keep current name."},
                    "color": {"type": "string", "description": "New space colour as a hex string (e.g. #7B68EE). Omit to keep current colour."},
                    "private": {"type": "boolean", "description": "true = space is private (visible only to explicit members); false = space is visible to the whole workspace."},
                    "archived": {"type": "boolean", "description": "true = archive (hide but preserve); false = restore from archive."}
                },
                "required": ["space_id"]
            }
        },
        {
            "name": "clickup_space_delete",
            "description": "Permanently delete a ClickUp space along with every folder, list, and task inside it. Destructive, irreversible, and widely cascading — confirm with the user before calling. To hide a space without destroying its contents, use clickup_space_update with archived=true instead (archival is reversible). Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the space to delete. Obtain from clickup_space_list (field: id). All descendant folders, lists, and tasks are deleted with it."}
                },
                "required": ["space_id"]
            }
        },
        {
            "name": "clickup_folder_get",
            "description": "Fetch a compact ClickUp folder object: id, name, parent_folder, and task_count (a string, per API). Use clickup_list_list with folder_id to get just the lists.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the folder to fetch. Obtain from clickup_folder_list (field: id)."}
                },
                "required": ["folder_id"]
            }
        },
        {
            "name": "clickup_folder_create",
            "description": "Create a new folder inside a ClickUp space. Folders group related lists and start empty — add lists via clickup_list_create with folder_id. Returns the created folder object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the parent space. Obtain from clickup_space_list (field: id)."},
                    "parent_folder_id": {"type": "string", "description": "Create a subfolder inside this existing folder in the same space. Requires subfolder support enabled for the workspace. Omit for a top-level folder."},
                    "name": {"type": "string", "description": "Display name for the folder. Must be non-empty and unique within the space."}
                },
                "required": ["space_id", "name"]
            }
        },
        {
            "name": "clickup_folder_update",
            "description": "Rename a ClickUp folder. Only the folder's display name can be changed via this endpoint; parent_folder_id is ignored by the API. Moving folders is not exposed by this tool. Returns the updated folder object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the folder to rename. Obtain from clickup_folder_list (field: id) or clickup_folder_get."},
                    "name": {"type": "string", "description": "New display name for the folder. Must be non-empty and unique within its parent space."}
                },
                "required": ["folder_id", "name"]
            }
        },
        {
            "name": "clickup_folder_delete",
            "description": "Permanently delete a ClickUp folder along with every list and task inside it. Destructive, irreversible, and cascading — confirm with the user before calling. If you only want to hide the folder, use clickup_space_update with archived=true on the parent space instead (archival is reversible). Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the folder to delete. Obtain from clickup_folder_list (field: id). All descendant lists and tasks are deleted with it."}
                },
                "required": ["folder_id"]
            }
        },
        {
            "name": "clickup_list_get",
            "description": "Fetch the full object for a single ClickUp list — name, content/description, statuses, task_count, assignees, due date, and parent folder/space. Returns the list object. Use clickup_task_list with list_id to enumerate tasks inside it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list to fetch. Obtain from clickup_list_list (field: id)."}
                },
                "required": ["list_id"]
            }
        },
        {
            "name": "clickup_list_create",
            "description": "Create a new task list inside either a folder or a space (folderless). Exactly one of folder_id or space_id must be provided. Returns the created list object including its new id — use it as list_id for clickup_task_create and related calls.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the parent folder. Obtain from clickup_folder_list (field: id). Mutually exclusive with space_id."},
                    "space_id": {"type": "string", "description": "ID of the parent space — creates a folderless list attached directly to the space. Obtain from clickup_space_list (field: id). Mutually exclusive with folder_id."},
                    "name": {"type": "string", "description": "Display name for the list. Required and non-empty."},
                    "content": {"type": "string", "description": "List description shown at the top of the list. Markdown supported. Omit for no description."},
                    "due_date": {"type": "integer", "description": "List-level due date as a Unix timestamp in milliseconds (e.g. 1735689600000 for 2025-01-01). Individual tasks retain their own due dates."},
                    "status": {"type": "string", "description": "Default status for tasks added to this list. Must match a status name from the parent space's status set."}
                },
                "required": ["name"]
            }
        },
        {
            "name": "clickup_list_update",
            "description": "Modify a ClickUp list's name, description, due date, or status. ClickUp requires a name, so without name the current one is read first (one extra GET) and re-sent; errors with nothing to update when no field is given. To move tasks between lists use clickup_task_move, and to add or remove this list from tasks with multi-list membership use clickup_list_add_task / clickup_list_remove_task. Returns the updated list object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list to update. Obtain from clickup_list_list (field: id)."},
                    "name": {"type": "string", "description": "New list name. Omit to keep current name."},
                    "content": {"type": "string", "description": "New description for the list. Markdown supported."},
                    "due_date": {"type": "integer", "description": "List-level due date as a Unix timestamp in milliseconds. Individual tasks retain their own due dates."},
                    "status": {"type": "string", "description": "Default status for tasks added to this list (must match an existing status name in the list's status set)."}
                },
                "required": ["list_id"]
            }
        },
        {
            "name": "clickup_list_delete",
            "description": "Permanently delete a ClickUp list along with every task inside it, plus their comments, checklists, and attachments. Destructive, irreversible, and cascading — confirm with the user before calling. To move tasks elsewhere first, use clickup_task_move on each, or use clickup_list_update to rename/archive instead. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list to delete. Obtain from clickup_list_list (field: id). All tasks inside are deleted with it."}
                },
                "required": ["list_id"]
            }
        },
        {
            "name": "clickup_list_add_task",
            "description": "Add a task to a secondary list (multi-list membership) without moving it. The task remains in its original home list and becomes additionally visible in this one — useful for shared roadmaps. To change the home list instead, use clickup_task_move. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the secondary list the task should also appear in. Obtain from clickup_list_list (field: id)."},
                    "task_id": {"type": "string", "description": "ID of the task to add. Obtain from clickup_task_list (field: id)."}
                },
                "required": ["list_id", "task_id"]
            }
        },
        {
            "name": "clickup_list_remove_task",
            "description": "Remove a task from a secondary list it was added to via clickup_list_add_task. The task itself is NOT deleted — it remains in its home list (and any other secondary lists). Use clickup_task_delete to remove the task entirely. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the secondary list to detach the task from. Obtain from clickup_list_list (field: id). Must not be the task's home list."},
                    "task_id": {"type": "string", "description": "ID of the task to detach. Obtain from clickup_task_list (field: id)."}
                },
                "required": ["list_id", "task_id"]
            }
        },
        {
            "name": "clickup_comment_update",
            "description": "Edit the text, assignee, or resolution state of a ClickUp comment on a task, list, or view. The entire comment body is replaced by the new text (no partial edits). Marking resolved=true strikes through the comment and closes the thread. Returns the updated comment object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "comment_id": {"type": "string", "description": "ID of the comment to edit. Obtain from clickup_comment_list (field: id)."},
                    "text": {"type": "string", "description": "Replacement body for the comment. The previous body is overwritten entirely, so restate every @mention that should stay. To ping someone, write `@Display Name` (exact ClickUp username) or `<@user_id>`; these resolve to real tag ops. Markdown is NOT rendered by ClickUp's v2 comment API unless markdown is true; without it, markdown syntax is stored as literal text."},
                    "markdown": {"type": "boolean", "description": "true = parse `text` as markdown and submit ClickUp rich formatting (bold/italic/code/links, lists, code blocks; headings render bold, blockquotes indent, unsupported constructs degrade to plain text). false or omitted = literal text."},
                    "link_preview": {"type": "string", "enum": ["inline", "card"], "description": "Turn bare HTTP(S) URLs in text into inline link mentions or preview cards. Works with or without markdown; Markdown links, images, code and mentions stay unchanged."},
                    "assignee": {"type": "integer", "description": "Reassign the comment to this user ID, who will receive a notification. Obtain from clickup_member_list."},
                    "resolved": {"type": "boolean", "description": "true = mark the comment thread resolved/closed; false = reopen it."}
                },
                "required": ["comment_id", "text"]
            }
        },
        {
            "name": "clickup_comment_delete",
            "description": "Permanently delete a ClickUp comment from a task, list, or view. Destructive and irreversible — the comment and any threaded replies are removed. Use clickup_comment_update with resolved=true instead if you only want to mark the comment as handled. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "comment_id": {"type": "string", "description": "ID of the comment to delete. Obtain from clickup_comment_list (field: id). The authenticated user must have edit permission on the parent task/list/view."}
                },
                "required": ["comment_id"]
            }
        },
        {
            "name": "clickup_task_add_dep",
            "description": "Create a dependency relationship between two tasks — either 'task_id depends on depends_on' (blocks until that is done) or 'dependency_of depends on task_id' (task_id blocks that). Provide exactly one of depends_on or dependency_of. Use clickup_task_link for a simple non-blocking reference. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the primary task. Obtain from clickup_task_list (field: id)."},
                    "depends_on": {"type": "string", "description": "ID of a task that task_id should wait for (task_id is blocked until depends_on is complete). Obtain from clickup_task_list. Mutually exclusive with dependency_of."},
                    "dependency_of": {"type": "string", "description": "ID of a task that depends on task_id (that task is blocked until task_id is complete). Obtain from clickup_task_list. Mutually exclusive with depends_on."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_task_remove_dep",
            "description": "Remove an existing dependency relationship between two tasks. Provide exactly one of depends_on or dependency_of, matching the direction you set with clickup_task_add_dep. The tasks themselves are not affected. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the primary task in the dependency. Obtain from clickup_task_list (field: id) or clickup_task_get (field: dependencies[])."},
                    "depends_on": {"type": "string", "description": "ID of the upstream task to detach from task_id (removes the 'task_id waits for this' edge). Mutually exclusive with dependency_of."},
                    "dependency_of": {"type": "string", "description": "ID of the downstream task to detach (removes the 'this waits for task_id' edge). Mutually exclusive with depends_on."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_task_link",
            "description": "Create a bidirectional reference link between two tasks — a non-blocking 'see also' relationship, unlike dependencies. Both tasks show the other in their 'Linked tasks' panel. Use clickup_task_unlink to remove. For blocking relationships, use clickup_task_add_dep instead. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the first task. Obtain from clickup_task_list (field: id)."},
                    "links_to": {"type": "string", "description": "ID of the second task to link to. Obtain from clickup_task_list (field: id). The link is visible from both tasks."}
                },
                "required": ["task_id", "links_to"]
            }
        },
        {
            "name": "clickup_task_unlink",
            "description": "Remove a bidirectional reference link previously created with clickup_task_link. The tasks themselves are not affected, only the link between them. No-op if no link exists. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the first task. Obtain from clickup_task_list (field: id) or clickup_task_get (field: linked_tasks[])."},
                    "links_to": {"type": "string", "description": "ID of the linked task to unlink from task_id."}
                },
                "required": ["task_id", "links_to"]
            }
        },
        {
            "name": "clickup_goal_delete",
            "description": "Permanently delete a ClickUp goal along with all its key results. Destructive, irreversible, and cascading — confirm with the user before calling. Historical progress data on the goal is lost. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal_id": {"type": "string", "description": "ID of the goal to delete. Obtain from clickup_goal_list (field: id) or clickup_goal_get. All child key results are deleted with it."}
                },
                "required": ["goal_id"]
            }
        },
        {
            "name": "clickup_goal_add_kr",
            "description": "Add a new key result (KR / sub-target) to a ClickUp goal. KRs drive the goal's overall percent-complete — each KR's progress is averaged. For 'automatic' KRs, link tasks or lists and progress is derived from their status; for number/currency/percentage KRs, report progress via clickup_goal_update_kr. Returns the created key result object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "goal_id": {"type": "string", "description": "ID of the parent goal. Obtain from clickup_goal_list (field: id)."},
                    "name": {"type": "string", "description": "Display name of the key result (e.g. 'MRR reaches $50k')."},
                    "type": {"type": "string", "description": "Key result type: 'number' (numeric target), 'currency' (monetary target), 'boolean' (done/not-done), 'percentage' (0–100), or 'automatic' (derived from linked tasks/lists)."},
                    "steps_start": {"type": "integer", "description": "Starting value of the metric (e.g. 0 for a from-zero KR, current baseline otherwise). Ignored for 'boolean'."},
                    "steps_end": {"type": "integer", "description": "Target value the KR aims to reach. For 'percentage' KRs use 100; for 'boolean' use 1."},
                    "unit": {"type": "string", "description": "Unit label shown next to numeric values (e.g. 'USD', 'users', 'signups'). Ignored for 'boolean' and 'automatic'."},
                    "owner_ids": {"type": "array", "items": {"type": "integer"}, "description": "User IDs responsible for this KR. Obtain from clickup_member_list."},
                    "task_ids": {"type": "array", "items": {"type": ["string", "integer"]}, "description": "Task IDs whose completion drives progress (only for type='automatic'). Obtain from clickup_task_list."},
                    "list_ids": {"type": "array", "items": {"type": ["string", "integer"]}, "description": "List IDs whose task-completion percentage drives progress (only for type='automatic'). Obtain from clickup_list_list."}
                },
                "required": ["goal_id", "name", "type", "steps_start", "steps_end"]
            }
        },
        {
            "name": "clickup_goal_update_kr",
            "description": "Update a key result (sub-target) on a ClickUp goal — typically to record current progress (steps_current is required), optionally with a note, new name or unit label. The goal's completion percentage is auto-recalculated from all its key results. Returns the updated key result object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kr_id": {"type": "string", "description": "Key result ID. Obtain from clickup_goal_get (field: key_results[].id) or the response of clickup_goal_add_kr."},
                    "steps_current": {"type": "integer", "description": "Current progress toward steps_end. For boolean KRs use 0 (not done) or 1 (done). For percentage KRs use 0–100."},
                    "note": {"type": "string", "description": "Progress note recorded with this update (e.g. 'Signed two new customers'). Omit for no note."},
                    "name": {"type": "string", "description": "New display name for the key result. Omit to keep current name."},
                    "unit": {"type": "string", "description": "Unit label shown next to numeric values (e.g. 'MRR', 'users'). Ignored for boolean and automatic types."}
                },
                "required": ["kr_id", "steps_current"]
            }
        },
        {
            "name": "clickup_goal_delete_kr",
            "description": "Permanently delete a single key result from a ClickUp goal. Destructive and irreversible — the historical progress for this key result is lost, and the goal's overall completion percentage is recalculated from the remaining key results. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kr_id": {"type": "string", "description": "ID of the key result to delete. Obtain from clickup_goal_get (field: key_results[].id)."}
                },
                "required": ["kr_id"]
            }
        },
        {
            "name": "clickup_time_get",
            "description": "Fetch the full object for a single time tracking entry — user, task, start timestamp, duration, description, billable flag, and tags. Returns the time entry object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "timer_id": {"type": "string", "description": "ID of the time entry. Obtain from clickup_time_list (field: id) or clickup_time_current."}
                },
                "required": ["timer_id"]
            }
        },
        {
            "name": "clickup_time_create",
            "description": "Manually record a historical time tracking entry with a fixed start and duration. Use this for backfilling time (e.g. work done offline). For live timing use clickup_time_start/stop instead. Returns the created time entry object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "ID of the task to attribute the time to. Obtain from clickup_task_list. Omit for a task-less time entry."},
                    "start": {"type": "integer", "description": "Entry start time as a Unix timestamp in milliseconds (e.g. 1735689600000 for 2025-01-01 00:00 UTC)."},
                    "duration": {"type": "integer", "description": "Duration in milliseconds (e.g. 3600000 for one hour)."},
                    "description": {"type": "string", "description": "Free-text description of the work logged. Optional."},
                    "billable": {"type": "boolean", "description": "true = mark as billable (shows with $ in reports); false or omitted = non-billable."}
                },
                "required": ["start", "duration"]
            }
        },
        {
            "name": "clickup_time_update",
            "description": "Modify a recorded time tracking entry. Only the supplied fields are changed; omitted fields keep their current value. Use clickup_time_add_tags / remove_tags for tag changes. Returns the updated time entry object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "timer_id": {"type": "string", "description": "ID of the time entry to update. Obtain from clickup_time_list (field: id)."},
                    "start": {"type": "integer", "description": "New start time as a Unix timestamp in milliseconds. ClickUp requires `end` with it. Omit to keep current start."},
                    "end": {"type": "integer", "description": "New end time as a Unix timestamp in milliseconds. ClickUp requires `start` with it. Omit to keep current end."},
                    "duration": {"type": "integer", "description": "New duration in milliseconds (e.g. 3600000 for one hour). Omit to keep current duration."},
                    "description": {"type": "string", "description": "New description for the entry. Omit to keep current description."},
                    "billable": {"type": "boolean", "description": "true = billable, false = non-billable. Omit to keep current value."}
                },
                "required": ["timer_id"]
            }
        },
        {
            "name": "clickup_time_delete",
            "description": "Permanently delete a recorded time tracking entry. Destructive and irreversible — the logged time is removed from reports. To stop a currently running timer, use clickup_time_stop instead (which preserves the record). Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "timer_id": {"type": "string", "description": "ID of the time entry to delete. Obtain from clickup_time_list (field: id). Only the entry's owner (or a workspace admin) can delete it."}
                },
                "required": ["timer_id"]
            }
        },
        {
            "name": "clickup_view_get",
            "description": "Fetch the full definition of a single ClickUp view — name, type (list/board/calendar/gantt/etc.), parent scope, filters, grouping, sort order, and column layout. Does not return the tasks inside the view; use clickup_view_tasks for that. Returns the view object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view_id": {"type": "string", "description": "ID of the view to fetch. Obtain from clickup_view_list (field: id)."}
                },
                "required": ["view_id"]
            }
        },
        {
            "name": "clickup_view_create",
            "description": "Create a new saved view (board, list, calendar, timeline, etc.) attached to a space, folder, list, or the workspace. Creates an empty view with default filters — customise filters/grouping/sort later via the web UI. Returns the created view object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": {"type": "string", "enum": ["team", "space", "folder", "list"], "description": "Where to attach the view: 'space', 'folder', 'list', or 'team' (workspace-level 'Everything' view)."},
                    "scope_id": {"type": "string", "description": "ID of the scope object. For scope='space' use a space_id, for 'folder' a folder_id, for 'list' a list_id, for 'team' a workspace/team id (from clickup_workspace_list)."},
                    "name": {"type": "string", "description": "Display name for the view."},
                    "type": {"type": "string", "description": "View type: 'list', 'board', 'calendar', 'table', 'timeline', 'gantt', 'map', 'workload', 'activity', 'chat', 'mind_map', 'doc', or 'form'."}
                },
                "required": ["scope", "scope_id", "name", "type"]
            }
        },
        {
            "name": "clickup_view_update",
            "description": "Rename a view or change its display type (e.g. from list to board). To change filters, grouping, or sort order, use the ClickUp web UI — those are not exposed via the API. Returns the updated view object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view_id": {"type": "string", "description": "ID of the view to update. Obtain from clickup_view_list (field: id)."},
                    "name": {"type": "string", "description": "New display name for the view."},
                    "type": {"type": "string", "description": "New view type: 'list', 'board', 'calendar', 'table', 'timeline', 'gantt', 'map', 'workload', 'activity', 'chat', 'mind_map', 'doc', or 'form'."}
                },
                "required": ["view_id", "name", "type"]
            }
        },
        {
            "name": "clickup_view_delete",
            "description": "Permanently delete a ClickUp view (board, list, calendar, gantt, etc.). Destructive and irreversible for custom views — default views cannot be deleted and will return a 400 error. The underlying tasks are not affected, only the view definition. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view_id": {"type": "string", "description": "ID of the view to delete. Obtain from clickup_view_list (field: id). Must be a user-created view, not a ClickUp-default one."}
                },
                "required": ["view_id"]
            }
        },
        {
            "name": "clickup_doc_create",
            "description": "Create a new ClickUp doc in a workspace. The doc starts with no pages — add pages via clickup_doc_add_page. Optionally attach the doc under a parent space/folder/list/task instead of the workspace root. Returns the created doc object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "name": {"type": "string", "description": "Display name for the doc (shown in the doc tree)."},
                    "parent": {
                        "type": "object",
                        "description": "Optional parent object to attach the doc under. Both fields are required: { 'id': '<id>', 'type': <int> } where type is 4=space, 5=folder, 6=list, 7=everything, 12=workspace. Omit to create at the workspace root.",
                        "properties": {
                            "id": {"type": "string", "description": "Parent ID."},
                            "type": {"type": "integer", "enum": [4, 5, 6, 7, 12], "description": "Parent type: 4=space, 5=folder, 6=list, 7=everything, 12=workspace."}
                        },
                        "required": ["id", "type"]
                    },
                    "visibility": {"type": "string", "enum": ["PUBLIC", "PRIVATE", "PERSONAL", "HIDDEN"], "description": "Optional doc visibility."}
                },
                "required": ["name"]
            }
        },
        {
            "name": "clickup_doc_add_page",
            "description": "Create a new page inside an existing ClickUp doc. Pages support a markdown body plus optional subtitle. Supply parent_page_id to nest the page under another page (creates a page tree). Returns the created page object including its new id, which you can pass to clickup_doc_edit_page or clickup_doc_get_page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "doc_id": {"type": "string", "description": "ID of the parent doc. Obtain from clickup_doc_list (field: id)."},
                    "name": {"type": "string", "description": "Title shown in the doc's left-hand page navigator."},
                    "content": {"type": "string", "description": "Initial body of the page in ClickUp-flavoured markdown. Omit to create an empty page you can populate later via clickup_doc_edit_page."},
                    "sub_title": {"type": "string", "description": "Optional subtitle rendered under the page title."},
                    "parent_page_id": {"type": "string", "description": "ID of a sibling page to nest this page under. Omit to create a top-level page. Obtain from clickup_doc_pages (field: id)."}
                },
                "required": ["doc_id", "name"]
            }
        },
        {
            "name": "clickup_doc_edit_page",
            "description": "Rename or rewrite an existing page inside a ClickUp doc. By default the supplied content replaces the current page body. Pass mode='append' or mode='prepend' to merge with the existing body instead. For a fresh page use clickup_doc_add_page instead. Returns the updated page object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "doc_id": {"type": "string", "description": "ID of the parent doc. Obtain from clickup_doc_list (field: id)."},
                    "page_id": {"type": "string", "description": "ID of the page to edit. Obtain from clickup_doc_pages (field: id)."},
                    "name": {"type": "string", "description": "New page title. Omit to keep current title."},
                    "content": {"type": "string", "description": "New page body in ClickUp-flavoured markdown. Replaces the existing body unless mode is set. Omit to leave content unchanged."},
                    "mode": {"type": "string", "description": "How to combine content with the existing body: 'replace' (default), 'append', or 'prepend'. Sent as content_edit_mode on the wire."}
                },
                "required": ["doc_id", "page_id"]
            }
        },
        {
            "name": "clickup_doc_embed_image",
            "description": "Upload a local image file and embed it inline in a ClickUp doc page. The ClickUp API has no doc-level upload, so the image is first stored as an attachment on a host task (task_id), then the returned CDN URL is appended or prepended to the page as a markdown image, which ClickUp converts into a native inline image block. Returns the attachment id and url, page id, and mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "doc_id": {"type": "string", "description": "ID of the parent doc. Obtain from clickup_doc_list (field: id)."},
                    "page_id": {"type": "string", "description": "ID of the page to embed the image into. Obtain from clickup_doc_pages (field: id)."},
                    "file_path": {"type": "string", "description": "Absolute path to a readable image file on the server running this MCP."},
                    "task_id": {"type": "string", "description": "Host task that stores the image binary (the API only accepts uploads to tasks). The attachment also appears on this task."},
                    "alt": {"type": "string", "description": "Alt text for the image. Defaults to the file name."},
                    "mode": {"type": "string", "description": "Where to insert the image relative to existing page content: 'append' (default) or 'prepend'."}
                },
                "required": ["doc_id", "page_id", "file_path", "task_id"]
            }
        },
        {
            "name": "clickup_chat_channel_create",
            "description": "Create a new ClickUp Chat channel in a workspace. For one-on-one messages use clickup_chat_dm instead. Add members later via the channel-members endpoint. Returns the created channel object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "name": {"type": "string", "description": "Channel name (e.g. 'product-launch'). Must be unique within the workspace."},
                    "topic": {"type": "string", "description": "Optional channel topic shown in the header."},
                    "description": {"type": "string", "description": "Optional channel description."},
                    "visibility": {"type": "string", "enum": ["PUBLIC", "PRIVATE"], "description": "Channel visibility: PUBLIC (any workspace member can join) or PRIVATE (invite only). Defaults to PUBLIC."}
                },
                "required": ["name"]
            }
        },
        {
            "name": "clickup_chat_channel_get",
            "description": "Fetch metadata for a single ClickUp chat channel — name, description, visibility, member count, latest activity. Does not return the messages themselves; use clickup_chat_message_list for that. Returns the channel object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "channel_id": {"type": "string", "description": "ID of the channel to fetch. Obtain from clickup_chat_channel_list (field: id)."}
                },
                "required": ["channel_id"]
            }
        },
        {
            "name": "clickup_chat_channel_update",
            "description": "Rename a ClickUp chat channel or change its topic, description or visibility. To change membership use the dedicated channel-members and channel-followers tools. Returns the updated channel object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "channel_id": {"type": "string", "description": "ID of the channel to update. Obtain from clickup_chat_channel_list (field: id)."},
                    "name": {"type": "string", "description": "New display name for the channel. Must be unique within the workspace."},
                    "topic": {"type": "string", "description": "New channel topic shown in the channel header."},
                    "description": {"type": "string", "description": "New channel description."},
                    "visibility": {"type": "string", "enum": ["PUBLIC", "PRIVATE"], "description": "New visibility: PUBLIC or PRIVATE."}
                },
                "required": ["channel_id"]
            }
        },
        {
            "name": "clickup_chat_channel_delete",
            "description": "Permanently delete a ClickUp Chat channel along with every message and reply it contains. Destructive, irreversible, and cascading — confirm with the user before calling. The channel vanishes from the workspace for all members. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "channel_id": {"type": "string", "description": "ID of the channel to delete. Obtain from clickup_chat_channel_list (field: id). All messages and replies inside are deleted with it."}
                },
                "required": ["channel_id"]
            }
        },
        {
            "name": "clickup_chat_message_list",
            "description": "List messages in a ClickUp Chat channel, newest first. Only top-level messages are returned; use clickup_chat_reply_list for threaded replies. Returns a compact array of message objects. Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array, with `pagination.next_cursor` to pass back for the previous page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "channel_id": {"type": "string", "description": "ID of the channel. Obtain from clickup_chat_channel_list (field: id)."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page (newest messages)."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["channel_id"]
            }
        },
        {
            "name": "clickup_chat_message_send",
            "description": "Post a new top-level message to a ClickUp Chat channel. For replies inside a thread use clickup_chat_reply_send; for DMs use clickup_chat_dm. Returns the created message object including its new id, which you can pass to clickup_chat_reaction_add, clickup_chat_reply_send, etc.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "channel_id": {"type": "string", "description": "ID of the target channel. Obtain from clickup_chat_channel_list (field: id)."},
                    "content": {"type": "string", "description": "Message body. Supports markdown, @mentions (e.g. '@username'), and emoji."},
                    "type": {"type": "string", "enum": ["message", "post"], "description": "Message subtype. Defaults to 'message' (a normal chat message). Use 'post' for a long-form post. ClickUp requires this field server-side."}
                },
                "required": ["channel_id", "content"]
            }
        },
        {
            "name": "clickup_chat_message_delete",
            "description": "Permanently delete a message from a ClickUp chat channel or DM thread. Destructive and irreversible — the message and its threaded replies are removed for all viewers. Only the message author or a workspace admin can delete; other users will get a 403. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the message to delete. Obtain from clickup_chat_message_list (field: id) or clickup_chat_reply_list."}
                },
                "required": ["message_id"]
            }
        },
        {
            "name": "clickup_chat_dm",
            "description": "Create or fetch the direct-message channel between the authenticated user and one or more other workspace members (ClickUp groups DMs around the participant set). Returns the channel object including its id. To send a message in the channel, follow with clickup_chat_message_send using the returned channel id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "user_ids": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "User IDs of the DM participants (excluding the caller), as strings or numbers. ClickUp permits up to 15 participants for a group DM. Obtain IDs from clickup_member_list or clickup_user_get."
                    }
                },
                "required": ["user_ids"]
            }
        },
        {
            "name": "clickup_webhook_create",
            "description": "Register an HTTPS endpoint that ClickUp will POST events to as things happen in the workspace (tasks created, comments added, status changes, etc.). Optionally scope the webhook to a single space, folder, list, or task. The response includes a 'secret' you should use to verify the X-Signature header on incoming payloads. Returns the created webhook object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "endpoint": {"type": "string", "description": "Public HTTPS URL that will receive event POSTs. Must respond 2xx within 5 seconds or ClickUp will retry/suspend."},
                    "events": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Event names to subscribe to (e.g. ['taskCreated','taskUpdated','taskStatusUpdated','commentPosted']). Pass ['*'] to subscribe to every event ClickUp emits. Must be non-empty, with no blank names."
                    },
                    "space_id": {"type": ["integer", "string"], "description": "Numeric space ID. Scope events to this space only. Mutually exclusive with folder_id/list_id/task_id."},
                    "folder_id": {"type": ["integer", "string"], "description": "Numeric folder ID. Scope events to this folder only. Mutually exclusive with space_id/list_id/task_id."},
                    "list_id": {"type": ["integer", "string"], "description": "Numeric list ID. Scope events to this list only. Mutually exclusive with space_id/folder_id/task_id."},
                    "task_id": {"type": "string", "description": "Scope events to this task only. Mutually exclusive with space_id/folder_id/list_id."}
                },
                "required": ["endpoint", "events"]
            }
        },
        {
            "name": "clickup_webhook_update",
            "description": "Change the delivery endpoint, subscribed events, or active status of a ClickUp webhook. To temporarily pause deliveries without losing the webhook config, set status='suspended' (then resume later with status='active'). Returns the updated webhook object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "webhook_id": {"type": "string", "description": "ID of the webhook to update. Obtain from clickup_webhook_list (field: id)."},
                    "endpoint": {"type": "string", "description": "New HTTPS URL that ClickUp will POST events to. Must be publicly reachable and respond with 2xx within 5 seconds."},
                    "events": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "New list of event names to subscribe to (e.g. ['taskCreated','taskUpdated']). Pass ['*'] to subscribe to every event. Omit to leave subscriptions unchanged."
                    },
                    "status": {"type": "string", "description": "'active' to deliver events; 'suspended' to pause deliveries without deleting the webhook."}
                },
                "required": ["webhook_id"]
            }
        },
        {
            "name": "clickup_webhook_delete",
            "description": "Permanently delete a ClickUp webhook, stopping all future event deliveries to its endpoint. Destructive and irreversible: the webhook record is removed immediately. If you only want to pause deliveries, use clickup_webhook_update with status='inactive' instead. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "webhook_id": {"type": "string", "description": "ID of the webhook to delete. Obtain from clickup_webhook_list (field: id). The authenticated user must own the webhook or be a workspace admin."}
                },
                "required": ["webhook_id"]
            }
        },
        {
            "name": "clickup_checklist_add_item",
            "description": "Append a new item to an existing ClickUp checklist on a task. The item starts unresolved. To edit or resolve items use clickup_checklist_update_item; to remove them use clickup_checklist_delete_item. Returns the new item (id, name, resolved, assignee); pass its id as item_id to those tools.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checklist_id": {"type": "string", "description": "ID of the parent checklist. Obtain from clickup_task_get (field: checklists[].id)."},
                    "name": {"type": "string", "description": "Display text of the new checklist item (e.g. 'Send release notes')."},
                    "assignee": {"type": "integer", "description": "Optional user ID to assign this item to (they will see it on their assigned work). Obtain from clickup_member_list."}
                },
                "required": ["checklist_id", "name"]
            }
        },
        {
            "name": "clickup_checklist_update_item",
            "description": "Modify a single checklist item on a ClickUp task — rename it, toggle its resolved state, or change its assignee. Use clickup_checklist_add_item to create new items and clickup_checklist_delete_item to remove them. Returns the updated checklist object (all items).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checklist_id": {"type": "string", "description": "ID of the parent checklist. Obtain from clickup_task_get (field: checklists[].id)."},
                    "item_id": {"type": "string", "description": "ID of the item to update. Obtain from clickup_task_get (field: checklists[].items[].id)."},
                    "name": {"type": "string", "description": "New text for the item. Omit to keep current text."},
                    "resolved": {"type": "boolean", "description": "true = mark as done (strike-through); false = mark as open."},
                    "assignee": {"type": "integer", "description": "Reassign the item to this user ID. Obtain user IDs from clickup_member_list or clickup_user_get. Pass no value to leave assignee unchanged."},
                    "parent": {"type": "string", "description": "ID of another checklist item to nest this item under. Obtain from clickup_task_get (field: checklists[].items[].id). Omit to leave nesting unchanged."}
                },
                "required": ["checklist_id", "item_id"]
            }
        },
        {
            "name": "clickup_checklist_delete_item",
            "description": "Permanently delete a single item from a ClickUp checklist. Destructive and irreversible. To resolve the item (mark done) without deleting, use clickup_checklist_update_item with resolved=true. Returns the updated checklist object (remaining items).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checklist_id": {"type": "string", "description": "ID of the parent checklist. Obtain from clickup_task_get (field: checklists[].id)."},
                    "item_id": {"type": "string", "description": "ID of the item to delete. Obtain from clickup_task_get (field: checklists[].items[].id)."}
                },
                "required": ["checklist_id", "item_id"]
            }
        },
        {
            "name": "clickup_user_get",
            "description": "Fetch a specific member of a ClickUp workspace. Returns id, username, email, role, and custom_role when set. Use clickup_member_list for task/list members; use clickup_whoami for the authenticated user.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "user_id": {"type": "integer", "description": "Numeric user ID. Obtain from clickup_member_list or clickup_workspace_list (field: members[].user.id)."}
                },
                "required": ["user_id"]
            }
        },
        {
            "name": "clickup_workspace_seats",
            "description": "Get the seat-usage breakdown for a ClickUp workspace — how many paid member seats, guest seats, and internal seats are used vs. available. Useful before inviting new users to confirm capacity. Returns an object with member/guest/internal seat counts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_workspace_plan",
            "description": "Get the current subscription plan of a ClickUp workspace (Free, Unlimited, Business, Business Plus, Enterprise), along with plan_name and plan_id. Some features (guests, audit logs, ACLs) require Enterprise. Returns the plan object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_tag_create",
            "description": "Define a new tag in a ClickUp space. Tags are space-scoped and must be created before they can be applied to tasks via clickup_task_add_tag. Note: create uses tag_fg/tag_bg, but clickup_tag_update uses fg_color/bg_color (API inconsistency). Returns an empty object on success; use clickup_tag_list to see the created tag.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the space to create the tag in. Obtain from clickup_space_list (field: id)."},
                    "name": {"type": "string", "description": "Tag name (e.g. 'blocked', 'priority'). Must be unique within the space."},
                    "tag_fg": {"type": "string", "description": "Text (foreground) hex colour including leading '#' (e.g. '#FFFFFF'). Omit for default."},
                    "tag_bg": {"type": "string", "description": "Pill (background) hex colour including leading '#' (e.g. '#FF0000'). Omit for default."}
                },
                "required": ["space_id", "name"]
            }
        },
        {
            "name": "clickup_tag_update",
            "description": "Rename a tag or change its colours within a ClickUp space. All tasks using the tag are automatically updated with the new name/colours. Note: update uses fg_color/bg_color whereas tag_create uses tag_fg/tag_bg (API inconsistency). Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the space containing the tag. Obtain from clickup_space_list (field: id)."},
                    "tag_name": {"type": "string", "description": "Current name of the tag to update. Obtain from clickup_tag_list (field: name)."},
                    "name": {"type": "string", "description": "New tag name. Omit to keep current name."},
                    "tag_fg": {"type": "string", "description": "New text (foreground) hex colour with leading '#'. Note: forwarded as fg_color to the API."},
                    "tag_bg": {"type": "string", "description": "New pill (background) hex colour with leading '#'. Note: forwarded as bg_color to the API."}
                },
                "required": ["space_id", "tag_name"]
            }
        },
        {
            "name": "clickup_tag_delete",
            "description": "Delete a tag from a ClickUp space. The tag is removed from every task that uses it (the tasks themselves are not affected). Destructive and irreversible. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the space containing the tag. Obtain from clickup_space_list (field: id)."},
                    "tag_name": {"type": "string", "description": "Name of the tag to delete. Obtain from clickup_tag_list (field: name)."}
                },
                "required": ["space_id", "tag_name"]
            }
        },
        {
            "name": "clickup_field_unset",
            "description": "Clear a custom field value on a ClickUp task — sets it back to empty/unset. The field definition on the list remains intact. Use clickup_field_set to assign a new value instead. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task. Obtain from clickup_task_list (field: id)."},
                    "field_id": {"type": "string", "description": "ID of the custom field to clear. Obtain from clickup_field_list (field: id) or clickup_task_get (field: custom_fields[].id)."}
                },
                "required": ["task_id", "field_id"]
            }
        },
        {
            "name": "clickup_attachment_list",
            "description": "List files attached to a ClickUp task — each attachment's id, title, size, mime type, url, and uploader. Extracts the attachments array from the Get Task response (ClickUp has no dedicated list endpoint). Use clickup_attachment_upload to add a new file. Returns an array of attachment objects.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "ID of the task whose attachments to list. Obtain from clickup_task_list (field: id)."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_shared_list",
            "description": "List every task, list, and folder that has been explicitly shared with the authenticated user from outside their default hierarchy (e.g. items shared by other workspace members). Useful for discovering items you have access to but don't own. Returns an object with shared tasks, lists, and folders arrays.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_group_list",
            "description": "List user groups (also called 'teams' in the ClickUp UI) in a workspace. A group is a named collection of users that can be @-mentioned or assigned as a unit. Returns an array of group objects (id, name, members).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "group_ids": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "Optional filter to return only these group IDs. Omit to return all groups in the workspace."
                    }
                },
                "required": []
            }
        },
        {
            "name": "clickup_group_create",
            "description": "Create a new user group ('team' in ClickUp's UI) in a workspace. Groups let you @-mention or assign multiple users as a unit. At least one initial member is required. Returns the created group object including its new id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "name": {"type": "string", "description": "Display name for the group (e.g. 'Frontend Engineers')."},
                    "member_ids": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "User IDs to add as initial members. Obtain from clickup_member_list or clickup_user_get (field: id)."
                    }
                },
                "required": ["name"]
            }
        },
        {
            "name": "clickup_group_update",
            "description": "Rename a user group and/or add/remove its members. All changes are applied in one call. Use clickup_group_list first to see current membership. Returns the updated group object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "group_id": {"type": "string", "description": "ID of the group to update. Obtain from clickup_group_list (field: id)."},
                    "name": {"type": "string", "description": "New display name. Omit to keep current name."},
                    "add_members": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "User IDs to add to the group (additive — does not replace current members)."
                    },
                    "rem_members": {
                        "type": "array",
                        "items": {"type": "integer"},
                        "description": "User IDs to remove from the group (no-op if not currently a member)."
                    }
                },
                "required": ["group_id"]
            }
        },
        {
            "name": "clickup_group_delete",
            "description": "Permanently delete a ClickUp user group. Destructive and irreversible — assignments and mentions that referenced the group remain as historical records, but the group can no longer be used going forward. The individual users are not affected. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "group_id": {"type": "string", "description": "ID of the group to delete. Obtain from clickup_group_list (field: id)."}
                },
                "required": ["group_id"]
            }
        },
        {
            "name": "clickup_role_list",
            "description": "List the custom roles defined in a ClickUp workspace (Member, Guest, Admin, Owner, plus any custom roles on Enterprise plans). Roles define baseline permissions assigned to users. Returns an array of role objects (id, name, members).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_guest_get",
            "description": "Fetch a specific guest user in a ClickUp workspace. Guests are external collaborators with limited access. Requires Enterprise plan. Returns the guest's user fields: id, username, email, role, and custom_role when set.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "guest_id": {"type": "integer", "description": "Numeric guest user ID. Obtain from clickup_guest_invite (returns the new guest) or the guest's entry in a shared-item's members list."}
                },
                "required": ["guest_id"]
            }
        },
        {
            "name": "clickup_task_time_in_status",
            "description": "Report how long a task has spent in each status since creation (e.g. 3 days in 'open', 1 day in 'in review'). Useful for cycle-time analysis. Returns current_status and status_history entries; total_time.by_minute is a duration in minutes and total_time.since is a Unix timestamp in milliseconds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task. Obtain from clickup_task_list (field: id) or clickup_task_search."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_task_move",
            "description": "Move a task to a different list (change home list)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "Task ID"},
                    "list_id": {"type": "string", "description": "Destination list ID"},
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "status_mappings": {
                        "type": "array",
                        "description": "Map statuses of the current list to the destination list. Required by ClickUp when the task's current status does not exist in the new list.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "source_status_id": {"type": "string", "description": "Status ID in the task's current list."},
                                "destination_status_id": {"type": "string", "description": "Matching status ID in the destination list."}
                            },
                            "required": ["source_status_id", "destination_status_id"]
                        }
                    },
                    "move_custom_fields": {"type": "boolean", "description": "true = add the current list's Custom Fields to the destination list."},
                    "custom_fields_to_move": {"type": "array", "items": {"type": ["string", "integer"]}, "description": "Only move these Custom Field IDs (implies move_custom_fields)."}
                },
                "required": ["task_id", "list_id"]
            }
        },
        {
            "name": "clickup_task_set_estimate",
            "description": "Set a time estimate on a ClickUp task. If user_id is provided, sets a per-user estimate (additive, Business plan+). If user_id is omitted, sets the total task-level estimate (compatible with all plans). Estimates are in milliseconds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task. Obtain from clickup_task_list (field: id)."},
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "user_id": {"type": ["integer", "string"], "description": "Numeric ID of the user whose estimate to set, or \"unassigned\" for the unassigned bucket. Omit to set task-level estimate."},
                    "time_estimate": {"type": "integer", "description": "Estimated effort in milliseconds (e.g. 3600000 = 1 hour, 28800000 = 8 hours)."}
                },
                "required": ["task_id", "time_estimate"]
            }
        },
        {
            "name": "clickup_task_replace_estimates",
            "description": "Replace the full set of per-user time estimates on a task. The request body is an array; any user not in the array has their estimate removed. To set one user's estimate without disturbing others, use clickup_task_set_estimate instead. Body shape per ClickUp's spec: [{assignee, time}]. Requires Business plan for multiple owners.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "Task ID. Custom task IDs (PROJ-42) are auto-detected."},
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "estimates": {
                        "type": "array",
                        "description": "Full set of per-user estimates to replace with. Every assignee not present here will have their estimate removed. At least one entry required.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "assignee": {"description": "User ID (integer) or the literal string 'unassigned'."},
                                "time": {"type": "integer", "description": "Time estimate in milliseconds (>= 0)."}
                            },
                            "required": ["assignee", "time"]
                        }
                    }
                },
                "required": ["task_id", "estimates"]
            }
        },
        {
            "name": "clickup_auth_check",
            "description": "Verify that the configured ClickUp API token is valid by hitting the /user endpoint. Returns an ok:true result if the token is accepted, or an error if it's missing, malformed, expired, or revoked. Use clickup_whoami instead to also get the authenticated user's profile.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "required": []
            }
        },
        {
            "name": "clickup_checklist_update",
            "description": "Rename a checklist or change its position among the task's checklists. Does not affect the checklist's items — use clickup_checklist_update_item / add_item / delete_item for those. Returns the updated checklist object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "checklist_id": {"type": "string", "description": "ID of the checklist to update. Obtain from clickup_task_get (field: checklists[].id)."},
                    "name": {"type": "string", "description": "New display name for the checklist. Omit to keep current name."},
                    "position": {"type": "integer", "description": "Zero-indexed position among the task's checklists (0 = first). Omit to keep current position."}
                },
                "required": ["checklist_id"]
            }
        },
        {
            "name": "clickup_comment_replies",
            "description": "List the threaded replies attached to a top-level ClickUp comment, newest first. Returns a compact array of reply objects (id, comment_text, user, date). Pass `start`/`start_id`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. Use clickup_comment_reply to post a new reply to the thread.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "comment_id": {"type": "string", "description": "ID of the parent comment. Obtain from clickup_comment_list (field: id)."},
                    "start": {"type": "integer", "description": "Unix millisecond timestamp of the boundary reply — pass the previous response's `pagination.next_start`. Required as a pair with `start_id`. Omit for the first page."},
                    "start_id": {"type": "string", "description": "Reply ID matching the `start` timestamp — pass the previous response's `pagination.next_start_id`. Required as a pair with `start`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until the server returns a short page (< 25 items) or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["comment_id"]
            }
        },
        {
            "name": "clickup_comment_reply",
            "description": "Post a threaded reply under an existing ClickUp comment. Replies appear indented beneath the parent comment. Returns the created reply object including its new id. For a top-level comment, use clickup_comment_create instead.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "comment_id": {"type": "string", "description": "ID of the parent comment to reply to. Obtain from clickup_comment_list (field: id)."},
                    "text": {"type": "string", "description": "Reply body. To ping someone, write `@Display Name` (exact ClickUp username) or `<@user_id>`; these resolve to real tag ops. Unresolved @tokens stay plain text and notify nobody. Markdown is NOT rendered by ClickUp's v2 comment API unless markdown is true; without it, markdown syntax is stored as literal text."},
                    "markdown": {"type": "boolean", "description": "true = parse `text` as markdown and submit ClickUp rich formatting (bold/italic/code/links, lists, code blocks; headings render bold, blockquotes indent, unsupported constructs degrade to plain text). false or omitted = literal text."},
                    "link_preview": {"type": "string", "enum": ["inline", "card"], "description": "Turn bare HTTP(S) URLs in text into inline link mentions or preview cards. Works with or without markdown; Markdown links, images, code and mentions stay unchanged."},
                    "assignee": {"type": "integer", "description": "Optional user ID to assign the reply to — they receive a notification. Obtain from clickup_member_list."},
                    "notify_all": {"type": "boolean", "description": "true = also notify the reply's creator (watchers and assignees are always notified). Defaults to false."}
                },
                "required": ["comment_id", "text"]
            }
        },
        {
            "name": "clickup_chat_channel_list",
            "description": "List all ClickUp Chat channels in a workspace that the authenticated user can see. Returns a compact array of channel objects (id, name, type). Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. Use clickup_chat_channel_create to create new channels.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "include_closed": {"type": "boolean", "description": "true = include archived/closed channels in the result; false or omitted = only active channels."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_chat_channel_followers",
            "description": "List the users who follow (receive notifications from) a ClickUp Chat channel. Followers are a subset of members — a member may or may not be a follower. Returns a compact array of user objects (id, name, username, email). Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "channel_id": {"type": "string", "description": "ID of the channel. Obtain from clickup_chat_channel_list (field: id)."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["channel_id"]
            }
        },
        {
            "name": "clickup_chat_channel_members",
            "description": "List the users who are members of a ClickUp Chat channel (can read and post). For notification-receivers only use clickup_chat_channel_followers. Returns a compact array of user objects (id, name, username, email). Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "channel_id": {"type": "string", "description": "ID of the channel. Obtain from clickup_chat_channel_list (field: id)."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["channel_id"]
            }
        },
        {
            "name": "clickup_chat_message_update",
            "description": "Edit the body of an existing ClickUp Chat message. Only the author (or a workspace admin) can edit a message; others will get a 403. The supplied text replaces the existing body entirely. Returns the updated message object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the message to edit. Obtain from clickup_chat_message_list (field: id) or clickup_chat_reply_list."},
                    "text": {"type": "string", "description": "Replacement body for the message. Markdown, emoji, and @mentions supported. Overwrites the existing body entirely."}
                },
                "required": ["message_id", "text"]
            }
        },
        {
            "name": "clickup_chat_reaction_list",
            "description": "List the emoji reactions on a ClickUp Chat message — each entry carries the reaction (emoji), the user who reacted, and the timestamp. Returns a compact array (reaction, user, date). Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the message whose reactions to list. Obtain from clickup_chat_message_list (field: id)."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["message_id"]
            }
        },
        {
            "name": "clickup_chat_reaction_add",
            "description": "Add an emoji reaction from the authenticated user to a ClickUp Chat message. If the user has already reacted with the same emoji, the call is a no-op. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the message to react to. Obtain from clickup_chat_message_list (field: id) or clickup_chat_reply_list."},
                    "emoji": {"type": "string", "description": "Unicode emoji character to add (e.g. '👍', '🎉', '❤️'). Custom Slack-style shortcodes (':+1:') are not supported — use the raw emoji character."}
                },
                "required": ["message_id", "emoji"]
            }
        },
        {
            "name": "clickup_chat_reaction_remove",
            "description": "Remove the authenticated user's emoji reaction from a ClickUp Chat message. Only removes your own reaction — other users' reactions of the same emoji are preserved. No-op if you haven't reacted with the given emoji. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the message. Obtain from clickup_chat_message_list (field: id)."},
                    "emoji": {"type": "string", "description": "The Unicode emoji character to remove (e.g. '👍'). Must match the exact emoji you reacted with."}
                },
                "required": ["message_id", "emoji"]
            }
        },
        {
            "name": "clickup_chat_reply_list",
            "description": "List the threaded replies attached to a top-level ClickUp Chat message, oldest first. Returns a compact array of reply objects. Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. Use clickup_chat_reply_send to post a new reply.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the parent message. Obtain from clickup_chat_message_list (field: id)."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["message_id"]
            }
        },
        {
            "name": "clickup_chat_reply_send",
            "description": "Post a threaded reply beneath an existing ClickUp Chat message. The reply appears in the message's thread panel. Returns the created reply object. Use clickup_chat_message_send for new top-level messages.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the parent message to reply to. Obtain from clickup_chat_message_list (field: id)."},
                    "text": {"type": "string", "description": "Reply body. Markdown, emoji, and @mentions supported."},
                    "type": {"type": "string", "enum": ["message", "post"], "description": "Message type. Defaults to message."}
                },
                "required": ["message_id", "text"]
            }
        },
        {
            "name": "clickup_chat_tagged_users",
            "description": "List the users explicitly @-mentioned (tagged) in a ClickUp Chat message body. Useful for reading who a message was addressed to. Returns a compact array of user objects (id, name, username, email). Pass `cursor`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "message_id": {"type": "string", "description": "ID of the message. Obtain from clickup_chat_message_list (field: id)."},
                    "cursor": {"type": "string", "description": "Opaque pagination cursor from a previous response's `pagination.next_cursor`. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages until next_cursor is empty or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["message_id"]
            }
        },
        {
            "name": "clickup_time_current",
            "description": "Get the currently running time tracking entry",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_time_tags",
            "description": "List all time entry tags for a workspace",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_time_add_tags",
            "description": "Apply one or more tags to one or more time tracking entries in a single call. Tags are created automatically if they don't yet exist in the workspace's time-entry tag set. Use clickup_time_tags to list existing tags. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "entry_ids": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "IDs of the time entries to tag. Obtain from clickup_time_list (field: id)."
                    },
                    "tag_names": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Tag names to apply (at least one). Created if they don't exist in the workspace's tag set."
                    },
                    "tag_fg": {"type": "string", "description": "Foreground colour as a hex string (e.g. #FFFFFF), applied to every tag. Optional: when tag_fg or tag_bg is missing, the workspace's tags are read and an existing tag keeps its colour (name matched exactly, then case-insensitively), else #FFFFFF / #000000 is used."},
                    "tag_bg": {"type": "string", "description": "Background colour as a hex string (e.g. #000000), applied to every tag. Optional."}
                },
                "required": ["entry_ids", "tag_names"]
            }
        },
        {
            "name": "clickup_time_remove_tags",
            "description": "Detach one or more tags from one or more time tracking entries in a single call. The tag definitions themselves remain in the workspace. No-op for entries not currently carrying the tag. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "entry_ids": {
                        "type": "array",
                        "items": {"type": ["string", "integer"]},
                        "description": "IDs of the time entries to untag. Obtain from clickup_time_list (field: id)."
                    },
                    "tag_names": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Tag names to remove. Obtain from clickup_time_tags (field: name)."
                    }
                },
                "required": ["entry_ids", "tag_names"]
            }
        },
        {
            "name": "clickup_time_rename_tag",
            "description": "Rename a time-entry tag across the entire workspace. All historical time entries carrying the old name are updated. ClickUp's spec requires the new background and foreground hex colours on every rename call (pass the existing values if you don't want to change them). Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "name": {"type": "string", "description": "Current name of the tag to rename. Obtain from clickup_time_tags (field: name)."},
                    "new_name": {"type": "string", "description": "Replacement name for the tag. Must not collide with an existing time-entry tag."},
                    "tag_bg": {"type": "string", "description": "Required. New background colour as a hex string (e.g. #000000). Pass the existing value to leave the colour unchanged."},
                    "tag_fg": {"type": "string", "description": "Required. New foreground colour as a hex string (e.g. #FFFFFF). Pass the existing value to leave the colour unchanged."}
                },
                "required": ["name", "new_name", "tag_bg", "tag_fg"]
            }
        },
        {
            "name": "clickup_time_history",
            "description": "Fetch the audit history of edits made to a time tracking entry — every start/duration/description/billable change, the user who made it, and when. Useful for auditing. Returns an array of history event objects.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "timer_id": {"type": "string", "description": "ID of the time entry. Obtain from clickup_time_list (field: id)."}
                },
                "required": ["timer_id"]
            }
        },
        {
            "name": "clickup_guest_invite",
            "description": "Invite a new external guest user to a ClickUp workspace by email. Guests have limited access and don't consume paid member seats (they use guest seats). The invitation email is sent automatically; the guest must accept before they can log in. Share specific items with them via clickup_guest_share_task / _share_list / _share_folder. Requires Enterprise plan. Returns the invited user (id, username, email, role, custom_role when set), or {invited, note} when the invitee cannot be identified in ClickUp's response.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "email": {"type": "string", "description": "Email address to send the invitation to. Must be a valid email that isn't already a member or guest of the workspace."},
                    "can_edit_tags": {"type": "boolean", "description": "true = allow the guest to create/rename/delete tags on items shared with them; false or omitted = tag management denied."},
                    "can_see_time_spent": {"type": "boolean", "description": "true = allow the guest to see time-tracking data on shared tasks; false or omitted = hidden."},
                    "can_create_views": {"type": "boolean", "description": "true = allow the guest to create their own saved views on shared items; false or omitted = cannot create views."},
                    "custom_role_id": {"type": "integer", "description": "ID of a custom role to assign. Obtain from clickup_role_list (field: id). Omit to keep the default role."}
                },
                "required": ["email"]
            }
        },
        {
            "name": "clickup_guest_update",
            "description": "Update a ClickUp guest's workspace-wide capability flags (edit tags, see time spent, create views). Does not change which items are shared with them — use clickup_guest_share_* / _unshare_* for that. Requires Enterprise plan. Returns the updated guest object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "guest_id": {"type": "integer", "description": "Numeric guest user ID. Obtain from clickup_guest_get or from clickup_guest_invite (response.id)."},
                    "can_edit_tags": {"type": "boolean", "description": "true = allow the guest to manage tags on shared items; false = deny. Omit to keep current value."},
                    "can_see_time_spent": {"type": "boolean", "description": "true = guest can see time-tracking on shared tasks; false = hidden. Omit to keep current value."},
                    "can_create_views": {"type": "boolean", "description": "true = guest can create saved views; false = cannot. Omit to keep current value."},
                    "custom_role_id": {"type": "integer", "description": "ID of a custom role to assign. Obtain from clickup_role_list (field: id). Omit to keep the current role."}
                },
                "required": ["guest_id"]
            }
        },
        {
            "name": "clickup_guest_remove",
            "description": "Permanently revoke a guest user's access to a ClickUp workspace. All share-records for the guest are deleted and they can no longer log in. Destructive and irreversible — to re-invite, use clickup_guest_invite (a new guest_id will be assigned). Requires Enterprise plan. Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "guest_id": {"type": "integer", "description": "Numeric guest user ID to remove. Obtain from clickup_guest_get or clickup_guest_invite. All their shared-item access is revoked."}
                },
                "required": ["guest_id"]
            }
        },
        {
            "name": "clickup_guest_share_task",
            "description": "Grant a ClickUp guest user access to a single task at a specified permission level. Scopes strictly to that task — subtasks and the parent list are not shared. Use clickup_guest_unshare_task to revoke. Requires Enterprise plan. Returns the updated guest object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID, used only for custom task IDs. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "ID of the task to share (regular, CU-prefixed, or custom like PROJ-42). Obtain from clickup_task_list (field: id) or clickup_task_search."},
                    "guest_id": {"type": "integer", "description": "Numeric ID of the guest user. Obtain from clickup_guest_get or clickup_guest_invite (response.id)."},
                    "permission": {"type": "string", "description": "Access level: 'read' (view only), 'comment' (view + comment), 'create' (comment + create subtasks), 'edit' (full edit rights on this task)."}
                },
                "required": ["task_id", "guest_id", "permission"]
            }
        },
        {
            "name": "clickup_guest_unshare_task",
            "description": "Revoke a guest's access to a task",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID, used only for custom task IDs. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "Task ID (regular, CU-prefixed, or custom like PROJ-42)."},
                    "guest_id": {"type": "integer", "description": "Guest user ID"}
                },
                "required": ["task_id", "guest_id"]
            }
        },
        {
            "name": "clickup_guest_share_list",
            "description": "Grant a ClickUp guest user access to a specific list at a chosen permission level. Guests are external collaborators (not paid workspace seats); this is how you scope what a guest can see/do. To revoke access later use clickup_guest_unshare_list. Requires Enterprise plan. Returns the updated guest object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list to share. Obtain from clickup_list_list (field: id)."},
                    "guest_id": {"type": "integer", "description": "Numeric ID of the guest user. Obtain from clickup_guest_get or the response of clickup_guest_invite."},
                    "permission": {"type": "string", "description": "Access level: 'read' (view only), 'comment' (view + comment), 'create' (comment + create tasks), 'edit' (full edit rights on existing items)."}
                },
                "required": ["list_id", "guest_id", "permission"]
            }
        },
        {
            "name": "clickup_guest_unshare_list",
            "description": "Revoke a guest user's access to a specific list. The guest keeps any separate task-level or folder-level grants they may also have. Destructive in that the guest immediately loses access, but the guest account itself remains — re-share with clickup_guest_share_list. Requires Enterprise plan. Returns the updated guest object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list whose access to revoke. Obtain from clickup_list_list (field: id)."},
                    "guest_id": {"type": "integer", "description": "Numeric guest user ID. Obtain from clickup_guest_get or clickup_guest_invite."}
                },
                "required": ["list_id", "guest_id"]
            }
        },
        {
            "name": "clickup_guest_share_folder",
            "description": "Grant a ClickUp guest user access to an entire folder — including all its lists and tasks — at a specified permission level. Use clickup_guest_share_list or _share_task for narrower scope. Use clickup_guest_unshare_folder to revoke. Requires Enterprise plan. Returns the updated guest object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the folder to share. Obtain from clickup_folder_list (field: id). All descendant lists and tasks are accessible via this grant."},
                    "guest_id": {"type": "integer", "description": "Numeric ID of the guest user. Obtain from clickup_guest_get or clickup_guest_invite (response.id)."},
                    "permission": {"type": "string", "description": "Access level applied to every descendant: 'read' (view only), 'comment' (view + comment), 'create' (comment + create tasks), 'edit' (full edit rights)."}
                },
                "required": ["folder_id", "guest_id", "permission"]
            }
        },
        {
            "name": "clickup_guest_unshare_folder",
            "description": "Revoke a guest user's access to a folder (and, cascading, to every list and task under it granted via the folder). Separate list-level or task-level grants are preserved. Re-share later with clickup_guest_share_folder. Requires Enterprise plan. Returns the updated guest object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the folder whose access to revoke. Obtain from clickup_folder_list (field: id)."},
                    "guest_id": {"type": "integer", "description": "Numeric guest user ID. Obtain from clickup_guest_get or clickup_guest_invite."}
                },
                "required": ["folder_id", "guest_id"]
            }
        },
        {
            "name": "clickup_user_invite",
            "description": "Invite a new paid member to a ClickUp workspace by email. Consumes a member seat (see clickup_workspace_seats for availability). For external collaborators who shouldn't have full access, use clickup_guest_invite instead. Returns the invited user (id, username, email, role, custom_role when set), or {invited, note} when the invitee cannot be identified in ClickUp's response.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "email": {"type": "string", "description": "Email address to send the invitation to. Must be a valid email not already a member or guest of the workspace."},
                    "admin": {"type": "boolean", "description": "true = grant the Admin role (can manage settings, billing, users); false or omitted = standard Member role."},
                    "custom_role_id": {"type": "integer", "description": "ID of a custom role to assign. Obtain from clickup_role_list (field: id). Omit to keep the default role."}
                },
                "required": ["email"]
            }
        },
        {
            "name": "clickup_user_update",
            "description": "Update a ClickUp workspace member's username and/or admin role. Unless username, admin and custom_role_id are all given, reads the member first (one extra GET) and re-sends the values not changed, since ClickUp requires all three (a carried-over custom role is dropped when admin differs from the current state); errors with nothing to update when no field is given. Only the authenticated user (if self) or a workspace admin can call this. To change per-item permissions use role-based or share endpoints instead. Returns the updated user object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "user_id": {"type": "integer", "description": "Numeric user ID to update. Obtain from clickup_member_list or clickup_user_get (field: id)."},
                    "username": {"type": "string", "description": "New display name. Omit to keep current username."},
                    "admin": {"type": "boolean", "description": "true = grant Admin role, false = revoke Admin (revert to Member). Omit to keep current role."},
                    "custom_role_id": {"type": "integer", "description": "ID of a custom role to assign. Obtain from clickup_role_list (field: id). Omit to keep the current role."}
                },
                "required": ["user_id"]
            }
        },
        {
            "name": "clickup_user_remove",
            "description": "Remove a member from a ClickUp workspace, freeing their paid seat. Destructive — their assignments and comments are preserved as historical records but they lose access immediately. To re-add, use clickup_user_invite (a new invitation will be sent). Returns an empty object on success.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "user_id": {"type": "integer", "description": "Numeric user ID to remove. Obtain from clickup_member_list (field: id). Cannot remove the workspace Owner."}
                },
                "required": ["user_id"]
            }
        },
        {
            "name": "clickup_template_apply_task",
            "description": "Create a new task in a list by instantiating a saved task template. The new task inherits the template's description, checklists, subtasks, custom fields, etc., but uses the supplied name. Use clickup_template_list to discover templates. Returns the created task object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "list_id": {"type": "string", "description": "ID of the list to create the task in. Obtain from clickup_list_list (field: id)."},
                    "template_id": {"type": "string", "description": "ID of the task template to instantiate. Obtain from clickup_template_list (field: id)."},
                    "name": {"type": "string", "description": "Name for the newly-created task. Overrides the template's default name."}
                },
                "required": ["list_id", "template_id", "name"]
            }
        },
        {
            "name": "clickup_template_apply_list",
            "description": "Create a list from a list template in a folder or space",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "template_id": {"type": "string", "description": "Template ID"},
                    "name": {"type": "string", "description": "New list name"},
                    "folder_id": {"type": "string", "description": "Folder ID (mutually exclusive with space_id)"},
                    "space_id": {"type": "string", "description": "Space ID (mutually exclusive with folder_id)"}
                },
                "required": ["template_id", "name"]
            }
        },
        {
            "name": "clickup_template_apply_folder",
            "description": "Create a new folder in a space by instantiating a saved folder template. The new folder inherits the template's list structure, statuses, default fields, and other presets, using the supplied name. Use clickup_template_list to discover templates. Returns the created folder object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space_id": {"type": "string", "description": "ID of the parent space. Obtain from clickup_space_list (field: id)."},
                    "template_id": {"type": "string", "description": "ID of the folder template to instantiate. Obtain from clickup_template_list (field: id)."},
                    "name": {"type": "string", "description": "Name for the newly-created folder. Must be unique within the parent space."}
                },
                "required": ["space_id", "template_id", "name"]
            }
        },
        {
            "name": "clickup_attachment_upload",
            "description": "Upload a local file as an attachment on a ClickUp task. The file is read from disk, posted as multipart/form-data, and stored on ClickUp's CDN. Use clickup_attachment_list to see attachments afterward. Returns the created attachment object (id, title, size, url).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "ID of the task to attach the file to. Obtain from clickup_task_list (field: id)."},
                    "file_path": {"type": "string", "description": "Absolute path to a readable file on the server running this MCP. The filename (basename) is used as the attachment title; size limits apply per workspace plan."}
                },
                "required": ["task_id", "file_path"]
            }
        },
        {
            "name": "clickup_task_type_list",
            "description": "List the custom task types (ClickUp 'Custom Items' — e.g. Bug, Epic, Feature) defined at the workspace level. Each has an id, name, and icon and can be chosen when creating tasks. Returns an array of custom item type objects.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_doc_get_page",
            "description": "Fetch a single page from a ClickUp doc including its full markdown content, title, subtitle, and parent-page link. Use clickup_doc_pages to list all pages in a doc first. Returns the page object with content.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "doc_id": {"type": "string", "description": "ID of the parent doc. Obtain from clickup_doc_list (field: id)."},
                    "page_id": {"type": "string", "description": "ID of the page to fetch. Obtain from clickup_doc_pages (field: id)."}
                },
                "required": ["doc_id", "page_id"]
            }
        },
        {
            "name": "clickup_audit_log_query",
            "description": "Query the ClickUp audit log (who did what, when) for a workspace. Requires Enterprise plan. Uses body-based pagination — pagination state lives inside the POST body. Returns a compact array of event objects (id, eventType, eventStatus, userId, eventTime; plus timestamp/createdAt/date when the event carries its time there). Verified against ClickUp's published v3 spec with mocks, not a live Enterprise workspace; the spec documents no response schema, so the event array is read from data, events, auditLogs, audit_logs, logs or a bare array. Pass `page_rows`/`page_timestamp`/`page_direction`/`limit`/`all` to paginate — when any pagination arg is provided, the response becomes `{items, pagination}` instead of a bare array. With `all=true` the helper walks pages in the chosen direction until the server returns an empty last page or limit is reached; with no page_direction it pages as `before` and sends that whenever any pagination arg is given. Each page is sorted into walk order (newest first for before, oldest first for after), rows already returned are dropped (by id, else whole value), and the next pageTimestamp is the last row's time; `next_page_timestamp` is always the time of the last item returned, so resuming skips nothing. A full page with no readable event time, or a full page of events all at the boundary millisecond, stops with has_more and truncated true and a `note`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "applicability": {"type": "string", "enum": ["auth-and-security", "custom-fields", "hierarchy-activity", "user-activity", "agent-settings-activity", "other-activity"], "description": "Required. Log category; most use cases want auth-and-security."},
                    "event_type": {"type": "string", "description": "Optional event type filter in upper snake case, e.g. USER_LOGIN, ROLE_CHANGE, TASK_CREATED, TASK_STATUS_CHANGED. Maps to filter.eventType."},
                    "event_status": {"type": "string", "enum": ["success", "failed", "warn", "skipped", "started", "completed", "error", "system_error"], "description": "Optional event status filter. Maps to filter.eventStatus."},
                    "user_id": {
                        "type": ["array", "string", "integer"],
                        "items": {"type": ["string", "integer"]},
                        "description": "Optional list of user IDs to filter on (a single ID is accepted; numbers are sent as strings). Maps to filter.userId."
                    },
                    "user_email": {
                        "type": ["array", "string"],
                        "items": {"type": "string"},
                        "description": "Optional list of user emails to filter on (a single email is accepted). Maps to filter.userEmail."
                    },
                    "start_time": {"type": "integer", "description": "Inclusive lower bound as a Unix timestamp in milliseconds. Maps to filter.startTime."},
                    "end_time": {"type": "integer", "description": "Inclusive upper bound as a Unix timestamp in milliseconds. Maps to filter.endTime."},
                    "page_rows": {"type": "integer", "minimum": 1, "description": "Pagination page size. Maps to pagination.pageRows."},
                    "page_timestamp": {"type": "integer", "description": "Boundary timestamp (Unix ms) — pass the previous response's `pagination.next_page_timestamp` to continue. Maps to pagination.pageTimestamp. Omit for the first page."},
                    "page_direction": {"type": "string", "enum": ["before", "after"], "description": "Direction to walk relative to `page_timestamp`: before for older events (the usual choice), after for newer. Maps to pagination.pageDirection."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = auto-fetch pages in the chosen direction until the server returns an empty page or limit is reached (hard cap 100 pages); false or omitted = fetch one page only."}
                },
                "required": ["applicability"]
            }
        },
        {
            "name": "clickup_acl_update",
            "description": "Change the privacy (ACL) of a ClickUp hierarchy object — toggle private/public and grant or revoke per-user/per-group access. Uses the v3 ACL endpoint. Requires Enterprise plan. Body shape per ClickUp's OpenAPI spec: { private?: bool, entries?: [{kind, id, permission_level?}] }.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Obtain from clickup_workspace_list (field: id). Omit to use the default workspace from config."},
                    "object_type": {"type": "string", "description": "Type of object to change: 'space', 'folder', or 'list'."},
                    "object_id": {"type": "string", "description": "ID of the space/folder/list. Obtain from the matching list endpoint (clickup_space_list, clickup_folder_list, or clickup_list_list)."},
                    "private": {"type": "boolean", "description": "true = make the object private (only explicit members see it); false = make it public (visible to the whole workspace). Omit to leave unchanged."},
                    "entries": {
                        "type": "array",
                        "description": "Grant or revoke per-principal access. Each entry: {kind: 'user'|'group', id: string, permission_level?: integer}. permission_level enum: 1=read, 3=comment, 4=edit, 5=create; pass null to revoke. Maps directly to ClickUp's `entries` array per the v3 spec.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["user", "group"], "description": "Principal type."},
                                "id": {"type": "string", "description": "User ID (for kind='user') or user-group ID (for kind='group')."},
                                "permission_level": {"type": ["integer", "null"], "enum": [1, 3, 4, 5, null], "description": "1=read, 3=comment, 4=edit, 5=create. Pass null to revoke access. Defaults to read (1) if omitted on a grant."}
                            },
                            "required": ["kind", "id"]
                        }
                    }
                },
                "required": ["object_type", "object_id"]
            }
        },
        {
            "name": "clickup_api",
            "description": "Raw ClickUp API request — escape hatch for endpoints or request shapes no other tool covers. Uses the server's token, timeout and retry policy (only GETs are retried after a 5xx). Returns the raw JSON response (not compacted). Classed destructive (it can send any method), so the read and safe profiles (and --read-only) do not expose it; --exclude-tools/--exclude-groups only drop it when clickup_api or the api group is listed. Under a dry-run server non-GET requests are returned as a plan and not sent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "method": {"type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE"], "description": "HTTP method."},
                    "path": {"type": "string", "description": "Path relative to the API base, starting with /v2/ or /api/v3/ (e.g. '/v2/team', '/api/v3/workspaces/123/docs'). Absolute URLs, query strings and '..' segments are rejected; pass query parameters in `query`."},
                    "query": {"type": "object", "description": "Query parameters as {key: value}. Values are percent-encoded; an array value repeats the key (use keys like 'statuses[]' where ClickUp expects them).", "additionalProperties": true},
                    "body": {"type": ["object", "array"], "description": "JSON request body (object or array). Not allowed with GET."}
                },
                "required": ["method", "path"]
            }
        },
        {
            "name": "clickup_auth_oauth_token",
            "description": "Exchange an OAuth authorization code (from the OAuth redirect URL) for a ClickUp access token via POST /v2/oauth/token. The request is authenticated by the app's client id/secret, not by the configured API token (none is sent). Returns {access_token}. Apps using a personal API token never need this.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "client_id": {"type": "string", "description": "OAuth app client ID."},
                    "client_secret": {"type": "string", "description": "OAuth app client secret. Never echoed back."},
                    "code": {"type": "string", "description": "Authorization code given in the OAuth redirect URL."}
                },
                "required": ["client_id", "client_secret", "code"]
            }
        },
        {
            "name": "clickup_folder_move",
            "description": "Move a ClickUp folder: nest it inside another folder (parent_folder_id, needs workspace subfolder support) or make it a top-level folder of another space (space_id). Lists and tasks move with it. Pass exactly one of parent_folder_id/space_id (or only position to reorder). Returns ClickUp's response.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {"type": "string", "description": "ID of the folder to move. Obtain from clickup_folder_list (field: id)."},
                    "parent_folder_id": {"type": "string", "description": "Destination folder to nest this folder inside. Mutually exclusive with space_id."},
                    "space_id": {"type": "string", "description": "Destination space; the folder becomes top-level there. Mutually exclusive with parent_folder_id."},
                    "position": {"type": "integer", "minimum": 0, "description": "Position among siblings in the destination. Defaults to the top when omitted."},
                    "custom_type_map": {"type": "object", "additionalProperties": {"type": "integer"}, "description": "Map of task type IDs used in the folder to the task type IDs to use after the move, e.g. {\"1001\": 1002}. Required when a task type in the folder is unavailable at the destination."}
                },
                "required": ["folder_id"]
            }
        },
        {
            "name": "clickup_task_merge",
            "description": "Merge one or more source tasks into a target task (POST /v2/task/{task_id}/merge). The source tasks are merged into the target and removed. Custom task IDs are not supported by this endpoint; pass regular ids. Returns a confirmation message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": {"type": "string", "description": "Target task that the sources are merged into. Regular task id (not a custom id)."},
                    "source_task_ids": {"type": "array", "items": {"type": ["string", "integer"]}, "minItems": 1, "description": "Task ids to merge into the target. Regular task ids (not custom ids)."}
                },
                "required": ["task_id", "source_task_ids"]
            }
        },
        {
            "name": "clickup_task_time_list",
            "description": "List the time tracked on a task via ClickUp's legacy task time endpoint (GET /v2/task/{task_id}/time). Returns one compact row per tracked interval (id, user, user_id, start, end, time, source, date_added). For workspace-wide time entries prefer clickup_time_list.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID, used only for custom task IDs. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "Task ID (regular, CU-prefixed, or custom like PROJ-42)."}
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "clickup_task_time_add",
            "description": "Track time on a task via ClickUp's legacy endpoint (POST /v2/task/{task_id}/time). start/end are Unix ms; time is the total in ms and defaults to end - start. Returns the new interval id. For new integrations prefer clickup_time_create.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID, used only for custom task IDs. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "Task ID (regular, CU-prefixed, or custom like PROJ-42)."},
                    "start": {"type": "integer", "description": "Interval start, Unix ms."},
                    "end": {"type": "integer", "description": "Interval end, Unix ms."},
                    "time": {"type": "integer", "minimum": 0, "description": "Total time in ms. Defaults to end - start."}
                },
                "required": ["task_id", "start", "end"]
            }
        },
        {
            "name": "clickup_task_time_update",
            "description": "Edit a legacy tracked-time interval on a task (PUT /v2/task/{task_id}/time/{interval_id}). start/end are Unix ms; time is the total in ms and defaults to end - start. Returns a confirmation message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID, used only for custom task IDs. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "Task ID (regular, CU-prefixed, or custom like PROJ-42)."},
                    "interval_id": {"type": "string", "description": "Interval ID. Obtain from clickup_task_time_list (field: id)."},
                    "start": {"type": "integer", "description": "Interval start, Unix ms."},
                    "end": {"type": "integer", "description": "Interval end, Unix ms."},
                    "time": {"type": "integer", "minimum": 0, "description": "Total time in ms. Defaults to end - start."}
                },
                "required": ["task_id", "interval_id", "start", "end"]
            }
        },
        {
            "name": "clickup_task_time_delete",
            "description": "Delete a legacy tracked-time interval from a task (DELETE /v2/task/{task_id}/time/{interval_id}). Returns a confirmation message.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID, used only for custom task IDs. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "Task ID (regular, CU-prefixed, or custom like PROJ-42)."},
                    "interval_id": {"type": "string", "description": "Interval ID. Obtain from clickup_task_time_list (field: id)."}
                },
                "required": ["task_id", "interval_id"]
            }
        },
        {
            "name": "clickup_chat_channel_create_location",
            "description": "Create a ClickUp Chat channel attached to a space, folder or list (POST /v3/workspaces/{id}/chat/channels/location). If that location already has a channel, ClickUp returns the existing one. Returns the channel object.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "location_type": {"type": "string", "enum": ["space", "folder", "list"], "description": "Kind of hierarchy entity the channel belongs to."},
                    "location_id": {"type": "string", "description": "ID of the space, folder or list."},
                    "topic": {"type": "string", "description": "Optional channel topic."},
                    "description": {"type": "string", "description": "Optional channel description."},
                    "visibility": {"type": "string", "enum": ["PUBLIC", "PRIVATE"], "description": "Channel visibility. ClickUp defaults to PUBLIC."},
                    "user_ids": {"type": "array", "items": {"type": ["string", "integer"]}, "maxItems": 100, "uniqueItems": true, "description": "Optional user IDs to add (up to 100)."}
                },
                "required": ["location_type", "location_id"]
            }
        },
        {
            "name": "clickup_attachment_entity_list",
            "description": "List attachments of a task or a File-type custom field via ClickUp's v3 attachments endpoint (cursor-paginated). Pass exactly one of task_id or custom_field_id. Tasks are addressed with entity type `tasks` (the spec's `attachments` value 404s on the live API). Returns a compact array (id, title, extension, size, url); pass cursor/limit/all to paginate, which wraps the response as {items, pagination}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "Task whose attachments to list (regular task id; custom ids are not supported by v3). Mutually exclusive with custom_field_id."},
                    "custom_field_id": {"type": "string", "description": "File-type custom field whose attachments to list. Mutually exclusive with task_id."},
                    "cursor": {"type": "string", "description": "Opaque cursor from a previous response's pagination.next_cursor. Omit for the first page."},
                    "limit": {"type": "integer", "minimum": 1, "description": "Cap total items returned. With all=true this caps across pages; otherwise it caps the single page."},
                    "all": {"type": "boolean", "description": "true = follow next_cursor until exhausted or limit is reached (hard cap 100 pages); false or omitted = one page."}
                },
                "required": []
            }
        },
        {
            "name": "clickup_attachment_entity_upload",
            "description": "Upload a local file to a task or a File-type custom field via ClickUp's v3 attachments endpoint (multipart). Pass exactly one of task_id or custom_field_id. After uploading to a custom field, set it on a task with clickup_field_set. Returns the created attachment (id, title, extension, size, url).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "task_id": {"type": "string", "description": "Task to attach the file to (regular task id; custom ids are not supported by v3). Mutually exclusive with custom_field_id."},
                    "custom_field_id": {"type": "string", "description": "File-type custom field to upload to. Mutually exclusive with task_id."},
                    "file_path": {"type": "string", "description": "Absolute path to a readable file on the machine running this MCP server."},
                    "filename": {"type": "string", "description": "Optional override for the stored file name."}
                },
                "required": ["file_path"]
            }
        },
        {
            "name": "clickup_comment_subtypes",
            "description": "Get the workspace's subtype IDs for a comment type, e.g. the post subtypes (Announcement, Discussion, Idea, Update) used when sending a chat message with type post. Subtype IDs are unique per workspace. Returns a compact array (id, name).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team_id": {"type": "string", "description": "Workspace (team) ID. Omit to use the default workspace from config."},
                    "comment_type": {"type": "string", "enum": ["post", "ai", "syncup", "ai_via_brain"], "description": "Comment type whose subtypes to fetch. Defaults to post."}
                },
                "required": []
            }
        }
    ])
}

/// Returns `tool_list()` with any tool the filter disallows removed.
pub fn filtered_tool_list(filter: &filter::Filter) -> serde_json::Value {
    let all = tool_list();
    let filtered: Vec<serde_json::Value> = all
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|tool| {
                    tool.get("name")
                        .and_then(|v| v.as_str())
                        .map(|n| filter.allows(n))
                        .unwrap_or(false)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    serde_json::Value::Array(filtered)
}

/// Compact custom field definitions while preserving option IDs for fields
/// whose possible values live in `type_config.options`.
pub fn compact_custom_fields(fields: &[Value]) -> Value {
    let compacted: Vec<Value> = fields
        .iter()
        .map(|field| {
            let mut obj = serde_json::Map::new();
            for key in ["id", "name", "type", "required"] {
                obj.insert(
                    key.to_string(),
                    Value::String(flatten_value(field.get(key))),
                );
            }

            if let Some(options) = field
                .get("type_config")
                .and_then(|config| config.get("options"))
                .and_then(|options| options.as_array())
            {
                obj.insert("options".to_string(), Value::Array(options.clone()));
            }

            Value::Object(obj)
        })
        .collect();

    Value::Array(compacted)
}

/// Add the parts of a task that `clickup_task_get`'s flat projection would
/// drop or mangle (#174): `tags` (names), `checklists` (with item IDs, for
/// the checklist item tools), `custom_fields` that hold a value (raw value
/// kept), and `subtasks` when they were requested. Each key appears only
/// when the task has something to show.
fn task_get_extras(task: &Value, out: &mut serde_json::Map<String, Value>, subtasks: bool) {
    let array = |key: &str| {
        task.get(key)
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
    };

    if let Some(tags) = array("tags") {
        let names: Vec<Value> = tags.iter().filter_map(|t| t.get("name").cloned()).collect();
        out.insert("tags".into(), Value::Array(names));
    }

    if let Some(checklists) = array("checklists") {
        fn items(list: &[Value], seen: &mut Vec<String>, out: &mut Vec<Value>) {
            for item in list {
                let id = flatten_value(item.get("id"));
                if seen.contains(&id) {
                    continue;
                }
                seen.push(id.clone());
                let mut entry = json!({
                    "id": id,
                    "name": flatten_value(item.get("name")),
                    "resolved": item.get("resolved").and_then(|v| v.as_bool()).unwrap_or(false),
                });
                if let Some(parent) = item.get("parent").filter(|p| !p.is_null()) {
                    entry["parent"] = json!(flatten_value(Some(parent)));
                }
                out.push(entry);
                if let Some(children) = item.get("children").and_then(|c| c.as_array()) {
                    items(children, seen, out);
                }
            }
        }
        let compacted: Vec<Value> = checklists
            .iter()
            .map(|c| {
                let mut list = Vec::new();
                if let Some(raw) = c.get("items").and_then(|i| i.as_array()) {
                    items(raw, &mut Vec::new(), &mut list);
                }
                json!({
                    "id": flatten_value(c.get("id")),
                    "name": flatten_value(c.get("name")),
                    "items": list,
                })
            })
            .collect();
        out.insert("checklists".into(), Value::Array(compacted));
    }

    if let Some(fields) = array("custom_fields") {
        let set: Vec<Value> = fields
            .iter()
            .filter_map(|f| {
                let value = f.get("value").filter(|v| !v.is_null())?;
                Some(json!({
                    "id": flatten_value(f.get("id")),
                    "name": flatten_value(f.get("name")),
                    "type": flatten_value(f.get("type")),
                    "value": compact_field_value(f, value),
                }))
            })
            .collect();
        if !set.is_empty() {
            out.insert("custom_fields".into(), Value::Array(set));
        }
    }

    /// Shrink a custom field value for `clickup_task_get`: drop_down and
    /// labels values become option names (raw value when no option
    /// matches); arrays of users/tasks/attachments keep only identifying
    /// keys, chosen by the field type. Anything else is returned as-is.
    fn compact_field_value(field: &Value, value: &Value) -> Value {
        let options = field
            .get("type_config")
            .and_then(|c| c.get("options"))
            .and_then(|o| o.as_array());
        let option_name = |v: &Value| -> Option<Value> {
            options?
                .iter()
                .find(|o| {
                    o.get("id") == Some(v)
                        || (v.is_number()
                            && o.get("orderindex").and_then(|i| i.as_i64()) == v.as_i64())
                })
                .and_then(|o| o.get("name").or_else(|| o.get("label")))
                .cloned()
        };
        match field.get("type").and_then(|t| t.as_str()) {
            Some("drop_down") => return option_name(value).unwrap_or_else(|| value.clone()),
            Some("labels") => {
                if let Some(ids) = value.as_array() {
                    return Value::Array(
                        ids.iter()
                            .map(|v| option_name(v).unwrap_or_else(|| v.clone()))
                            .collect(),
                    );
                }
                return value.clone();
            }
            _ => {}
        }
        let Some(list) = value.as_array() else {
            return value.clone();
        };
        let pick = |obj: &Value, keys: &[&str]| -> Value {
            let mut m = serde_json::Map::new();
            for k in keys {
                if let Some(v) = obj.get(*k) {
                    m.insert((*k).to_string(), v.clone());
                }
            }
            Value::Object(m)
        };
        // The field type decides the keys kept; item keys are only a guess
        // for types not listed here.
        let keys: Option<&[&str]> = match field.get("type").and_then(|t| t.as_str()) {
            // People fields may hold user groups: a name, no username.
            Some("users") | Some("people") => Some(&["id", "username", "name"]),
            Some("tasks") | Some("list_relationship") => Some(&["id", "name"]),
            Some("attachment") => Some(&["id", "title", "url"]),
            _ => None,
        };
        Value::Array(
            list.iter()
                .map(|item| {
                    if !item.is_object() {
                        item.clone()
                    } else if let Some(keys) = keys {
                        pick(item, keys)
                    } else if item.get("username").is_some() {
                        pick(item, &["id", "username"])
                    } else if item.get("name").is_some() {
                        // Task relationships ({id, name, status, url, ...}).
                        pick(item, &["id", "name"])
                    } else if item.get("url").is_some() || item.get("title").is_some() {
                        // Attachments ({id, title, url, thumbnail_*, ...}).
                        pick(item, &["id", "title", "url"])
                    } else {
                        item.clone()
                    }
                })
                .collect(),
        )
    }

    if subtasks {
        if let Some(list) = array("subtasks") {
            out.insert(
                "subtasks".into(),
                compact_items(list, &["id", "custom_id?", "name", "status", "assignees"]),
            );
        }
    }
}

// ── Tool execution ────────────────────────────────────────────────────────────

async fn call_tool(
    name: &str,
    args: &Value,
    client: &ClickUpClient,
    workspace_id: &Option<String>,
) -> Value {
    let result = dispatch_tool(name, args, client, workspace_id).await;
    // Dry-run server: any write the tool attempted was recorded instead of
    // sent, so its normal result is built from synthetic responses. Return
    // the request plan instead.
    let plan = client.take_dry_run_plan();
    if !plan.is_empty() {
        let mut out = json!({
            "dry_run": true,
            "note": "No writes were sent; reads still ran.",
            "requests": plan,
        });
        match &result {
            Err(e) => out["error_after_plan"] = json!(e),
            // Keep a tool's warning (e.g. unresolved @mentions, #177) and
            // any request the plan can't show (#176).
            Ok(v) => {
                let warnings: Vec<&str> = ["warning", "dry_run_warning"]
                    .iter()
                    .filter_map(|k| v.get(*k).and_then(|w| w.as_str()))
                    .collect();
                if !warnings.is_empty() {
                    out["warning"] = json!(warnings.join(" "));
                }
            }
        }
        return tool_result(out.to_string());
    }
    match result {
        Ok(v) => tool_result(v.to_string()),
        Err(e) => tool_error(format!("Error: {}", e)),
    }
}

async fn dispatch_tool(
    name: &str,
    args: &Value,
    client: &ClickUpClient,
    workspace_id: &Option<String>,
) -> Result<Value, String> {
    let empty = json!({});
    let args = if args.is_null() { &empty } else { args };

    // Resolve workspace ID from args or config
    let resolve_workspace = |args: &Value| -> Result<String, String> {
        if let Some(id) = args.get("team_id").and_then(|v| v.as_str()) {
            return Ok(id.to_string());
        }
        workspace_id
            .clone()
            .ok_or_else(|| "No workspace_id found in config. Please run `clickup-cli setup` or provide team_id in the tool arguments.".to_string())
    };

    // Normalise a caller-supplied task_id and, if it's a custom-format ID
    // (e.g. `PROJ-42`), return the `custom_task_ids=true&team_id=<ws>` query
    // fragment that ClickUp requires. Returns the cleaned task id (with any
    // `CU-` prefix stripped) plus an optional query fragment to attach to the
    // request URL. The returned fragment does NOT include a leading `?` or `&`.
    let resolve_task = |args: &Value, key: &str| -> Result<(String, Option<String>), String> {
        let raw = args
            .get(key)
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("Missing required parameter: {}", key))?;
        let resolved = git::parse_task_id(raw);
        if resolved.is_custom {
            let ws = resolve_workspace(args)?;
            Ok((
                resolved.id,
                Some(format!("custom_task_ids=true&team_id={}", ws)),
            ))
        } else {
            Ok((resolved.id, None))
        }
    };

    // Comments live on a task, a list or a view: exactly one of task_id,
    // list_id, view_id. Returns the comment endpoint, any custom-task-id
    // query fragment, and which target was named (#175).
    let comment_target = |args: &Value| -> Result<(String, Option<String>, &'static str), String> {
        // A blank or whitespace-only ID counts as missing.
        let given: Vec<&'static str> = ["task_id", "list_id", "view_id"]
            .into_iter()
            .filter(|k| {
                args.get(*k).is_some_and(|v| {
                    !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty())
                })
            })
            .collect();
        match given.as_slice() {
            ["task_id"] => {
                let (task_id, q) = resolve_task(args, "task_id")?;
                Ok((format!("/v2/task/{}/comment", task_id), q, "task_id"))
            }
            [key @ ("list_id" | "view_id")] => {
                let id = args.get(*key).and_then(|v| v.as_str()).unwrap_or_default();
                let kind = if *key == "list_id" { "list" } else { "view" };
                Ok((
                    format!("/v2/{}/{}/comment", kind, encode_path_segment(id.trim())),
                    None,
                    *key,
                ))
            }
            _ => Err("Provide exactly one of task_id, list_id or view_id".to_string()),
        }
    };

    match name {
        "clickup_whoami" => {
            let resp = client.get("/v2/user").await.map_err(|e| e.to_string())?;
            let user = resp.get("user").cloned().unwrap_or(resp);
            Ok(compact_items(&[user], &["id", "username", "email"]))
        }

        "clickup_workspace_list" => {
            let resp = client.get("/v2/team").await.map_err(|e| e.to_string())?;
            let teams = resp
                .get("teams")
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            let items: Vec<Value> = teams.iter().map(|ws| {
                json!({
                    "id": ws.get("id"),
                    "name": ws.get("name"),
                    "members": ws.get("members").and_then(|m| m.as_array()).map(|a| a.len()).unwrap_or(0),
                })
            }).collect();
            Ok(compact_items(&items, &["id", "name", "members"]))
        }

        "clickup_space_list" => {
            let team_id = resolve_workspace(args)?;
            let archived = args
                .get("archived")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let path = format!("/v2/team/{}/space?archived={}", team_id, archived);
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let spaces = resp
                .get("spaces")
                .and_then(|s| s.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(
                &spaces,
                &["id", "name", "private", "archived"],
            ))
        }

        "clickup_folder_list" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let archived = args
                .get("archived")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let path = format!("/v2/space/{}/folder?archived={}", space_id, archived);
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let folders = resp
                .get("folders")
                .and_then(|f| f.as_array())
                .cloned()
                .unwrap_or_default();
            let parent = args.get("parent_folder_id").and_then(|v| v.as_str());
            let items: Vec<Value> = folders
                .iter()
                .filter(|f| {
                    parent.is_none_or(|id| {
                        f.get("parent_folder").and_then(|v| v.as_str()) == Some(id)
                    })
                })
                .map(|f| {
                    let list_count = f
                        .get("lists")
                        .and_then(|l| l.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    json!({
                        "id": f.get("id"),
                        "name": f.get("name"),
                        "parent_folder": f.get("parent_folder"),
                        "task_count": f.get("task_count"),
                        "list_count": list_count,
                    })
                })
                .collect();
            Ok(compact_items(
                &items,
                &["id", "name", "parent_folder", "task_count", "list_count"],
            ))
        }

        "clickup_list_list" => {
            let archived = args
                .get("archived")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let path = if let Some(folder_id) = args.get("folder_id").and_then(|v| v.as_str()) {
                format!("/v2/folder/{}/list?archived={}", folder_id, archived)
            } else if let Some(space_id) = args.get("space_id").and_then(|v| v.as_str()) {
                format!("/v2/space/{}/list?archived={}", space_id, archived)
            } else {
                return Err("Provide either folder_id or space_id".to_string());
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let lists = resp
                .get("lists")
                .and_then(|l| l.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(
                &lists,
                &["id", "name", "task_count", "status", "due_date"],
            ))
        }

        "clickup_task_list" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?
                .to_string();
            // Capture filter values once; build_path is called per page.
            let include_closed = args.get("include_closed").and_then(|v| v.as_bool());
            let subtasks = args.get("subtasks").and_then(|v| v.as_bool());
            let statuses: Vec<String> = args
                .get("statuses")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let assignees: Vec<String> = args
                .get("assignees")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let tags: Vec<String> = args
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let pargs = pagination::PageArgs::from_args(args);
            pagination::page_dispatch(
                &pargs,
                client,
                "tasks",
                &[
                    "id",
                    "custom_id?",
                    "name",
                    "status",
                    "priority",
                    "assignees",
                    "due_date",
                ],
                |page| {
                    let mut qs = format!("page={}", page);
                    if let Some(ic) = include_closed {
                        qs.push_str(&format!("&include_closed={}", ic));
                    }
                    if let Some(st) = subtasks {
                        qs.push_str(&format!("&subtasks={}", st));
                    }
                    for s in &statuses {
                        qs.push_str(&format!("&statuses[]={}", encode_query_value(s)));
                    }
                    for a in &assignees {
                        qs.push_str(&format!("&assignees[]={}", encode_query_value(a)));
                    }
                    for t in &tags {
                        qs.push_str(&format!("&tags[]={}", encode_query_value(t)));
                    }
                    format!("/v2/list/{}/task?{}", list_id, qs)
                },
            )
            .await
        }

        "clickup_task_get" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let include_subtasks = args
                .get("include_subtasks")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let include_markdown = args
                .get("include_markdown_description")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut query = format!("include_subtasks={}", include_subtasks);
            if include_markdown {
                query.push_str("&include_markdown_description=true");
            }
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}?{}&{}", task_id, query, q),
                None => format!("/v2/task/{}?{}", task_id, query),
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let mut fields = vec![
                "id",
                "custom_id?",
                "name",
                "status",
                "priority",
                "assignees",
                "due_date",
                "time_estimate?",
                "description",
                "parent?",
            ];
            if include_markdown {
                fields.push("markdown_description");
            }
            let mut out = compact_items(std::slice::from_ref(&resp), &fields);
            if let Some(obj) = out.get_mut(0).and_then(|o| o.as_object_mut()) {
                task_get_extras(&resp, obj, include_subtasks);
            }
            Ok(out)
        }

        "clickup_task_create" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let mut body = json!({"name": name});
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["markdown_content"] = json!(desc);
            }
            if let Some(status) = args.get("status").and_then(|v| v.as_str()) {
                body["status"] = json!(status);
            }
            if let Some(priority) = args.get("priority").and_then(|v| v.as_i64()) {
                body["priority"] = json!(priority);
            }
            if let Some(assignees) = args.get("assignees") {
                body["assignees"] = assignees.clone();
            }
            if let Some(tags) = args.get("tags") {
                body["tags"] = tags.clone();
            }
            if let Some(due_date) = args.get("due_date").and_then(|v| v.as_i64()) {
                body["due_date"] = json!(due_date);
            }
            if let Some(parent) = args.get("parent").and_then(|v| v.as_str()) {
                body["parent"] = json!(parent);
            }
            let path = format!("/v2/list/{}/task", list_id);
            let resp = client.post(&path, &body).await.map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[resp],
                &[
                    "id",
                    "custom_id?",
                    "name",
                    "status",
                    "priority",
                    "assignees",
                    "due_date",
                ],
            ))
        }

        "clickup_task_update" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(status) = args.get("status").and_then(|v| v.as_str()) {
                body["status"] = json!(status);
            }
            if let Some(priority) = args.get("priority").and_then(|v| v.as_i64()) {
                body["priority"] = json!(priority);
            }
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["markdown_content"] = json!(desc);
            }
            if let Some(te) = args.get("time_estimate").and_then(|v| v.as_i64()) {
                body["time_estimate"] = json!(te);
            }
            if let Some(due_date) = args.get("due_date").and_then(|v| v.as_i64()) {
                body["due_date"] = json!(due_date);
            }
            if let Some(parent) = args.get("parent").and_then(|v| v.as_str()) {
                body["parent"] = json!(parent);
            }
            // Empty or null add/rem lists are no change (#176).
            let given = |key: &str| {
                args.get(key)
                    .filter(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                    .cloned()
            };
            let (add, rem) = (given("add_assignees"), given("rem_assignees"));
            if add.is_some() || rem.is_some() {
                body["assignees"] = json!({
                    "add": add.unwrap_or(json!([])),
                    "rem": rem.unwrap_or(json!([])),
                });
            }
            if body.as_object().is_some_and(|o| o.is_empty()) {
                return Err(crate::commands::no_changes(
                    "clickup_task_update",
                    "name, status, priority, description, time_estimate, due_date, parent, \
                     add_assignees, rem_assignees",
                )
                .to_string());
            }
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}?{}", task_id, q),
                None => format!("/v2/task/{}", task_id),
            };
            let resp = client.put(&path, &body).await.map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[resp],
                &[
                    "id",
                    "custom_id?",
                    "name",
                    "status",
                    "priority",
                    "assignees",
                    "due_date",
                ],
            ))
        }

        "clickup_task_delete" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}?{}", task_id, q),
                None => format!("/v2/task/{}", task_id),
            };
            client.delete(&path).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Task {} deleted", task_id)}))
        }

        "clickup_task_search" => {
            let team_id = resolve_workspace(args)?;
            let base_params = task_search_query_params(args);
            let pargs = pagination::PageArgs::from_args(args);
            pagination::page_dispatch(
                &pargs,
                client,
                "tasks",
                &[
                    "id",
                    "custom_id?",
                    "name",
                    "status",
                    "priority",
                    "assignees",
                    "due_date",
                ],
                |page| {
                    let mut parts = vec![format!("page={}", page)];
                    parts.extend(base_params.iter().cloned());
                    format!("/v2/team/{}/task?{}", team_id, parts.join("&"))
                },
            )
            .await
        }

        "clickup_comment_list" => {
            let (base, custom_q, _) = comment_target(args)?;
            let sargs = pagination::StartIdArgs::from_args(args);
            pagination::start_id_dispatch(
                &sargs,
                client,
                "comments",
                &["id", "user", "date", "comment_text"],
                |start, start_id| {
                    let mut qs = String::new();
                    if let Some(q) = &custom_q {
                        qs.push_str(q);
                    }
                    if let (Some(s), Some(sid)) = (start, start_id) {
                        if !qs.is_empty() {
                            qs.push('&');
                        }
                        qs.push_str(&format!("start={}&start_id={}", s, sid));
                    }
                    if qs.is_empty() {
                        base.clone()
                    } else {
                        format!("{}?{}", base, qs)
                    }
                },
            )
            .await
        }

        "clickup_comment_create" => {
            let (base, custom_q, target) = comment_target(args)?;
            if target == "view_id" && args.get("assignee").is_some_and(|v| !v.is_null()) {
                return Err("assignee is not supported on view comments".to_string());
            }
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: text")?;
            let markdown = args
                .get("markdown")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // Resolve `@Display Name` / `<@id>` against the workspace roster
            // into tag ops (plain or markdown mode), then keep the normal body.
            let ws = resolve_workspace(args).ok();
            let (mut body, mention_warning) = crate::commands::comment::comment_body_enriched(
                client,
                ws.as_deref(),
                markdown,
                text,
                comment_link_preview(args)?,
            )
            .await;
            if let Some(assignee) = args.get("assignee").and_then(|v| v.as_i64()) {
                body["assignee"] = json!(assignee);
            }
            // notify_all is a required field of Create Task Comment.
            let notify_all = args
                .get("notify_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            body["notify_all"] = json!(notify_all);
            let path = match custom_q {
                Some(q) => format!("{}?{}", base, q),
                None => base,
            };
            let resp = client.post(&path, &body).await.map_err(|e| e.to_string())?;
            Ok(with_mention_warning(
                json!({"message": "Comment created", "id": resp.get("id")}),
                mention_warning,
            ))
        }

        "clickup_field_list" => {
            // Exactly one scope, like `field list --list|--folder|--space|
            // --workspace-level` (#175).
            // A blank or whitespace-only ID counts as missing.
            let id_of = |key: &str| {
                args.get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(encode_path_segment)
            };
            let workspace_level = args
                .get("workspace_level")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let scopes = [
                id_of("list_id").map(|id| format!("/v2/list/{}/field", id)),
                id_of("folder_id").map(|id| format!("/v2/folder/{}/field", id)),
                id_of("space_id").map(|id| format!("/v2/space/{}/field", id)),
                if workspace_level {
                    Some(format!(
                        "/v2/team/{}/field",
                        encode_path_segment(&resolve_workspace(args)?)
                    ))
                } else {
                    None
                },
            ];
            let mut given = scopes.into_iter().flatten();
            let path = match (given.next(), given.next()) {
                (Some(path), None) => path,
                _ => return Err(
                    "Provide exactly one of list_id, folder_id, space_id or workspace_level: true"
                        .to_string(),
                ),
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let fields = resp
                .get("fields")
                .and_then(|f| f.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_custom_fields(&fields))
        }

        "clickup_field_set" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let field_id = args
                .get("field_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: field_id")?;
            let value = args
                .get("value")
                .ok_or("Missing required parameter: value")?;
            let task_path = match &custom_q {
                Some(q) => format!("/v2/task/{}?{}", task_id, q),
                None => format!("/v2/task/{}", task_id),
            };
            // A number or boolean for a text-type field is sent as a string
            // (#176), re-serialised from the JSON value (1.50 becomes "1.5").
            let value = if (value.is_number() || value.is_boolean())
                && crate::commands::field::is_text_field(client, &task_path, field_id).await
            {
                json!(value.to_string())
            } else {
                value.clone()
            };
            let body = json!({"value": value});
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}/field/{}?{}", task_id, field_id, q),
                None => format!("/v2/task/{}/field/{}", task_id, field_id),
            };
            client.post(&path, &body).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Field {} set on task {}", field_id, task_id)}))
        }

        "clickup_time_start" => {
            let team_id = resolve_workspace(args)?;
            let mut body = json!({});
            let mut custom_q = None;
            if args.get("task_id").and_then(|v| v.as_str()).is_some() {
                let (task_id, q) = resolve_task(args, "task_id")?;
                body["tid"] = json!(task_id);
                custom_q = q;
            }
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["description"] = json!(desc);
            }
            if let Some(billable) = args.get("billable").and_then(|v| v.as_bool()) {
                body["billable"] = json!(billable);
            }
            let path = match custom_q {
                Some(q) => format!("/v2/team/{}/time_entries/start?{}", team_id, q),
                None => format!("/v2/team/{}/time_entries/start", team_id),
            };
            let resp = client.post(&path, &body).await.map_err(|e| e.to_string())?;
            let data = resp.get("data").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[data],
                &["id", "task", "duration", "start", "billable"],
            ))
        }

        "clickup_time_stop" => {
            let team_id = resolve_workspace(args)?;
            let path = format!("/v2/team/{}/time_entries/stop", team_id);
            let resp = client
                .post(&path, &json!({}))
                .await
                .map_err(|e| e.to_string())?;
            let data = resp.get("data").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[data],
                &["id", "task", "duration", "start", "end", "billable"],
            ))
        }

        "clickup_time_list" => {
            let team_id = resolve_workspace(args)?;
            let mut qs = String::new();
            if let Some(start_date) = args.get("start_date").and_then(|v| v.as_i64()) {
                qs.push_str(&format!("&start_date={}", start_date));
            }
            if let Some(end_date) = args.get("end_date").and_then(|v| v.as_i64()) {
                qs.push_str(&format!("&end_date={}", end_date));
            }
            if args.get("task_id").and_then(|v| v.as_str()).is_some() {
                let (task_id, custom_q) = resolve_task(args, "task_id")?;
                qs.push_str(&format!("&task_id={}", encode_query_value(&task_id)));
                if let Some(q) = custom_q {
                    qs.push('&');
                    qs.push_str(&q);
                }
            }
            let path = format!(
                "/v2/team/{}/time_entries?{}",
                team_id,
                qs.trim_start_matches('&')
            );
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let entries = resp
                .get("data")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(
                &entries,
                &["id", "task", "duration", "start", "billable"],
            ))
        }

        "clickup_checklist_create" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}/checklist?{}", task_id, q),
                None => format!("/v2/task/{}/checklist", task_id),
            };
            let body = json!({"name": name});
            let resp = client.post(&path, &body).await.map_err(|e| e.to_string())?;
            let checklist = resp.get("checklist").cloned().unwrap_or(resp);
            Ok(compact_items(&[checklist], &["id", "name"]))
        }

        "clickup_checklist_delete" => {
            let checklist_id = args
                .get("checklist_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: checklist_id")?;
            let path = format!("/v2/checklist/{}", checklist_id);
            client.delete(&path).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Checklist {} deleted", checklist_id)}))
        }

        "clickup_goal_list" => {
            let team_id = resolve_workspace(args)?;
            let path = format!("/v2/team/{}/goal", team_id);
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let goals = resp
                .get("goals")
                .and_then(|g| g.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(
                &goals,
                &["id", "name", "percent_completed", "due_date"],
            ))
        }

        "clickup_goal_get" => {
            let goal_id = args
                .get("goal_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: goal_id")?;
            let path = format!("/v2/goal/{}", goal_id);
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let goal = resp.get("goal").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[goal],
                &["id", "name", "percent_completed", "due_date", "description"],
            ))
        }

        "clickup_goal_create" => {
            let team_id = resolve_workspace(args)?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            // CreateGoalrequest requires description, multiple_owners,
            // owners and color too (#161); default the ones not given.
            let owners = args.get("owner_ids").cloned().unwrap_or_else(|| json!([]));
            let owner_count = owners.as_array().map(|a| a.len()).unwrap_or(0);
            let mut body = json!({
                "name": name,
                "description": args.get("description").and_then(|v| v.as_str()).unwrap_or(""),
                "multiple_owners": owner_count > 1,
                "owners": owners,
                "color": args
                    .get("color")
                    .and_then(|v| v.as_str())
                    .unwrap_or(crate::commands::goal::DEFAULT_GOAL_COLOR),
            });
            // due_date is required by the spec and by the CLI.
            body["due_date"] = json!(
                integer_arg(args, "due_date")?.ok_or("Missing required parameter: due_date")?
            );
            let path = format!("/v2/team/{}/goal", team_id);
            let resp = client.post(&path, &body).await.map_err(|e| e.to_string())?;
            let goal = resp.get("goal").cloned().unwrap_or(resp);
            Ok(compact_items(&[goal], &["id", "name"]))
        }

        "clickup_goal_update" => {
            let goal_id = args
                .get("goal_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: goal_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(due_date) = args.get("due_date").and_then(|v| v.as_i64()) {
                body["due_date"] = json!(due_date);
            }
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["description"] = json!(desc);
            }
            if let Some(color) = args.get("color").and_then(|v| v.as_str()) {
                body["color"] = json!(color);
            }
            for key in ["add_owners", "rem_owners"] {
                if let Some(v) = args.get(key) {
                    body[key] = v.clone();
                }
            }
            // The PUT requires every field: fetch and merge (#176).
            let changes = body.as_object().cloned().unwrap_or_default();
            if changes.is_empty() {
                return Err(crate::commands::no_changes(
                    "clickup_goal_update",
                    "name, due_date, description, color, add_owners, rem_owners",
                )
                .to_string());
            }
            let body = crate::commands::goal::full_goal_update_body(client, goal_id, changes)
                .await
                .map_err(|e| e.to_string())?;
            let path = format!("/v2/goal/{}", goal_id);
            let resp = client.put(&path, &body).await.map_err(|e| e.to_string())?;
            let goal = resp.get("goal").cloned().unwrap_or(resp);
            Ok(compact_items(&[goal], &["id", "name"]))
        }

        "clickup_view_list" => {
            let path = if let Some(space_id) = args.get("space_id").and_then(|v| v.as_str()) {
                format!("/v2/space/{}/view", space_id)
            } else if let Some(folder_id) = args.get("folder_id").and_then(|v| v.as_str()) {
                format!("/v2/folder/{}/view", folder_id)
            } else if let Some(list_id) = args.get("list_id").and_then(|v| v.as_str()) {
                format!("/v2/list/{}/view", list_id)
            } else {
                let team_id = resolve_workspace(args)?;
                format!("/v2/team/{}/view", team_id)
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let views = resp
                .get("views")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(&views, &["id", "name", "type"]))
        }

        "clickup_view_tasks" => {
            let view_id = args
                .get("view_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: view_id")?
                .to_string();
            let pargs = pagination::PageArgs::from_args(args);
            pagination::page_dispatch(
                &pargs,
                client,
                "tasks",
                &[
                    "id",
                    "custom_id?",
                    "name",
                    "status",
                    "priority",
                    "assignees",
                    "due_date",
                ],
                |page| format!("/v2/view/{}/task?page={}", view_id, page),
            )
            .await
        }

        "clickup_doc_list" => {
            let team_id = resolve_workspace(args)?;
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data", "docs"],
                &["id", "name", "date_created"],
                |cursor| match cursor {
                    Some(c) => format!("/v3/workspaces/{}/docs?cursor={}", team_id, c),
                    None => format!("/v3/workspaces/{}/docs", team_id),
                },
            )
            .await
        }

        "clickup_doc_get" => {
            let team_id = resolve_workspace(args)?;
            let doc_id = args
                .get("doc_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: doc_id")?;
            let path = format!("/v3/workspaces/{}/docs/{}", team_id, doc_id);
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name", "date_created"]))
        }

        "clickup_doc_pages" => {
            let team_id = resolve_workspace(args)?;
            let doc_id = args
                .get("doc_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: doc_id")?;
            let content = args
                .get("content")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // Spec: /pages carries page content (max_page_depth +
            // content_format only); /page_listing is the metadata listing.
            // Neither takes include_content (#161).
            let path = if content {
                format!(
                    "/v3/workspaces/{}/docs/{}/pages?max_page_depth=-1&content_format=text/md",
                    team_id, doc_id
                )
            } else {
                format!(
                    "/v3/workspaces/{}/docs/{}/page_listing?max_page_depth=-1",
                    team_id, doc_id
                )
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let pages = resp
                .get("pages")
                .and_then(|p| p.as_array())
                .cloned()
                .unwrap_or_else(|| resp.as_array().cloned().unwrap_or_default());
            // Flatten the tree so subpage IDs are reachable, and keep the
            // content the caller asked for (#174).
            let pages = crate::commands::doc::flatten_doc_pages(&pages);
            let mut fields = vec!["id", "name", "parent_page_id?"];
            if content {
                fields.push("content?");
            }
            Ok(compact_items(&pages, &fields))
        }

        "clickup_tag_list" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let path = format!("/v2/space/{}/tag", space_id);
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let tags = resp
                .get("tags")
                .and_then(|t| t.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(&tags, &["name", "tag_fg", "tag_bg"]))
        }

        "clickup_task_add_tag" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let tag_name = args
                .get("tag_name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: tag_name")?;
            let path = match custom_q {
                Some(q) => format!(
                    "/v2/task/{}/tag/{}?{}",
                    task_id,
                    encode_path_segment(tag_name),
                    q
                ),
                None => format!("/v2/task/{}/tag/{}", task_id, encode_path_segment(tag_name)),
            };
            client
                .post(&path, &json!({}))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Tag '{}' added to task {}", tag_name, task_id)}))
        }

        "clickup_task_remove_tag" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let tag_name = args
                .get("tag_name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: tag_name")?;
            let path = match custom_q {
                Some(q) => format!(
                    "/v2/task/{}/tag/{}?{}",
                    task_id,
                    encode_path_segment(tag_name),
                    q
                ),
                None => format!("/v2/task/{}/tag/{}", task_id, encode_path_segment(tag_name)),
            };
            client.delete(&path).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Tag '{}' removed from task {}", tag_name, task_id)}))
        }

        "clickup_webhook_list" => {
            let team_id = resolve_workspace(args)?;
            let path = format!("/v2/team/{}/webhook", team_id);
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let webhooks: Vec<Value> = resp
                .get("webhooks")
                .and_then(|w| w.as_array())
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(crate::output::normalize_webhook)
                .collect();
            Ok(compact_items(
                &webhooks,
                &["id", "endpoint", "events", "status"],
            ))
        }

        "clickup_member_list" => {
            // Presence is pre-checked so resolve_task's missing-param error
            // is unreachable and the list_id/neither branches are untouched.
            let path = if args.get("task_id").and_then(|v| v.as_str()).is_some() {
                let (task_id, custom_q) = resolve_task(args, "task_id")?;
                match custom_q {
                    Some(q) => format!("/v2/task/{}/member?{}", task_id, q),
                    None => format!("/v2/task/{}/member", task_id),
                }
            } else if let Some(list_id) = args.get("list_id").and_then(|v| v.as_str()) {
                format!("/v2/list/{}/member", list_id)
            } else {
                return Err("Provide either task_id or list_id".to_string());
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let members = resp
                .get("members")
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(pagination::limit_unpaginated(
                members,
                &["id", "username", "email"],
                args,
            ))
        }

        "clickup_template_list" => {
            let team_id = resolve_workspace(args)?;
            let kind = args.get("type").and_then(|v| v.as_str()).unwrap_or("task");
            if !matches!(kind, "task" | "list" | "folder") {
                return Err(format!(
                    "type must be task, list or folder (got '{}')",
                    kind
                ));
            }
            if let Some(endpoint) = crate::commands::template::template_list_endpoint(kind) {
                if args.get("page").is_some_and(|v| !v.is_null()) {
                    return Err(format!(
                        "page does not apply to {} templates: ClickUp returns them in one unpaginated response",
                        kind
                    ));
                }
                let resp = client
                    .get(&format!("/v2/team/{}/{}", team_id, endpoint))
                    .await
                    .map_err(|e| e.to_string())?;
                let items = resp
                    .get("templates")
                    .and_then(|t| t.as_array())
                    .cloned()
                    .unwrap_or_default();
                return Ok(pagination::limit_unpaginated(items, &["id", "name"], args));
            }
            let pargs = pagination::PageArgs::from_args(args);
            pagination::page_dispatch(&pargs, client, "templates", &["id", "name"], |page| {
                format!("/v2/team/{}/taskTemplate?page={}", team_id, page)
            })
            .await
        }

        "clickup_space_get" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let resp = client
                .get(&format!("/v2/space/{}", space_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[resp],
                &["id", "name", "private", "archived"],
            ))
        }

        "clickup_space_create" => {
            let team_id = resolve_workspace(args)?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            // CreateSpacerequest requires name, multiple_assignees and the
            // full features object (#161).
            let mut body = json!({
                "name": name,
                "multiple_assignees": args
                    .get("multiple_assignees")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                "features": crate::commands::space::default_space_features(),
            });
            let private = args.get("private").and_then(|v| v.as_bool());
            if let Some(private) = private {
                body["private"] = json!(private);
            }
            let resp = client
                .post(&format!("/v2/team/{}/space", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            // ClickUp ignores `private` on create; apply it with an update (#176).
            let resp = crate::commands::space::apply_private_after_create(
                client,
                private == Some(true),
                resp,
            )
            .await
            .map_err(|e| e.to_string())?;
            if private == Some(true) && client.is_dry_run() {
                // The dry-run create has no id, so the privacy follow-up
                // can't appear in the plan; say so (matches the CLI note).
                return Ok(json!({"dry_run_warning":
                    "A real run also sends PUT /v2/space/<new id> (after reading the new space) \
                     to apply privacy, because ClickUp ignores private on create."}));
            }
            Ok(compact_items(&[resp], &["id", "name", "private"]))
        }

        "clickup_space_update" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            // The PUT requires every setting; one left out is reset
            // (multiple_assignees turned off, #176): fetch and merge.
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(color) = args.get("color").and_then(|v| v.as_str()) {
                body["color"] = json!(color);
            }
            if let Some(private) = args.get("private").and_then(|v| v.as_bool()) {
                body["private"] = json!(private);
            }
            if let Some(archived) = args.get("archived").and_then(|v| v.as_bool()) {
                body["archived"] = json!(archived);
            }
            let changes = body.as_object().cloned().unwrap_or_default();
            if changes.is_empty() {
                return Err(crate::commands::no_changes(
                    "clickup_space_update",
                    "name, color, private, archived",
                )
                .to_string());
            }
            let body = crate::commands::space::full_space_update_body(client, space_id, changes)
                .await
                .map_err(|e| e.to_string())?;
            let resp = client
                .put(&format!("/v2/space/{}", space_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[resp],
                &["id", "name", "private", "archived"],
            ))
        }

        "clickup_space_delete" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            client
                .delete(&format!("/v2/space/{}", space_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Space {} deleted", space_id)}))
        }

        "clickup_folder_get" => {
            let folder_id = args
                .get("folder_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: folder_id")?;
            let resp = client
                .get(&format!("/v2/folder/{}", folder_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[resp],
                &["id", "name", "parent_folder", "task_count"],
            ))
        }

        "clickup_folder_create" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let mut body = json!({"name": name});
            if let Some(parent) = args.get("parent_folder_id").and_then(|v| v.as_str()) {
                body["parent_folder_id"] = json!(parent);
            }
            let resp = client
                .post(&format!("/v2/space/{}/folder", space_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_folder_update" => {
            let folder_id = args
                .get("folder_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: folder_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let body = json!({"name": name});
            let resp = client
                .put(&format!("/v2/folder/{}", folder_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_folder_delete" => {
            let folder_id = args
                .get("folder_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: folder_id")?;
            client
                .delete(&format!("/v2/folder/{}", folder_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Folder {} deleted", folder_id)}))
        }

        "clickup_list_get" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let resp = client
                .get(&format!("/v2/list/{}", list_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[resp],
                &["id", "name", "task_count", "status", "due_date"],
            ))
        }

        "clickup_list_create" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let mut body = json!({"name": name});
            if let Some(content) = args.get("content").and_then(|v| v.as_str()) {
                body["markdown_content"] = json!(content);
            }
            if let Some(due_date) = args.get("due_date").and_then(|v| v.as_i64()) {
                body["due_date"] = json!(due_date);
            }
            if let Some(status) = args.get("status").and_then(|v| v.as_str()) {
                body["status"] = json!(status);
            }
            let path = if let Some(folder_id) = args.get("folder_id").and_then(|v| v.as_str()) {
                format!("/v2/folder/{}/list", folder_id)
            } else if let Some(space_id) = args.get("space_id").and_then(|v| v.as_str()) {
                format!("/v2/space/{}/list", space_id)
            } else {
                return Err("Provide either folder_id or space_id".to_string());
            };
            let resp = client.post(&path, &body).await.map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_list_update" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(content) = args.get("content").and_then(|v| v.as_str()) {
                body["markdown_content"] = json!(content);
            }
            if let Some(due_date) = args.get("due_date").and_then(|v| v.as_i64()) {
                body["due_date"] = json!(due_date);
            }
            if let Some(status) = args.get("status").and_then(|v| v.as_str()) {
                body["status"] = json!(status);
            }
            // The spec requires `name`; keep the current one when not renaming (#176).
            let changes = body.as_object().cloned().unwrap_or_default();
            if changes.is_empty() {
                return Err(crate::commands::no_changes(
                    "clickup_list_update",
                    "name, content, due_date, status",
                )
                .to_string());
            }
            let body = crate::commands::list::list_update_body(client, list_id, changes)
                .await
                .map_err(|e| e.to_string())?;
            let resp = client
                .put(&format!("/v2/list/{}", list_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[resp],
                &["id", "name", "task_count", "status"],
            ))
        }

        "clickup_list_delete" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            client
                .delete(&format!("/v2/list/{}", list_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("List {} deleted", list_id)}))
        }

        "clickup_list_add_task" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let raw = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: task_id")?;
            // Add Task To List documents no query params, so no custom-ID
            // support (issue #104): strip CU-, reject custom-format IDs.
            let task = git::parse_task_id(raw);
            if task.is_custom {
                return Err(git::custom_id_unsupported(
                    &task.raw,
                    "clickup_list_add_task",
                    "clickup_task_get",
                ));
            }
            client
                .post(
                    &format!("/v2/list/{}/task/{}", list_id, task.id),
                    &json!({}),
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Task {} added to list {}", task.id, list_id)}))
        }

        "clickup_list_remove_task" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let raw = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: task_id")?;
            // Same contract as clickup_list_add_task (issue #104).
            let task = git::parse_task_id(raw);
            if task.is_custom {
                return Err(git::custom_id_unsupported(
                    &task.raw,
                    "clickup_list_remove_task",
                    "clickup_task_get",
                ));
            }
            client
                .delete(&format!("/v2/list/{}/task/{}", list_id, task.id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Task {} removed from list {}", task.id, list_id)}))
        }

        "clickup_comment_update" => {
            let comment_id = args
                .get("comment_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: comment_id")?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: text")?;
            let markdown = args
                .get("markdown")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // Resolve `@Display Name` / `<@id>` against the workspace roster
            // into tag ops (plain or markdown mode), then keep the normal body.
            let ws = resolve_workspace(args).ok();
            let (mut body, mention_warning) = crate::commands::comment::comment_body_enriched(
                client,
                ws.as_deref(),
                markdown,
                text,
                comment_link_preview(args)?,
            )
            .await;
            if let Some(assignee) = args.get("assignee").and_then(|v| v.as_i64()) {
                body["assignee"] = json!(assignee);
            }
            if let Some(resolved) = args.get("resolved").and_then(|v| v.as_bool()) {
                body["resolved"] = json!(resolved);
            }
            client
                .put(&format!("/v2/comment/{}", comment_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(with_mention_warning(
                json!({"message": format!("Comment {} updated", comment_id)}),
                mention_warning,
            ))
        }

        "clickup_comment_delete" => {
            let comment_id = args
                .get("comment_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: comment_id")?;
            client
                .delete(&format!("/v2/comment/{}", comment_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Comment {} deleted", comment_id)}))
        }

        "clickup_task_add_dep" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let mut body = json!({});
            if let Some(dep) = args.get("depends_on").and_then(|v| v.as_str()) {
                body["depends_on"] = json!(dep);
            }
            if let Some(dep) = args.get("dependency_of").and_then(|v| v.as_str()) {
                body["dependency_of"] = json!(dep);
            }
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}/dependency?{}", task_id, q),
                None => format!("/v2/task/{}/dependency", task_id),
            };
            client.post(&path, &body).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Dependency added to task {}", task_id)}))
        }

        "clickup_task_remove_dep" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let (direction, other) = match (args.get("depends_on"), args.get("dependency_of")) {
                (Some(Value::String(other)), None) => ("depends_on", other),
                (None, Some(Value::String(other))) => ("dependency_of", other),
                _ => {
                    return Err(
                        "Specify exactly one of depends_on or dependency_of as a string".into(),
                    );
                }
            };
            // Delete Dependency reads the relationship from the query, not JSON.
            let mut params = Vec::new();
            if let Some(q) = custom_q {
                params.push(q);
            }
            push_query_param(&mut params, direction, other);
            let path = format!("/v2/task/{}/dependency?{}", task_id, params.join("&"));
            client.delete(&path).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Dependency removed from task {}", task_id)}))
        }

        "clickup_task_link" => {
            let raw_task = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: task_id")?;
            let links_to = args
                .get("links_to")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: links_to")?;
            // Same parsing, mixed-id check and encoding as the CLI.
            let path = crate::commands::task::link_path_with(raw_task, links_to, || {
                resolve_workspace(args).map_err(LinkErr)
            })
            .map_err(|e| e.0)?;
            let task_id = crate::git::parse_task_id(raw_task).id;
            let resp = client
                .post(&path, &json!({}))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Task {} linked to {}", task_id, links_to), "data": resp}))
        }

        "clickup_task_unlink" => {
            let raw_task = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: task_id")?;
            let links_to = args
                .get("links_to")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: links_to")?;
            // Same parsing, mixed-id check and encoding as the CLI.
            let path = crate::commands::task::link_path_with(raw_task, links_to, || {
                resolve_workspace(args).map_err(LinkErr)
            })
            .map_err(|e| e.0)?;
            let task_id = crate::git::parse_task_id(raw_task).id;
            client.delete(&path).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Task {} unlinked from {}", task_id, links_to)}))
        }

        "clickup_goal_delete" => {
            let goal_id = args
                .get("goal_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: goal_id")?;
            client
                .delete(&format!("/v2/goal/{}", goal_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Goal {} deleted", goal_id)}))
        }

        "clickup_goal_add_kr" => {
            let goal_id = args
                .get("goal_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: goal_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let kr_type = args
                .get("type")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: type")?;
            let steps_start = integer_arg(args, "steps_start")?
                .ok_or("Missing required parameter: steps_start")?;
            let steps_end =
                integer_arg(args, "steps_end")?.ok_or("Missing required parameter: steps_end")?;
            // CreateKeyResultrequest requires owners, unit, task_ids and
            // list_ids, and integer step values (#161).
            let body = json!({
                "name": name,
                "owners": args.get("owner_ids").cloned().unwrap_or_else(|| json!([])),
                "type": kr_type,
                "steps_start": steps_start,
                "steps_end": steps_end,
                "unit": args.get("unit").and_then(|v| v.as_str()).unwrap_or(""),
                "task_ids": args.get("task_ids").cloned().unwrap_or_else(|| json!([])),
                "list_ids": args.get("list_ids").cloned().unwrap_or_else(|| json!([])),
            });
            let resp = client
                .post(&format!("/v2/goal/{}/key_result", goal_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            let kr = resp.get("key_result").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[kr],
                &[
                    "id",
                    "name",
                    "type",
                    "steps_start",
                    "steps_end",
                    "steps_current",
                ],
            ))
        }

        "clickup_goal_update_kr" => {
            let kr_id = args
                .get("kr_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: kr_id")?;
            // EditKeyResultrequest requires note; send "" when omitted.
            let mut body = json!({
                "note": args.get("note").and_then(|v| v.as_str()).unwrap_or(""),
            });
            // steps_current is required by the spec and by the CLI.
            {
                let v = integer_arg(args, "steps_current")?
                    .ok_or("Missing required parameter: steps_current")?;
                body["steps_current"] = json!(v);
            }
            if let Some(v) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(v);
            }
            if let Some(v) = args.get("unit").and_then(|v| v.as_str()) {
                body["unit"] = json!(v);
            }
            let resp = client
                .put(&format!("/v2/key_result/{}", kr_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            let kr = resp.get("key_result").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[kr],
                &["id", "name", "steps_current", "steps_end"],
            ))
        }

        "clickup_goal_delete_kr" => {
            let kr_id = args
                .get("kr_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: kr_id")?;
            client
                .delete(&format!("/v2/key_result/{}", kr_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Key result {} deleted", kr_id)}))
        }

        "clickup_time_get" => {
            let team_id = resolve_workspace(args)?;
            let timer_id = args
                .get("timer_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: timer_id")?;
            let resp = client
                .get(&format!("/v2/team/{}/time_entries/{}", team_id, timer_id))
                .await
                .map_err(|e| e.to_string())?;
            let data = resp.get("data").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[data],
                &["id", "task", "duration", "start", "end", "billable"],
            ))
        }

        "clickup_time_create" => {
            let team_id = resolve_workspace(args)?;
            let start = args
                .get("start")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: start")?;
            let duration = args
                .get("duration")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: duration")?;
            let mut body = json!({"start": start, "duration": duration});
            let mut custom_q = None;
            if args.get("task_id").and_then(|v| v.as_str()).is_some() {
                let (task_id, q) = resolve_task(args, "task_id")?;
                body["tid"] = json!(task_id);
                custom_q = q;
            }
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["description"] = json!(desc);
            }
            if let Some(billable) = args.get("billable").and_then(|v| v.as_bool()) {
                body["billable"] = json!(billable);
            }
            let path = match custom_q {
                Some(q) => format!("/v2/team/{}/time_entries?{}", team_id, q),
                None => format!("/v2/team/{}/time_entries", team_id),
            };
            let resp = client.post(&path, &body).await.map_err(|e| e.to_string())?;
            let data = resp.get("data").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[data],
                &["id", "task", "duration", "start", "billable"],
            ))
        }

        "clickup_time_update" => {
            let team_id = resolve_workspace(args)?;
            let timer_id = args
                .get("timer_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: timer_id")?;
            // Spec: `tags` is required; an empty "add" leaves tags untouched.
            // start and end must be sent together (#161).
            let mut body = json!({"tags": [], "tag_action": "add"});
            let start = args.get("start").and_then(|v| v.as_i64());
            let end = args.get("end").and_then(|v| v.as_i64());
            match (start, end) {
                (Some(s), Some(e)) => {
                    body["start"] = json!(s);
                    body["end"] = json!(e);
                }
                (None, None) => {}
                _ => return Err("start and end must be provided together".to_string()),
            }
            if let Some(duration) = args.get("duration").and_then(|v| v.as_i64()) {
                body["duration"] = json!(duration);
            }
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["description"] = json!(desc);
            }
            if let Some(billable) = args.get("billable").and_then(|v| v.as_bool()) {
                body["billable"] = json!(billable);
            }
            // Only the placeholder tags/tag_action: nothing to change (#176).
            if body.as_object().is_some_and(|o| o.len() == 2) {
                return Err(crate::commands::no_changes(
                    "clickup_time_update",
                    "start/end, duration, description, billable",
                )
                .to_string());
            }
            let resp = client
                .put(
                    &format!("/v2/team/{}/time_entries/{}", team_id, timer_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            let data = resp.get("data").cloned().unwrap_or(resp);
            Ok(compact_items(
                &[data],
                &["id", "task", "duration", "start", "billable"],
            ))
        }

        "clickup_time_delete" => {
            let team_id = resolve_workspace(args)?;
            let timer_id = args
                .get("timer_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: timer_id")?;
            client
                .delete(&format!("/v2/team/{}/time_entries/{}", team_id, timer_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Time entry {} deleted", timer_id)}))
        }

        "clickup_view_get" => {
            let view_id = args
                .get("view_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: view_id")?;
            let resp = client
                .get(&format!("/v2/view/{}", view_id))
                .await
                .map_err(|e| e.to_string())?;
            let view = resp.get("view").cloned().unwrap_or(resp);
            Ok(compact_items(&[view], &["id", "name", "type"]))
        }

        "clickup_view_create" => {
            let scope = args
                .get("scope")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: scope")?;
            // `scope` is spliced into the path; only the four documented
            // view parents are valid.
            if !matches!(scope, "team" | "space" | "folder" | "list") {
                return Err(format!(
                    "Invalid scope '{}'. Valid: team, space, folder, list",
                    scope
                ));
            }
            let scope_id = args
                .get("scope_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: scope_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let view_type = args
                .get("type")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: type")?;
            // ClickUp's view-create endpoint requires grouping / divide /
            // sorting / filters / columns / team_sidebar / settings. Reuse
            // the CLI helper for the documented neutral defaults so the MCP
            // tool also succeeds with just name + type.
            let body = crate::commands::view::default_view_body(name, view_type);
            let resp = client
                .post(&format!("/v2/{}/{}/view", scope, scope_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            let view = resp.get("view").cloned().unwrap_or(resp);
            Ok(compact_items(&[view], &["id", "name", "type"]))
        }

        "clickup_view_update" => {
            let view_id = args
                .get("view_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: view_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let view_type = args
                .get("type")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: type")?;
            // PUT replaces the whole view: merge onto the current config (#161).
            let body = crate::commands::view::full_view_update_body(
                client,
                view_id,
                Some(name),
                Some(view_type),
            )
            .await
            .map_err(|e| e.to_string())?;
            let resp = client
                .put(&format!("/v2/view/{}", view_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            let view = resp.get("view").cloned().unwrap_or(resp);
            Ok(compact_items(&[view], &["id", "name", "type"]))
        }

        "clickup_view_delete" => {
            let view_id = args
                .get("view_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: view_id")?;
            client
                .delete(&format!("/v2/view/{}", view_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("View {} deleted", view_id)}))
        }

        "clickup_doc_create" => {
            let team_id = resolve_workspace(args)?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let mut body = json!({"name": name});
            if let Some(parent) = args.get("parent") {
                body["parent"] = crate::commands::doc::validate_doc_parent(parent)?;
            }
            if let Some(vis) = args.get("visibility").and_then(|v| v.as_str()) {
                body["visibility"] = json!(crate::commands::doc::normalize_doc_visibility(vis)?);
            }
            let resp = client
                .post(&format!("/v3/workspaces/{}/docs", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_doc_add_page" => {
            let team_id = resolve_workspace(args)?;
            let doc_id = args
                .get("doc_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: doc_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let mut body = json!({"name": name});
            if let Some(content) = args.get("content").and_then(|v| v.as_str()) {
                body["content"] = json!(content);
            }
            if let Some(subtitle) = args.get("sub_title").and_then(|v| v.as_str()) {
                body["sub_title"] = json!(subtitle);
            }
            if let Some(parent_page_id) = args.get("parent_page_id").and_then(|v| v.as_str()) {
                body["parent_page_id"] = json!(parent_page_id);
            }
            let resp = client
                .post(
                    &format!("/v3/workspaces/{}/docs/{}/pages", team_id, doc_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_doc_edit_page" => {
            let team_id = resolve_workspace(args)?;
            let doc_id = args
                .get("doc_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: doc_id")?;
            let page_id = args
                .get("page_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: page_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(content) = args.get("content").and_then(|v| v.as_str()) {
                body["content"] = json!(content);
            }
            if let Some(mode) = args.get("mode").and_then(|v| v.as_str()) {
                let allowed = ["replace", "append", "prepend"];
                if !allowed.contains(&mode) {
                    return Err(format!(
                        "Invalid mode '{}'. Valid values: {}",
                        mode,
                        allowed.join(", ")
                    ));
                }
                body["content_edit_mode"] = json!(mode);
            }
            let resp = client
                .put(
                    &format!(
                        "/v3/workspaces/{}/docs/{}/pages/{}",
                        team_id, doc_id, page_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_doc_embed_image" => {
            let team_id = resolve_workspace(args)?;
            let doc_id = args
                .get("doc_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: doc_id")?;
            let page_id = args
                .get("page_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: page_id")?;
            let file_path = args
                .get("file_path")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: file_path")?;
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("append");
            if !["append", "prepend"].contains(&mode) {
                return Err(format!(
                    "Invalid mode '{}'. Valid values: append, prepend",
                    mode
                ));
            }
            let upload_path = match custom_q {
                Some(q) => format!("/v2/task/{}/attachment?{}", task_id, q),
                None => format!("/v2/task/{}/attachment", task_id),
            };
            let uploaded = client
                .upload_file(&upload_path, std::path::Path::new(file_path))
                .await
                .map_err(|e| e.to_string())?;
            let url = uploaded
                .get("url")
                .and_then(|u| u.as_str())
                .ok_or_else(|| {
                    format!(
                        "The image was uploaded to task {} but ClickUp returned no attachment URL; check the task's attachments before retrying, or the image will be attached twice",
                        task_id
                    )
                })?
                .to_string();
            let alt = args
                .get("alt")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    std::path::Path::new(file_path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                });
            let body = json!({
                "content": crate::commands::doc::embed_snippet(&alt, &url),
                "content_edit_mode": mode,
            });
            client
                .put(
                    &format!(
                        "/v3/workspaces/{}/docs/{}/pages/{}",
                        team_id, doc_id, page_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| {
                    format!(
                        "Image uploaded to {} but embedding it in page {} failed: {}. \
                         Retry via clickup_doc_edit_page with content '\\n![{}]({})\\n' \
                         (newline-wrapped so ClickUp converts it) and mode '{}' \
                         instead of re-uploading.",
                        url, page_id, e, alt, url, mode
                    )
                })?;
            Ok(json!({
                "message": "Image embedded",
                "attachment_id": uploaded.get("id"),
                "url": url,
                "page_id": page_id,
                "mode": mode
            }))
        }

        "clickup_chat_channel_create" => {
            let team_id = resolve_workspace(args)?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let mut body = json!({"name": name});
            if let Some(topic) = args.get("topic").and_then(|v| v.as_str()) {
                body["topic"] = json!(topic);
            }
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["description"] = json!(desc);
            }
            if let Some(vis) = args.get("visibility").and_then(|v| v.as_str()) {
                body["visibility"] =
                    json!(crate::commands::chat::normalize_channel_visibility(vis)?);
            }
            let resp = client
                .post(&format!("/v3/workspaces/{}/chat/channels", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[crate::output::unwrap_key(resp, "data")],
                &["id", "name", "visibility"],
            ))
        }

        "clickup_chat_channel_get" => {
            let team_id = resolve_workspace(args)?;
            let channel_id = args
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: channel_id")?;
            let resp = client
                .get(&format!(
                    "/v3/workspaces/{}/chat/channels/{}",
                    team_id, channel_id
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[crate::output::unwrap_key(resp, "data")],
                &["id", "name", "visibility"],
            ))
        }

        "clickup_chat_channel_update" => {
            let team_id = resolve_workspace(args)?;
            let channel_id = args
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: channel_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(topic) = args.get("topic").and_then(|v| v.as_str()) {
                body["topic"] = json!(topic);
            }
            if let Some(desc) = args.get("description").and_then(|v| v.as_str()) {
                body["description"] = json!(desc);
            }
            if let Some(vis) = args.get("visibility").and_then(|v| v.as_str()) {
                body["visibility"] =
                    json!(crate::commands::chat::normalize_channel_visibility(vis)?);
            }
            if body.as_object().is_some_and(|o| o.is_empty()) {
                return Err(crate::commands::no_changes(
                    "clickup_chat_channel_update",
                    "name, topic, description, visibility",
                )
                .to_string());
            }
            let resp = client
                .patch(
                    &format!("/v3/workspaces/{}/chat/channels/{}", team_id, channel_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[crate::output::unwrap_key(resp, "data")],
                &["id", "name"],
            ))
        }

        "clickup_chat_channel_delete" => {
            let team_id = resolve_workspace(args)?;
            let channel_id = args
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: channel_id")?;
            client
                .delete(&format!(
                    "/v3/workspaces/{}/chat/channels/{}",
                    team_id, channel_id
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Channel {} deleted", channel_id)}))
        }

        "clickup_chat_message_list" => {
            let team_id = resolve_workspace(args)?;
            let channel_id = args
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: channel_id")?
                .to_string();
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data", "messages"],
                &["id", "content", "date"],
                |cursor| match cursor {
                    Some(c) => format!(
                        "/v3/workspaces/{}/chat/channels/{}/messages?cursor={}",
                        team_id, channel_id, c
                    ),
                    None => format!(
                        "/v3/workspaces/{}/chat/channels/{}/messages",
                        team_id, channel_id
                    ),
                },
            )
            .await
        }

        "clickup_chat_message_send" => {
            let team_id = resolve_workspace(args)?;
            let channel_id = args
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: channel_id")?;
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: content")?;
            let msg_type = args
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("message");
            if !matches!(msg_type, "message" | "post") {
                return Err(format!("Invalid type '{}'. Valid: message, post", msg_type));
            }
            let body = json!({"content": content, "type": msg_type});
            let resp = client
                .post(
                    &format!(
                        "/v3/workspaces/{}/chat/channels/{}/messages",
                        team_id, channel_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": "Message sent", "id": resp.get("id")}))
        }

        "clickup_chat_message_delete" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?;
            client
                .delete(&format!(
                    "/v3/workspaces/{}/chat/messages/{}",
                    team_id, message_id
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Message {} deleted", message_id)}))
        }

        "clickup_chat_dm" => {
            let team_id = resolve_workspace(args)?;
            let user_ids = args
                .get("user_ids")
                .and_then(|v| v.as_array())
                .ok_or("Missing required parameter: user_ids (array of user id strings)")?;
            if user_ids.is_empty() {
                return Err("user_ids must contain at least one user id".to_string());
            }
            // Spec: user_ids is a string array; accept numbers too (#161).
            let user_ids: Vec<String> = user_ids
                .iter()
                .map(|v| match v {
                    Value::String(s) => Ok(s.clone()),
                    Value::Number(n) => Ok(n.to_string()),
                    other => Err(format!(
                        "user_ids entries must be strings or numbers, got {}",
                        other
                    )),
                })
                .collect::<Result<_, _>>()?;
            let body = json!({"user_ids": user_ids});
            let resp = client
                .post(
                    &format!("/v3/workspaces/{}/chat/channels/direct_message", team_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            let channel = resp.get("data").cloned().unwrap_or(resp);
            Ok(json!({"message": "DM channel ready", "id": channel.get("id"), "channel": channel}))
        }

        "clickup_webhook_create" => {
            let team_id = resolve_workspace(args)?;
            let endpoint = args
                .get("endpoint")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: endpoint")?;
            let events = args
                .get("events")
                .ok_or("Missing required parameter: events")?;
            // The spec requires events; an empty list subscribes to nothing (#176).
            if !events.as_array().is_some_and(|a| {
                !a.is_empty()
                    && a.iter()
                        .all(|e| e.as_str().is_some_and(|s| !s.trim().is_empty()))
            }) {
                return Err(
                    "events must be a non-empty array of non-blank event names (use [\"*\"] for all)"
                        .to_string(),
                );
            }
            let mut body = json!({"endpoint": endpoint, "events": events});
            // Spec: space_id / folder_id / list_id are integers; task_id
            // stays a string (#161). Accept a number or a numeric string.
            for key in ["space_id", "folder_id", "list_id"] {
                match args.get(key) {
                    None | Some(Value::Null) => {}
                    Some(v) => {
                        let id = v
                            .as_i64()
                            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                            .ok_or_else(|| format!("{} must be a numeric ID, got {}", key, v))?;
                        body[key] = json!(id);
                    }
                }
            }
            if let Some(task_id) = args.get("task_id").and_then(|v| v.as_str()) {
                body["task_id"] = json!(task_id);
            }
            let resp = client
                .post(&format!("/v2/team/{}/webhook", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            let webhook =
                crate::output::normalize_webhook(crate::output::unwrap_key(resp, "webhook"));
            Ok(compact_items(
                &[webhook],
                &["id", "endpoint", "events", "status"],
            ))
        }

        "clickup_webhook_update" => {
            let webhook_id = args
                .get("webhook_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: webhook_id")?;
            let mut body = json!({});
            if let Some(endpoint) = args.get("endpoint").and_then(|v| v.as_str()) {
                body["endpoint"] = json!(endpoint);
            }
            if let Some(events) = args.get("events") {
                body["events"] = events.clone();
            }
            if let Some(status) = args.get("status").and_then(|v| v.as_str()) {
                body["status"] = json!(status);
            }
            let resp = client
                .put(&format!("/v2/webhook/{}", webhook_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            let webhook =
                crate::output::normalize_webhook(crate::output::unwrap_key(resp, "webhook"));
            Ok(compact_items(
                &[webhook],
                &["id", "endpoint", "events", "status"],
            ))
        }

        "clickup_webhook_delete" => {
            let webhook_id = args
                .get("webhook_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: webhook_id")?;
            client
                .delete(&format!("/v2/webhook/{}", webhook_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Webhook {} deleted", webhook_id)}))
        }

        "clickup_checklist_add_item" => {
            let checklist_id = args
                .get("checklist_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: checklist_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let mut body = json!({"name": name});
            if let Some(assignee) = args.get("assignee").and_then(|v| v.as_i64()) {
                body["assignee"] = json!(assignee);
            }
            let resp = client
                .post(
                    &format!("/v2/checklist/{}/checklist_item", checklist_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            let checklist = resp.get("checklist").cloned().unwrap_or(resp);
            // The API returns the whole checklist; report the new item so
            // its id can feed update_item/delete_item (#174).
            match crate::commands::checklist::find_added_item(&checklist, name) {
                Some(item) => Ok(compact_items(
                    &[item],
                    &["id", "name", "resolved", "assignee"],
                )),
                None => Ok(json!({
                    "message": crate::commands::checklist::added_item_missing_note(checklist_id, name),
                })),
            }
        }

        "clickup_checklist_update_item" => {
            let checklist_id = args
                .get("checklist_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: checklist_id")?;
            let item_id = args
                .get("item_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: item_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(resolved) = args.get("resolved").and_then(|v| v.as_bool()) {
                body["resolved"] = json!(resolved);
            }
            if let Some(assignee) = args.get("assignee").and_then(|v| v.as_i64()) {
                body["assignee"] = json!(assignee);
            }
            if let Some(parent) = args.get("parent").and_then(|v| v.as_str()) {
                body["parent"] = json!(parent);
            }
            if body.as_object().is_some_and(|o| o.is_empty()) {
                return Err(crate::commands::no_changes(
                    "clickup_checklist_update_item",
                    "name, resolved, assignee, parent",
                )
                .to_string());
            }
            client
                .put(
                    &format!("/v2/checklist/{}/checklist_item/{}", checklist_id, item_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Checklist item {} updated", item_id)}))
        }

        "clickup_checklist_delete_item" => {
            let checklist_id = args
                .get("checklist_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: checklist_id")?;
            let item_id = args
                .get("item_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: item_id")?;
            client
                .delete(&format!(
                    "/v2/checklist/{}/checklist_item/{}",
                    checklist_id, item_id
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Checklist item {} deleted", item_id)}))
        }

        "clickup_user_get" => {
            let team_id = resolve_workspace(args)?;
            let user_id = args
                .get("user_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: user_id")?;
            let resp = client
                .get(&format!("/v2/team/{}/user/{}", team_id, user_id))
                .await
                .map_err(|e| e.to_string())?;
            let user = crate::output::unwrap_member_user(resp, "member");
            Ok(compact_items(
                &[user],
                &["id", "username", "email", "role", "custom_role?"],
            ))
        }

        "clickup_workspace_seats" => {
            let team_id = resolve_workspace(args)?;
            let resp = client
                .get(&format!("/v2/team/{}/seats", team_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!(resp))
        }

        "clickup_workspace_plan" => {
            let team_id = resolve_workspace(args)?;
            let resp = client
                .get(&format!("/v2/team/{}/plan", team_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!(resp))
        }

        "clickup_tag_create" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let body = crate::commands::tag::tag_create_body(
                name,
                args.get("tag_fg").and_then(|v| v.as_str()),
                args.get("tag_bg").and_then(|v| v.as_str()),
            );
            client
                .post(&format!("/v2/space/{}/tag", space_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Tag '{}' created in space {}", name, space_id)}))
        }

        "clickup_tag_update" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let tag_name = args
                .get("tag_name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: tag_name")?;
            // ClickUp's tag UPDATE endpoint uses `fg_color` / `bg_color`,
            // unlike CREATE which uses `tag_fg` / `tag_bg`. (Quirk confirmed
            // against the OpenAPI spec.) Keep the input arg names matching
            // CREATE for caller ergonomics; translate on the wire. The spec
            // requires all three, so missing ones keep the current values.
            let (body, path_name) = crate::commands::tag::tag_update_body(
                client,
                space_id,
                tag_name,
                args.get("name").and_then(|v| v.as_str()),
                args.get("tag_fg").and_then(|v| v.as_str()),
                args.get("tag_bg").and_then(|v| v.as_str()),
            )
            .await
            .map_err(|e| e.to_string())?;
            client
                .put(
                    &format!(
                        "/v2/space/{}/tag/{}",
                        space_id,
                        encode_path_segment(&path_name)
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Tag '{}' updated", path_name)}))
        }

        "clickup_tag_delete" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let tag_name = args
                .get("tag_name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: tag_name")?;
            client
                .delete(&format!(
                    "/v2/space/{}/tag/{}",
                    space_id,
                    encode_path_segment(tag_name)
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Tag '{}' deleted from space {}", tag_name, space_id)}))
        }

        "clickup_field_unset" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let field_id = args
                .get("field_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: field_id")?;
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}/field/{}?{}", task_id, field_id, q),
                None => format!("/v2/task/{}/field/{}", task_id, field_id),
            };
            client.delete(&path).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Field {} unset on task {}", field_id, task_id)}))
        }

        "clickup_attachment_list" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            // ClickUp has no dedicated list-attachments endpoint. The `attachments`
            // array is returned inline by GET /v2/task/{id}, per the API docs.
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}?{}", task_id, q),
                None => format!("/v2/task/{}", task_id),
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            let attachments = resp
                .get("attachments")
                .and_then(|a| a.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(&attachments, &["id", "title", "url", "date"]))
        }

        "clickup_shared_list" => {
            let team_id = resolve_workspace(args)?;
            let resp = client
                .get(&format!("/v2/team/{}/shared", team_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!(resp))
        }

        "clickup_group_list" => {
            let team_id = resolve_workspace(args)?;
            let mut qs = format!("team_id={}", team_id);
            if let Some(group_ids) = args.get("group_ids").and_then(|v| v.as_array()) {
                for id in group_ids {
                    if let Some(id) = id.as_str() {
                        qs.push_str(&format!("&group_ids[]={}", encode_query_value(id)));
                    }
                }
            }
            let resp = client
                .get(&format!("/v2/group?{}", qs))
                .await
                .map_err(|e| e.to_string())?;
            let groups = resp
                .get("groups")
                .and_then(|g| g.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(&groups, &["id", "name", "members"]))
        }

        "clickup_group_create" => {
            let team_id = resolve_workspace(args)?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            // The spec requires `members`; send [] when none are given.
            let members = args.get("member_ids").cloned().unwrap_or_else(|| json!([]));
            let body = json!({"name": name, "members": members});
            let resp = client
                .post(&format!("/v2/team/{}/group", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_group_update" => {
            let group_id = args
                .get("group_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: group_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            // Empty or null add/rem lists are no change (#176).
            let given = |key: &str| {
                args.get(key)
                    .filter(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
                    .cloned()
            };
            let (add, rem) = (given("add_members"), given("rem_members"));
            if add.is_some() || rem.is_some() {
                body["members"] = json!({
                    "add": add.unwrap_or(json!([])),
                    "rem": rem.unwrap_or(json!([])),
                });
            }
            if body.as_object().is_some_and(|o| o.is_empty()) {
                return Err(crate::commands::no_changes(
                    "clickup_group_update",
                    "name, add_members, rem_members",
                )
                .to_string());
            }
            let resp = client
                .put(&format!("/v2/group/{}", group_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_group_delete" => {
            let group_id = args
                .get("group_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: group_id")?;
            client
                .delete(&format!("/v2/group/{}", group_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Group {} deleted", group_id)}))
        }

        "clickup_role_list" => {
            let team_id = resolve_workspace(args)?;
            let resp = client
                .get(&format!("/v2/team/{}/customroles", team_id))
                .await
                .map_err(|e| e.to_string())?;
            let roles = resp
                .get("custom_roles")
                .and_then(|r| r.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(&roles, &["id", "name"]))
        }

        "clickup_guest_get" => {
            let team_id = resolve_workspace(args)?;
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            let resp = client
                .get(&format!("/v2/team/{}/guest/{}", team_id, guest_id))
                .await
                .map_err(|e| e.to_string())?;
            let user = crate::output::unwrap_member_user(resp, "guest");
            Ok(compact_items(
                &[user],
                &["id", "username", "email", "role", "custom_role?"],
            ))
        }

        "clickup_task_time_in_status" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}/time_in_status?{}", task_id, q),
                None => format!("/v2/task/{}/time_in_status", task_id),
            };
            let resp = client.get(&path).await.map_err(|e| e.to_string())?;
            Ok(resp)
        }

        "clickup_task_move" => {
            let team_id = resolve_workspace(args)?;
            let raw = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: task_id")?;
            // The v3 home_list endpoint has no documented custom-ID support
            // (issue #104): strip CU- prefixes, reject custom-format IDs.
            let task = git::parse_task_id(raw);
            if task.is_custom {
                return Err(git::custom_id_unsupported(
                    &task.raw,
                    "clickup_task_move",
                    "clickup_task_get",
                ));
            }
            let task_id = task.id;
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let mut mappings = Vec::new();
            if let Some(arr) = args.get("status_mappings").and_then(|v| v.as_array()) {
                for (i, m) in arr.iter().enumerate() {
                    let field = |k: &str| {
                        m.get(k)
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| format!("status_mappings[{}] missing '{}'", i, k))
                    };
                    mappings.push(json!({
                        "source_status_id": field("source_status_id")?,
                        "destination_status_id": field("destination_status_id")?,
                    }));
                }
            }
            let body = crate::commands::task::move_task_body(
                args.get("move_custom_fields")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                args.get("custom_fields_to_move")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default(),
                mappings,
            );
            client
                .put(
                    &format!(
                        "/v3/workspaces/{}/tasks/{}/home_list/{}",
                        team_id, task_id, list_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Task {} moved to list {}", task_id, list_id)}))
        }

        "clickup_task_set_estimate" => {
            // Resolve once so the message + URL both see the normalised id and
            // any custom-task-id query fragment lands on the v2 path.
            let (task_id, custom_query) = resolve_task(args, "task_id")?;
            // Integer, numeric string or "unassigned"; anything else is an
            // error rather than a silent fall-through to the task-level path.
            const BAD_USER_ID: &str = "user_id must be an integer user id or \"unassigned\"";
            let user_id = match args.get("user_id") {
                None | Some(Value::Null) => None,
                Some(Value::Number(n)) => Some(json!(n.as_i64().ok_or(BAD_USER_ID)?)),
                Some(Value::String(s)) => {
                    Some(crate::commands::task::estimate_assignee(s).map_err(|_| BAD_USER_ID)?)
                }
                Some(_) => return Err(BAD_USER_ID.to_string()),
            };
            let time_estimate = args
                .get("time_estimate")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: time_estimate")?;

            if let Some(user_id) = user_id {
                // The v3 per-user endpoint has no documented custom-ID
                // support (issue #104); the flag-less v2 branch below keeps
                // it via the query fragment.
                if custom_query.is_some() {
                    return Err(git::custom_id_unsupported(
                        &task_id,
                        "clickup_task_set_estimate with user_id",
                        "clickup_task_get",
                    ));
                }
                let team_id = resolve_workspace(args)?;
                // Spec body is a bare array of {assignee, time} (#161).
                let body = json!([{"assignee": user_id, "time": time_estimate}]);
                client
                    .patch(
                        &format!(
                            "/v3/workspaces/{}/tasks/{}/time_estimates_by_user",
                            team_id, task_id
                        ),
                        &body,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                let body = json!({"time_estimate": time_estimate});
                let path = match custom_query {
                    Some(q) => format!("/v2/task/{}?{}", task_id, q),
                    None => format!("/v2/task/{}", task_id),
                };
                client.put(&path, &body).await.map_err(|e| e.to_string())?;
            }
            Ok(json!({"message": format!("Time estimate set for task {}", task_id)}))
        }

        "clickup_task_replace_estimates" => {
            let team_id = resolve_workspace(args)?;
            let raw = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: task_id")?;
            // v3 endpoint, no documented custom-ID support (issue #104).
            let task = git::parse_task_id(raw);
            if task.is_custom {
                return Err(git::custom_id_unsupported(
                    &task.raw,
                    "clickup_task_replace_estimates",
                    "clickup_task_get",
                ));
            }
            let task_id = task.id;
            // ClickUp's spec body is an ARRAY of {assignee, time}.
            // The previous shape {time_estimates: [{user_id, time_estimate}]}
            // had the wrong field names and the wrong wrapping, and it only
            // accepted a single user, silently erasing all other estimates.
            let estimates = args
                .get("estimates")
                .and_then(|v| v.as_array())
                .ok_or("Missing required parameter: estimates (array of {assignee, time})")?;
            if estimates.is_empty() {
                return Err(
                    "estimates must contain at least one {assignee, time} entry".to_string()
                );
            }
            let body = Value::Array(estimates.clone());
            client
                .put(
                    &format!(
                        "/v3/workspaces/{}/tasks/{}/time_estimates_by_user",
                        team_id, task_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Time estimates replaced for task {}", task_id)}))
        }

        "clickup_auth_check" => {
            client.get("/v2/user").await.map_err(|e| e.to_string())?;
            Ok(json!({"message": "Token valid"}))
        }

        "clickup_checklist_update" => {
            let checklist_id = args
                .get("checklist_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: checklist_id")?;
            let mut body = json!({});
            if let Some(name) = args.get("name").and_then(|v| v.as_str()) {
                body["name"] = json!(name);
            }
            if let Some(position) = args.get("position").and_then(|v| v.as_i64()) {
                body["position"] = json!(position);
            }
            if body.as_object().is_some_and(|o| o.is_empty()) {
                return Err(crate::commands::no_changes(
                    "clickup_checklist_update",
                    "name, position",
                )
                .to_string());
            }
            let resp = client
                .put(&format!("/v2/checklist/{}", checklist_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            let checklist = resp.get("checklist").cloned().unwrap_or(resp);
            Ok(compact_items(&[checklist], &["id", "name"]))
        }

        "clickup_comment_replies" => {
            let comment_id = args
                .get("comment_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: comment_id")?
                .to_string();
            let sargs = pagination::StartIdArgs::from_args(args);
            pagination::start_id_dispatch(
                &sargs,
                client,
                // `comments` first (current shape), `replies` as legacy fallback.
                "comments",
                &["id", "user", "date", "comment_text"],
                |start, start_id| match (start, start_id) {
                    (Some(s), Some(sid)) => format!(
                        "/v2/comment/{}/reply?start={}&start_id={}",
                        comment_id, s, sid
                    ),
                    _ => format!("/v2/comment/{}/reply", comment_id),
                },
            )
            .await
        }

        "clickup_comment_reply" => {
            let comment_id = args
                .get("comment_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: comment_id")?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: text")?;
            let markdown = args
                .get("markdown")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // Resolve `@Display Name` / `<@id>` against the workspace roster
            // into tag ops (plain or markdown mode), then keep the normal body.
            let ws = resolve_workspace(args).ok();
            let (mut body, mention_warning) = crate::commands::comment::comment_body_enriched(
                client,
                ws.as_deref(),
                markdown,
                text,
                comment_link_preview(args)?,
            )
            .await;
            if let Some(assignee) = args.get("assignee").and_then(|v| v.as_i64()) {
                body["assignee"] = json!(assignee);
            }
            // notify_all is a required field of Create Threaded Comment (#161).
            let notify_all = args
                .get("notify_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            body["notify_all"] = json!(notify_all);
            let resp = client
                .post(&format!("/v2/comment/{}/reply", comment_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(with_mention_warning(
                json!({"message": "Reply posted", "id": resp.get("id")}),
                mention_warning,
            ))
        }

        "clickup_chat_channel_list" => {
            let team_id = resolve_workspace(args)?;
            let include_closed = args.get("include_closed").and_then(|v| v.as_bool());
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data", "channels"],
                &["id", "name", "type"],
                |cursor| {
                    let mut qs = String::new();
                    if let Some(ic) = include_closed {
                        qs.push_str(&format!("&include_closed={}", ic));
                    }
                    if let Some(c) = cursor {
                        qs.push_str(&format!("&cursor={}", c));
                    }
                    let query = qs.trim_start_matches('&');
                    if query.is_empty() {
                        format!("/v3/workspaces/{}/chat/channels", team_id)
                    } else {
                        format!("/v3/workspaces/{}/chat/channels?{}", team_id, query)
                    }
                },
            )
            .await
        }

        "clickup_chat_channel_followers" => {
            let team_id = resolve_workspace(args)?;
            let channel_id = args
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: channel_id")?
                .to_string();
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data"],
                &["id", "name", "username", "email"],
                |cursor| match cursor {
                    Some(c) => format!(
                        "/v3/workspaces/{}/chat/channels/{}/followers?cursor={}",
                        team_id, channel_id, c
                    ),
                    None => format!(
                        "/v3/workspaces/{}/chat/channels/{}/followers",
                        team_id, channel_id
                    ),
                },
            )
            .await
        }

        "clickup_chat_channel_members" => {
            let team_id = resolve_workspace(args)?;
            let channel_id = args
                .get("channel_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: channel_id")?
                .to_string();
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data"],
                &["id", "name", "username", "email"],
                |cursor| match cursor {
                    Some(c) => format!(
                        "/v3/workspaces/{}/chat/channels/{}/members?cursor={}",
                        team_id, channel_id, c
                    ),
                    None => format!(
                        "/v3/workspaces/{}/chat/channels/{}/members",
                        team_id, channel_id
                    ),
                },
            )
            .await
        }

        "clickup_chat_message_update" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: text")?;
            let body = json!({"content": text});
            client
                .patch(
                    &format!("/v3/workspaces/{}/chat/messages/{}", team_id, message_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Message {} updated", message_id)}))
        }

        "clickup_chat_reaction_list" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?
                .to_string();
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data"],
                &["reaction", "user_id", "date"],
                |cursor| match cursor {
                    Some(c) => format!(
                        "/v3/workspaces/{}/chat/messages/{}/reactions?cursor={}",
                        team_id, message_id, c
                    ),
                    None => format!(
                        "/v3/workspaces/{}/chat/messages/{}/reactions",
                        team_id, message_id
                    ),
                },
            )
            .await
        }

        "clickup_chat_reaction_add" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?;
            let emoji = args
                .get("emoji")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: emoji")?;
            let body = json!({"reaction": emoji});
            client
                .post(
                    &format!(
                        "/v3/workspaces/{}/chat/messages/{}/reactions",
                        team_id, message_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Reaction '{}' added to message {}", emoji, message_id)}))
        }

        "clickup_chat_reaction_remove" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?;
            let emoji = args
                .get("emoji")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: emoji")?;
            // Emoji typically contain bytes outside the URL path's unreserved
            // set; percent-encode the segment so the request is well-formed.
            let encoded_emoji = encode_query_value(emoji);
            client
                .delete(&format!(
                    "/v3/workspaces/{}/chat/messages/{}/reactions/{}",
                    team_id, message_id, encoded_emoji
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(
                json!({"message": format!("Reaction '{}' removed from message {}", emoji, message_id)}),
            )
        }

        "clickup_chat_reply_list" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?
                .to_string();
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data", "replies"],
                &["id", "content", "date"],
                |cursor| match cursor {
                    Some(c) => format!(
                        "/v3/workspaces/{}/chat/messages/{}/replies?cursor={}",
                        team_id, message_id, c
                    ),
                    None => format!(
                        "/v3/workspaces/{}/chat/messages/{}/replies",
                        team_id, message_id
                    ),
                },
            )
            .await
        }

        "clickup_chat_reply_send" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: text")?;
            let msg_type = args
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("message");
            if !matches!(msg_type, "message" | "post") {
                return Err(format!("Invalid type '{}'. Valid: message, post", msg_type));
            }
            // `type` is required by the replies endpoint (#161).
            let body = json!({"content": text, "type": msg_type});
            let resp = client
                .post(
                    &format!(
                        "/v3/workspaces/{}/chat/messages/{}/replies",
                        team_id, message_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": "Reply sent", "id": resp.get("id")}))
        }

        "clickup_chat_tagged_users" => {
            let team_id = resolve_workspace(args)?;
            let message_id = args
                .get("message_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: message_id")?
                .to_string();
            let cargs = pagination::CursorArgs::from_args(args);
            pagination::cursor_dispatch(
                &cargs,
                client,
                &["data"],
                &["id", "name", "username", "email"],
                |cursor| match cursor {
                    Some(c) => format!(
                        "/v3/workspaces/{}/chat/messages/{}/tagged_users?cursor={}",
                        team_id, message_id, c
                    ),
                    None => format!(
                        "/v3/workspaces/{}/chat/messages/{}/tagged_users",
                        team_id, message_id
                    ),
                },
            )
            .await
        }

        "clickup_time_current" => {
            let team_id = resolve_workspace(args)?;
            let resp = client
                .get(&format!("/v2/team/{}/time_entries/current", team_id))
                .await
                .map_err(|e| e.to_string())?;
            // No running timer is `{"data": null}` or no `data` key: return
            // an empty list, not a row of "-" placeholders (#170).
            let items: Vec<Value> = resp
                .get("data")
                .filter(|d| !d.is_null())
                .cloned()
                .into_iter()
                .collect();
            Ok(compact_items(
                &items,
                &["id", "task", "duration", "start", "billable"],
            ))
        }

        "clickup_time_tags" => {
            let team_id = resolve_workspace(args)?;
            let resp = client
                .get(&format!("/v2/team/{}/time_entries/tags", team_id))
                .await
                .map_err(|e| e.to_string())?;
            let tags = resp
                .get("data")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(&tags, &["name"]))
        }

        "clickup_time_add_tags" => {
            let team_id = resolve_workspace(args)?;
            let entry_ids = args
                .get("entry_ids")
                .and_then(|v| v.as_array())
                .ok_or("Missing required parameter: entry_ids")?;
            let tag_names = args
                .get("tag_names")
                .and_then(|v| v.as_array())
                .ok_or("Missing required parameter: tag_names")?;
            let tag_fg = args.get("tag_fg").and_then(|v| v.as_str());
            let tag_bg = args.get("tag_bg").and_then(|v| v.as_str());
            let names: Vec<String> = tag_names
                .iter()
                .filter_map(|n| n.as_str())
                .map(str::to_string)
                .collect();
            if names.is_empty() {
                return Err("tag_names must list at least one tag name".to_string());
            }
            // The spec requires tag_fg and tag_bg on every tag (#176).
            let tags =
                crate::commands::time::time_tag_objects(client, &team_id, &names, tag_fg, tag_bg)
                    .await
                    .map_err(|e| e.to_string())?;
            let body = json!({"time_entry_ids": entry_ids, "tags": tags});
            client
                .post(&format!("/v2/team/{}/time_entries/tags", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": "Tags added to time entries"}))
        }

        "clickup_time_remove_tags" => {
            let team_id = resolve_workspace(args)?;
            let entry_ids = args
                .get("entry_ids")
                .and_then(|v| v.as_array())
                .ok_or("Missing required parameter: entry_ids")?;
            let tag_names = args
                .get("tag_names")
                .and_then(|v| v.as_array())
                .ok_or("Missing required parameter: tag_names")?;
            let tags: Vec<Value> = tag_names
                .iter()
                .filter_map(|n| n.as_str())
                .map(|n| json!({"name": n}))
                .collect();
            let body = json!({"time_entry_ids": entry_ids, "tags": tags});
            client
                .delete_with_body(&format!("/v2/team/{}/time_entries/tags", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": "Tags removed from time entries"}))
        }

        "clickup_time_rename_tag" => {
            let team_id = resolve_workspace(args)?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let new_name = args
                .get("new_name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: new_name")?;
            // ClickUp's spec marks tag_bg and tag_fg as required on the
            // PUT /v2/team/{ws}/time_entries/tags endpoint, even when the
            // caller only wants to rename. Callers can repeat the existing
            // hex colours to leave them unchanged.
            let tag_bg = args
                .get("tag_bg")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: tag_bg")?;
            let tag_fg = args
                .get("tag_fg")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: tag_fg")?;
            let body =
                json!({"name": name, "new_name": new_name, "tag_bg": tag_bg, "tag_fg": tag_fg});
            client
                .put(&format!("/v2/team/{}/time_entries/tags", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Tag '{}' renamed to '{}'", name, new_name)}))
        }

        "clickup_time_history" => {
            let team_id = resolve_workspace(args)?;
            let timer_id = args
                .get("timer_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: timer_id")?;
            let resp = client
                .get(&format!(
                    "/v2/team/{}/time_entries/{}/history",
                    team_id, timer_id
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(resp)
        }

        "clickup_guest_invite" => {
            let team_id = resolve_workspace(args)?;
            let email = args
                .get("email")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: email")?;
            let mut body = json!({"email": email});
            if let Some(v) = args.get("can_edit_tags").and_then(|v| v.as_bool()) {
                body["can_edit_tags"] = json!(v);
            }
            if let Some(v) = args.get("can_see_time_spent").and_then(|v| v.as_bool()) {
                body["can_see_time_spent"] = json!(v);
            }
            if let Some(v) = args.get("can_create_views").and_then(|v| v.as_bool()) {
                body["can_create_views"] = json!(v);
            }
            if let Some(role_id) = integer_arg(args, "custom_role_id")? {
                body["custom_role_id"] = json!(role_id);
            }
            let resp = client
                .post(&format!("/v2/team/{}/guest", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            // Spec: invite answers `{team: {members: [{user}]}}` (#174).
            match crate::output::invited_user(&resp, "guest", email) {
                Some(user) => Ok(compact_items(
                    &[user],
                    &["id", "username", "email", "role", "custom_role?"],
                )),
                None => Ok(json!({
                    "invited": email,
                    "note": crate::output::invite_unidentified_note(email),
                })),
            }
        }

        "clickup_guest_update" => {
            let team_id = resolve_workspace(args)?;
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            let mut body = json!({});
            if let Some(v) = args.get("can_edit_tags").and_then(|v| v.as_bool()) {
                body["can_edit_tags"] = json!(v);
            }
            if let Some(v) = args.get("can_see_time_spent").and_then(|v| v.as_bool()) {
                body["can_see_time_spent"] = json!(v);
            }
            if let Some(v) = args.get("can_create_views").and_then(|v| v.as_bool()) {
                body["can_create_views"] = json!(v);
            }
            if let Some(role_id) = integer_arg(args, "custom_role_id")? {
                body["custom_role_id"] = json!(role_id);
            }
            if body.as_object().is_some_and(|o| o.is_empty()) {
                return Err(crate::commands::no_changes(
                    "clickup_guest_update",
                    "can_edit_tags, can_see_time_spent, can_create_views, custom_role_id",
                )
                .to_string());
            }
            client
                .put(&format!("/v2/team/{}/guest/{}", team_id, guest_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Guest {} updated", guest_id)}))
        }

        "clickup_guest_remove" => {
            let team_id = resolve_workspace(args)?;
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            client
                .delete(&format!("/v2/team/{}/guest/{}", team_id, guest_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Guest {} removed", guest_id)}))
        }

        "clickup_guest_share_task" => {
            // #169: strip CU- and pass custom IDs with custom_task_ids/team_id.
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let q = custom_q.map(|q| format!("?{}", q)).unwrap_or_default();
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            let permission = args
                .get("permission")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: permission")?;
            let body = json!({"permission_level": permission});
            client
                .post(
                    &format!(
                        "/v2/task/{}/guest/{}{}",
                        encode_path_segment(&task_id),
                        guest_id,
                        q
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Task {} shared with guest {}", task_id, guest_id)}))
        }

        "clickup_guest_unshare_task" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let q = custom_q.map(|q| format!("?{}", q)).unwrap_or_default();
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            client
                .delete(&format!(
                    "/v2/task/{}/guest/{}{}",
                    encode_path_segment(&task_id),
                    guest_id,
                    q
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Guest {} unshared from task {}", guest_id, task_id)}))
        }

        "clickup_guest_share_list" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            let permission = args
                .get("permission")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: permission")?;
            let body = json!({"permission_level": permission});
            client
                .post(&format!("/v2/list/{}/guest/{}", list_id, guest_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("List {} shared with guest {}", list_id, guest_id)}))
        }

        "clickup_guest_unshare_list" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            client
                .delete(&format!("/v2/list/{}/guest/{}", list_id, guest_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Guest {} unshared from list {}", guest_id, list_id)}))
        }

        "clickup_guest_share_folder" => {
            let folder_id = args
                .get("folder_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: folder_id")?;
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            let permission = args
                .get("permission")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: permission")?;
            let body = json!({"permission_level": permission});
            client
                .post(
                    &format!("/v2/folder/{}/guest/{}", folder_id, guest_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Folder {} shared with guest {}", folder_id, guest_id)}))
        }

        "clickup_guest_unshare_folder" => {
            let folder_id = args
                .get("folder_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: folder_id")?;
            let guest_id = args
                .get("guest_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: guest_id")?;
            client
                .delete(&format!("/v2/folder/{}/guest/{}", folder_id, guest_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Guest {} unshared from folder {}", guest_id, folder_id)}))
        }

        "clickup_user_invite" => {
            let team_id = resolve_workspace(args)?;
            let email = args
                .get("email")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: email")?;
            // InviteUserToWorkspacerequest requires admin; default to false.
            let mut body = json!({
                "email": email,
                "admin": args.get("admin").and_then(|v| v.as_bool()).unwrap_or(false),
            });
            if let Some(role_id) = integer_arg(args, "custom_role_id")? {
                body["custom_role_id"] = json!(role_id);
            }
            let resp = client
                .post(&format!("/v2/team/{}/user", team_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            // Spec: invite answers `{team: {members: [{user}]}}` (#174).
            match crate::output::invited_user(&resp, "member", email) {
                Some(user) => Ok(compact_items(
                    &[user],
                    &["id", "username", "email", "role", "custom_role?"],
                )),
                None => Ok(json!({
                    "invited": email,
                    "note": crate::output::invite_unidentified_note(email),
                })),
            }
        }

        "clickup_user_update" => {
            let team_id = resolve_workspace(args)?;
            let user_id = args
                .get("user_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: user_id")?;
            let mut body = json!({});
            if let Some(username) = args.get("username").and_then(|v| v.as_str()) {
                body["username"] = json!(username);
            }
            if let Some(admin) = args.get("admin").and_then(|v| v.as_bool()) {
                body["admin"] = json!(admin);
            }
            if let Some(role_id) = integer_arg(args, "custom_role_id")? {
                body["custom_role_id"] = json!(role_id);
            }
            // The PUT requires every field: fetch and merge (#176).
            let changes = body.as_object().cloned().unwrap_or_default();
            if changes.is_empty() {
                return Err(crate::commands::no_changes(
                    "clickup_user_update",
                    "username, admin, custom_role_id",
                )
                .to_string());
            }
            let body = crate::commands::user::full_user_update_body(
                client,
                &team_id,
                &user_id.to_string(),
                changes,
            )
            .await
            .map_err(|e| e.to_string())?;
            client
                .put(&format!("/v2/team/{}/user/{}", team_id, user_id), &body)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("User {} updated", user_id)}))
        }

        "clickup_user_remove" => {
            let team_id = resolve_workspace(args)?;
            let user_id = args
                .get("user_id")
                .and_then(|v| v.as_i64())
                .ok_or("Missing required parameter: user_id")?;
            client
                .delete(&format!("/v2/team/{}/user/{}", team_id, user_id))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("User {} removed from workspace", user_id)}))
        }

        "clickup_template_apply_task" => {
            let list_id = args
                .get("list_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: list_id")?;
            let template_id = args
                .get("template_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: template_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let body = json!({"name": name});
            let resp = client
                .post(
                    &format!("/v2/list/{}/taskTemplate/{}", list_id, template_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(&[resp], &["id", "name"]))
        }

        "clickup_template_apply_list" => {
            let template_id = args
                .get("template_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: template_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let body = json!({"name": name});
            let path = if let Some(folder_id) = args.get("folder_id").and_then(|v| v.as_str()) {
                format!("/v2/folder/{}/list_template/{}", folder_id, template_id)
            } else if let Some(space_id) = args.get("space_id").and_then(|v| v.as_str()) {
                format!("/v2/space/{}/list_template/{}", space_id, template_id)
            } else {
                return Err("Provide either folder_id or space_id".to_string());
            };
            client.post(&path, &body).await.map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("List '{}' created from template {}", name, template_id)}))
        }

        "clickup_template_apply_folder" => {
            let space_id = args
                .get("space_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: space_id")?;
            let template_id = args
                .get("template_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: template_id")?;
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: name")?;
            let body = json!({"name": name});
            client
                .post(
                    &format!("/v2/space/{}/folder_template/{}", space_id, template_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(
                json!({"message": format!("Folder '{}' created from template {}", name, template_id)}),
            )
        }

        "clickup_attachment_upload" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let file_path = args
                .get("file_path")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: file_path")?;
            let path = match custom_q {
                Some(q) => format!("/v2/task/{}/attachment?{}", task_id, q),
                None => format!("/v2/task/{}/attachment", task_id),
            };
            let resp = client
                .upload_file(&path, std::path::Path::new(file_path))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": "File uploaded", "id": resp.get("id"), "url": resp.get("url")}))
        }

        "clickup_task_type_list" => {
            let team_id = resolve_workspace(args)?;
            let resp = client
                .get(&format!("/v2/team/{}/custom_item", team_id))
                .await
                .map_err(|e| e.to_string())?;
            let items = resp
                .get("custom_items")
                .and_then(|i| i.as_array())
                .cloned()
                .unwrap_or_default();
            Ok(compact_items(&items, &["id", "name", "name_plural"]))
        }

        "clickup_doc_get_page" => {
            let team_id = resolve_workspace(args)?;
            let doc_id = args
                .get("doc_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: doc_id")?;
            let page_id = args
                .get("page_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: page_id")?;
            let resp = client
                .get(&format!(
                    "/v3/workspaces/{}/docs/{}/pages/{}",
                    team_id, doc_id, page_id
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(resp)
        }

        "clickup_audit_log_query" => {
            let team_id = resolve_workspace(args)?;
            let applicability = crate::commands::audit_log::normalize_applicability(
                args.get("applicability")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing required parameter: applicability")?,
            )?;

            // Snapshot the filter-related args once so the base_body closure
            // can be called fresh on every iteration without re-parsing.
            let event_type = args
                .get("event_type")
                .and_then(|v| v.as_str())
                .map(crate::commands::audit_log::normalize_event_type);
            let event_status = args
                .get("event_status")
                .and_then(|v| v.as_str())
                .map(crate::commands::audit_log::normalize_event_status)
                .transpose()?;
            // The spec types both as string[]: numbers become strings and a
            // single value is wrapped.
            let user_ids = crate::commands::audit_log::string_list(args.get("user_id"), "user_id")?;
            let user_emails =
                crate::commands::audit_log::string_list(args.get("user_email"), "user_email")?;
            let start_time = args.get("start_time").and_then(|v| v.as_i64());
            let end_time = args.get("end_time").and_then(|v| v.as_i64());

            let mut bargs = pagination::BodyPaginationArgs::from_args(args);
            bargs.page_direction = bargs
                .page_direction
                .as_deref()
                .map(crate::commands::audit_log::normalize_page_direction)
                .transpose()?;
            match args.get("page_rows") {
                None | Some(Value::Null) => {}
                Some(v) if v.as_i64().is_some_and(|n| n >= 1) => {}
                Some(v) => {
                    return Err(format!(
                        "page_rows must be an integer of at least 1, got {}",
                        v
                    ))
                }
            }
            let path = format!("/v3/workspaces/{}/auditlogs", team_id);

            pagination::body_pagination_dispatch(
                &bargs,
                client,
                &path,
                // The spec documents no response schema (#59): try the v3
                // `data` envelope, then other plausible keys, then a bare
                // array (extract_array's last-resort branch).
                crate::commands::audit_log::ITEMS_KEYS,
                // Compact fields chosen for token efficiency. The time is kept
                // whichever field carries it (the spec does not name one).
                &[
                    "id",
                    "eventType",
                    "eventStatus",
                    "userId",
                    "eventTime",
                    "timestamp?",
                    "createdAt?",
                    "created_at?",
                    "date?",
                ],
                || {
                    // ClickUp's audit-log body per the v3 OpenAPI spec:
                    //   { applicability, filter?, pagination? }
                    // The helper inserts the pagination block; we provide
                    // applicability + filter here.
                    let mut body = json!({"applicability": applicability});
                    let mut filter = serde_json::Map::new();
                    if let Some(t) = &event_type {
                        filter.insert("eventType".into(), json!(t));
                    }
                    if let Some(s) = &event_status {
                        filter.insert("eventStatus".into(), json!(s));
                    }
                    if !user_ids.is_empty() {
                        filter.insert("userId".into(), Value::Array(user_ids.clone()));
                    }
                    if !user_emails.is_empty() {
                        filter.insert("userEmail".into(), Value::Array(user_emails.clone()));
                    }
                    if let Some(t) = start_time {
                        filter.insert("startTime".into(), json!(t));
                    }
                    if let Some(t) = end_time {
                        filter.insert("endTime".into(), json!(t));
                    }
                    if !filter.is_empty() {
                        body["filter"] = Value::Object(filter);
                    }
                    body
                },
                // One event's time (Unix ms), from whichever field holds it;
                // the pager sorts each page by it and pages on it.
                crate::commands::audit_log::event_timestamp,
            )
            .await
        }

        "clickup_api" => {
            let method = args
                .get("method")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: method")?;
            let method = crate::commands::api::parse_method(method).map_err(|e| e.to_string())?;
            let raw_path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: path")?;
            let path = crate::commands::api::normalize_path(raw_path).map_err(|e| e.to_string())?;
            let mut pairs: Vec<(String, String)> = Vec::new();
            match args.get("query") {
                None | Some(Value::Null) => {}
                Some(Value::Object(map)) => {
                    for (key, value) in map {
                        let values: Vec<&Value> = match value {
                            Value::Array(items) => items.iter().collect(),
                            other => vec![other],
                        };
                        for v in values {
                            let text = match v {
                                Value::Null => continue,
                                Value::String(s) => s.clone(),
                                Value::Number(_) | Value::Bool(_) => v.to_string(),
                                _ => {
                                    return Err(format!(
                                        "query.{} must be a string, number, boolean or an array of them",
                                        key
                                    ))
                                }
                            };
                            pairs.push((key.clone(), text));
                        }
                    }
                }
                Some(_) => return Err("query must be an object of key/value pairs".to_string()),
            }
            let query = crate::commands::api::build_query(&pairs).map_err(|e| e.to_string())?;
            let body = args.get("body").filter(|b| !b.is_null());
            if body.is_some_and(|b| !b.is_object() && !b.is_array()) {
                return Err("body must be a JSON object or array".to_string());
            }
            if body.is_some() && method == reqwest::Method::GET {
                return Err("body is not allowed with GET".to_string());
            }
            client
                .send(method, &format!("{}{}", path, query), body)
                .await
                .map_err(|e| e.to_string())
        }

        "clickup_acl_update" => {
            let team_id = resolve_workspace(args)?;
            let object_type = args
                .get("object_type")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: object_type")?;
            let object_id = args
                .get("object_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: object_id")?;
            let mut body = json!({});
            if let Some(private) = args.get("private").and_then(|v| v.as_bool()) {
                body["private"] = json!(private);
            }
            if let Some(entries) = args.get("entries").and_then(|v| v.as_array()) {
                let mut normalized: Vec<Value> = Vec::with_capacity(entries.len());
                for (i, entry) in entries.iter().enumerate() {
                    let kind = entry
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| format!("entries[{}] missing required field 'kind'", i))?;
                    if kind != "user" && kind != "group" {
                        return Err(format!(
                            "entries[{}] kind must be 'user' or 'group' (got '{}')",
                            i, kind
                        ));
                    }
                    let id = entry
                        .get("id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| format!("entries[{}] missing required field 'id'", i))?;
                    let mut out = serde_json::Map::new();
                    out.insert("kind".into(), json!(kind));
                    out.insert("id".into(), json!(id));
                    match entry.get("permission_level") {
                        None => {}
                        // `null` is the spec's "remove access". 0 was this
                        // tool's documented revoke value before #161, so it
                        // is translated to null rather than rejected.
                        Some(v) if v.is_null() || v.as_i64() == Some(0) => {
                            out.insert("permission_level".into(), Value::Null);
                        }
                        Some(v) => match v.as_i64() {
                            Some(level) if [1, 3, 4, 5].contains(&level) => {
                                out.insert("permission_level".into(), json!(level));
                            }
                            _ => {
                                return Err(format!(
                                    "entries[{}] permission_level must be 1, 3, 4, 5 or null (got {})",
                                    i, v
                                ));
                            }
                        },
                    }
                    normalized.push(Value::Object(out));
                }
                if !normalized.is_empty() {
                    body["entries"] = Value::Array(normalized);
                }
            }
            if body.as_object().is_some_and(|o| o.is_empty()) {
                return Err(crate::commands::no_changes(
                    "clickup_acl_update",
                    "private, entries (non-empty)",
                )
                .to_string());
            }
            client
                .patch(
                    &format!(
                        "/v3/workspaces/{}/{}/{}/acls",
                        team_id, object_type, object_id
                    ),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("ACL updated for {} {}", object_type, object_id)}))
        }

        "clickup_auth_oauth_token" => {
            let field = |key: &str| -> Result<String, String> {
                args.get(key)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
                    .ok_or_else(|| format!("Missing required parameter: {}", key))
            };
            // Authenticated by the client id/secret: sends no API token.
            let resp = client
                .oauth_token_exchange(
                    &field("client_id")?,
                    &field("client_secret")?,
                    &field("code")?,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"access_token": resp.get("access_token")}))
        }

        "clickup_folder_move" => {
            let folder_id = args
                .get("folder_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: folder_id")?;
            let mut type_map = Vec::new();
            if let Some(map) = args.get("custom_type_map") {
                let obj = map
                    .as_object()
                    .ok_or("custom_type_map must be an object of task type id -> integer")?;
                for (key, value) in obj {
                    let id = value.as_i64().ok_or_else(|| {
                        format!(
                            "custom_type_map[{}] must be an integer (got {})",
                            key, value
                        )
                    })?;
                    type_map.push((key.clone(), id));
                }
            }
            let body = crate::commands::folder::move_folder_body(
                args.get("parent_folder_id").and_then(|v| v.as_str()),
                args.get("space_id").and_then(|v| v.as_str()),
                integer_arg(args, "position")?,
                type_map,
            )?;
            let resp = client
                .put(
                    &format!("/v2/folder/{}/position", encode_path_segment(folder_id)),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            if resp.get("id").is_some() {
                Ok(compact_items(&[resp], &["id", "name"]))
            } else {
                Ok(json!({"message": format!("Folder {} moved", folder_id)}))
            }
        }

        "clickup_task_merge" => {
            let raw = args
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: task_id")?;
            let sources: Vec<String> = args
                .get("source_task_ids")
                .and_then(|v| v.as_array())
                .ok_or("Missing required parameter: source_task_ids")?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(String::from)
                        .ok_or_else(|| "source_task_ids must be an array of strings".to_string())
                })
                .collect::<Result<_, _>>()?;
            let target = git::parse_task_id(raw);
            let body = crate::commands::task::merge_body(
                &target,
                &sources,
                "clickup_task_merge",
                "clickup_task_get",
            )?;
            client
                .post(
                    &format!("/v2/task/{}/merge", encode_path_segment(&target.id)),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Merged {} task(s) into {}", sources.len(), target.id)}))
        }

        "clickup_task_time_list" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let q = custom_q.map(|q| format!("?{}", q)).unwrap_or_default();
            let resp = client
                .get(&format!(
                    "/v2/task/{}/time{}",
                    encode_path_segment(&task_id),
                    q
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &crate::commands::task::flatten_tracked_time(&resp),
                &[
                    "id",
                    "user",
                    "user_id",
                    "start",
                    "end",
                    "time",
                    "source",
                    "date_added",
                ],
            ))
        }

        "clickup_task_time_add" | "clickup_task_time_update" => {
            let start = integer_arg(args, "start")?.ok_or("Missing required parameter: start")?;
            let end = integer_arg(args, "end")?.ok_or("Missing required parameter: end")?;
            let body =
                crate::commands::task::legacy_time_body(start, end, integer_arg(args, "time")?)?;
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let q = custom_q.map(|q| format!("?{}", q)).unwrap_or_default();
            if name == "clickup_task_time_add" {
                let resp = client
                    .post(
                        &format!("/v2/task/{}/time{}", encode_path_segment(&task_id), q),
                        &body,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!({"id": resp.get("id")}))
            } else {
                let interval_id = args
                    .get("interval_id")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing required parameter: interval_id")?;
                client
                    .put(
                        &format!(
                            "/v2/task/{}/time/{}{}",
                            encode_path_segment(&task_id),
                            encode_path_segment(interval_id),
                            q
                        ),
                        &body,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(
                    json!({"message": format!("Interval {} on task {} updated", interval_id, task_id)}),
                )
            }
        }

        "clickup_task_time_delete" => {
            let (task_id, custom_q) = resolve_task(args, "task_id")?;
            let interval_id = args
                .get("interval_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: interval_id")?;
            let q = custom_q.map(|q| format!("?{}", q)).unwrap_or_default();
            client
                .delete(&format!(
                    "/v2/task/{}/time/{}{}",
                    encode_path_segment(&task_id),
                    encode_path_segment(interval_id),
                    q
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({"message": format!("Interval {} on task {} deleted", interval_id, task_id)}))
        }

        "clickup_chat_channel_create_location" => {
            let team_id = resolve_workspace(args)?;
            let location_type = args
                .get("location_type")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: location_type")?;
            let location_id = args
                .get("location_id")
                .and_then(|v| v.as_str())
                .ok_or("Missing required parameter: location_id")?;
            let text = |key: &str| args.get(key).and_then(|v| v.as_str()).map(String::from);
            let users: Vec<String> = match args.get("user_ids") {
                None | Some(Value::Null) => Vec::new(),
                Some(v) => v
                    .as_array()
                    .ok_or("user_ids must be an array of strings")?
                    .iter()
                    .map(|u| {
                        u.as_str()
                            .map(String::from)
                            .ok_or_else(|| "user_ids must be an array of strings".to_string())
                    })
                    .collect::<Result<_, _>>()?,
            };
            let body = crate::commands::chat::location_channel_body(
                location_type,
                location_id,
                text("topic"),
                text("description"),
                text("visibility"),
                users,
            )?;
            let resp = client
                .post(
                    &format!("/v3/workspaces/{}/chat/channels/location", team_id),
                    &body,
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &[crate::output::unwrap_key(resp, "data")],
                &["id", "name", "visibility"],
            ))
        }

        "clickup_attachment_entity_list" | "clickup_attachment_entity_upload" => {
            let team_id = resolve_workspace(args)?;
            let task = args.get("task_id").and_then(|v| v.as_str());
            let field = args.get("custom_field_id").and_then(|v| v.as_str());
            let (entity_type, entity_id) = match (task, field) {
                (Some(_), Some(_)) => {
                    return Err("Pass only one of task_id or custom_field_id".to_string())
                }
                (None, None) => {
                    return Err("Missing required parameter: task_id or custom_field_id".to_string())
                }
                (Some(raw), None) => {
                    let t = git::parse_task_id(raw);
                    if t.is_custom {
                        return Err(git::custom_id_unsupported(&t.raw, name, "clickup_task_get"));
                    }
                    (crate::commands::attachment::V3_TASK_ENTITY, t.id)
                }
                (None, Some(id)) => (
                    crate::commands::attachment::V3_CUSTOM_FIELD_ENTITY,
                    id.to_string(),
                ),
            };
            let base =
                crate::commands::attachment::v3_attachments_path(&team_id, entity_type, &entity_id);
            let fields = &["id", "title", "extension", "size", "url"];
            if name == "clickup_attachment_entity_list" {
                let cargs = pagination::CursorArgs::from_args(args);
                pagination::cursor_dispatch(
                    &cargs,
                    client,
                    &["data"],
                    fields,
                    |cursor| match cursor {
                        Some(c) => format!("{}?cursor={}", base, c),
                        None => base.clone(),
                    },
                )
                .await
            } else {
                let file_path = args
                    .get("file_path")
                    .and_then(|v| v.as_str())
                    .ok_or("Missing required parameter: file_path")?;
                let extra: Vec<(&str, String)> = args
                    .get("filename")
                    .and_then(|v| v.as_str())
                    .map(|f| vec![("filename", f.to_string())])
                    .unwrap_or_default();
                let resp = client
                    .upload_file_with_fields(&base, std::path::Path::new(file_path), &extra)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(compact_items(
                    &[crate::output::unwrap_key(resp, "data")],
                    fields,
                ))
            }
        }

        "clickup_comment_subtypes" => {
            let team_id = resolve_workspace(args)?;
            let comment_type = args
                .get("comment_type")
                .and_then(|v| v.as_str())
                .unwrap_or("post");
            if !crate::commands::comment::COMMENT_SUBTYPE_TYPES.contains(&comment_type) {
                return Err(format!(
                    "comment_type must be one of {} (got '{}')",
                    crate::commands::comment::COMMENT_SUBTYPE_TYPES.join(", "),
                    comment_type
                ));
            }
            let resp = client
                .get(&format!(
                    "/v3/workspaces/{}/comments/types/{}/subtypes",
                    team_id,
                    encode_path_segment(comment_type)
                ))
                .await
                .map_err(|e| e.to_string())?;
            Ok(compact_items(
                &crate::commands::comment::subtype_items(resp),
                &["id", "name"],
            ))
        }

        unknown => Err(format!("Unknown tool: {}", unknown)),
    }
}

// ── Main server loop ──────────────────────────────────────────────────────────

/// Run the MCP server with an already-resolved token and HTTP timeout. The
/// caller resolves the token with `commands::auth::resolve_token`, so the
/// global `--token` / `--timeout` flags apply to `mcp serve` like any command.
pub async fn serve_with_credentials(
    filter: filter::Filter,
    token: crate::auth_token::AuthToken,
    timeout: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    serve_with_options(
        filter,
        token,
        ServeOptions {
            timeout,
            ..ServeOptions::default()
        },
    )
    .await
}

/// Server-wide transport options for `mcp serve`.
#[derive(Debug, Clone, Copy)]
pub struct ServeOptions {
    /// HTTP timeout in seconds.
    pub timeout: u64,
    /// Refuse every write at the client layer (defense in depth on top of
    /// the read profile's tool filtering).
    pub read_only: bool,
    /// Write tools return the request plan instead of sending it.
    pub dry_run: bool,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            timeout: 30,
            read_only: false,
            dry_run: false,
        }
    }
}

/// Run the MCP server with an already-resolved token and the given options.
pub async fn serve_with_options(
    filter: filter::Filter,
    token: crate::auth_token::AuthToken,
    options: ServeOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    let timeout = options.timeout;
    // Resolve workspace: CLICKUP_WORKSPACE env > config file
    // A missing config means no default workspace. An unreadable or invalid
    // one is named in a warning (stderr; stdout is the protocol), and the
    // server starts with no default workspace rather than refusing to start.
    let workspace_id = match std::env::var("CLICKUP_WORKSPACE")
        .ok()
        .filter(|w| !w.is_empty())
    {
        Some(ws) => Some(ws),
        None => match Config::load_optional() {
            Ok(config) => config.and_then(|c| c.defaults.workspace_id),
            Err(e) => {
                eprintln!(
                    "warning: {}; starting with no default workspace ({})",
                    e,
                    e.hint().unwrap_or_default()
                );
                None
            }
        },
    };

    let mut client = ClickUpClient::new(&token, timeout)
        .map_err(|e| format!("Failed to create HTTP client: {}", e))?
        .with_read_only(options.read_only);
    if options.dry_run {
        client = client.with_dry_run(crate::client::DryRun::Collect(Default::default()));
    }

    let groups_str = filter
        .groups
        .as_ref()
        .map(|g| format!(", groups=[{}]", g.join(",")))
        .unwrap_or_default();
    let excluded_groups_str = filter
        .exclude_groups
        .as_ref()
        .map(|g| format!(", exclude-groups=[{}]", g.join(",")))
        .unwrap_or_default();
    let mode_str = match (options.read_only, options.dry_run) {
        (true, true) => ", read-only, dry-run",
        (true, false) => ", read-only",
        (false, true) => ", dry-run",
        (false, false) => "",
    };
    eprintln!(
        "MCP: profile={}{}{}{}, exposing {}/{} tools",
        filter.profile.as_str(),
        groups_str,
        excluded_groups_str,
        mode_str,
        filter.allowed_count(),
        tool_list().as_array().map(Vec::len).unwrap_or(0),
    );

    let schemas = tool_schemas();
    let ctx = ServerCtx {
        filter: &filter,
        protocol: std::sync::Mutex::new(None),
        client: &client,
        workspace_id: &workspace_id,
        schemas: &schemas,
    };

    // Read raw bytes per line so one line that is not valid UTF-8 gets a
    // parse error instead of ending the server (#175).
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).await? == 0 {
            break;
        }
        let resp = match std::str::from_utf8(&buf) {
            Err(e) => Some(error_response(
                &Value::Null,
                -32700,
                &format!("Parse error: invalid UTF-8 ({})", e),
            )),
            Ok(text) => {
                let line = text.trim();
                if line.is_empty() {
                    continue;
                }
                handle_line(line, &ctx).await
            }
        };
        if let Some(resp) = resp {
            println!("{}", resp);
        }
    }

    Ok(())
}

// ── JSON-RPC dispatch ─────────────────────────────────────────────────────────

/// MCP protocol versions this server implements, newest first. `initialize`
/// echoes the client's version when it is listed here and otherwise offers
/// the newest one, which the client may reject.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// The only negotiated protocol version under which JSON-RPC batches are
/// accepted.
const BATCH_PROTOCOL_VERSION: &str = "2025-03-26";

/// Everything a request handler needs from the running server.
struct ServerCtx<'a> {
    filter: &'a filter::Filter,
    /// The `protocolVersion` the last `initialize` settled on; `None`
    /// before initialization.
    protocol: std::sync::Mutex<Option<&'static str>>,
    client: &'a ClickUpClient,
    workspace_id: &'a Option<String>,
    schemas: &'a std::collections::HashMap<String, Value>,
}

/// Map each tool name to its `inputSchema`.
fn tool_schemas() -> std::collections::HashMap<String, Value> {
    tool_list()
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| {
                    let name = t.get("name")?.as_str()?.to_string();
                    Some((name, t.get("inputSchema").cloned().unwrap_or(Value::Null)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Handle one input line: a single message or a batch (an array of them).
/// Returns `None` when nothing must be written back (notifications only).
async fn handle_line(line: &str, ctx: &ServerCtx<'_>) -> Option<Value> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(error_response(
                &Value::Null,
                -32700,
                &format!("Parse error: {}", e),
            ))
        }
    };
    let Value::Array(items) = msg else {
        return handle_message(&msg, ctx).await;
    };
    // JSON-RPC batches exist only in MCP 2025-03-26 (later versions removed
    // them), so a batch is accepted only after initialize settled on it.
    let protocol = *ctx.protocol.lock().unwrap_or_else(|e| e.into_inner());
    if protocol != Some(BATCH_PROTOCOL_VERSION) {
        return Some(error_response(
            &Value::Null,
            -32600,
            &format!(
                "Invalid Request: batches are only accepted under protocol version {}",
                BATCH_PROTOCOL_VERSION
            ),
        ));
    }
    if items.is_empty() {
        return Some(error_response(
            &Value::Null,
            -32600,
            "Invalid Request: empty batch",
        ));
    }
    let mut out = Vec::new();
    for item in &items {
        // initialize must not be part of a batch.
        if item.get("method").and_then(|m| m.as_str()) == Some("initialize") {
            let id = match item.get("id") {
                None => continue,
                Some(id) if id.is_string() || id.is_i64() || id.is_u64() => id.clone(),
                Some(_) => Value::Null,
            };
            out.push(error_response(
                &id,
                -32600,
                "Invalid Request: initialize must not be part of a batch",
            ));
            continue;
        }
        if let Some(resp) = handle_message(item, ctx).await {
            out.push(resp);
        }
    }
    (!out.is_empty()).then_some(Value::Array(out))
}

/// Handle one JSON-RPC message. A message without an `id` is a
/// notification: it is never answered and never executed, whatever its
/// method, so an id-less `tools/call` sends nothing to ClickUp (#175).
async fn handle_message(msg: &Value, ctx: &ServerCtx<'_>) -> Option<Value> {
    let Some(obj) = msg.as_object() else {
        return Some(error_response(
            &Value::Null,
            -32600,
            "Invalid Request: expected a JSON-RPC object",
        ));
    };
    let method = obj.get("method").and_then(|v| v.as_str());
    let Some(id) = obj.get("id") else {
        if let Some(m) = method.filter(|m| !m.starts_with("notifications/")) {
            eprintln!("Ignoring notification {} (no id): not executed", m);
        }
        return None;
    };
    // MCP: a request id is a string or an integer, never null.
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Some(error_response(
            &Value::Null,
            -32600,
            "Invalid Request: id must be a string or an integer",
        ));
    }
    let Some(method) = method else {
        // A response to a server-initiated request (this server sends
        // none): nothing to answer.
        if obj.contains_key("result") || obj.contains_key("error") {
            return None;
        }
        return Some(error_response(
            id,
            -32600,
            "Invalid Request: missing method",
        ));
    };

    let resp = match method {
        "initialize" => {
            let requested = obj
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str());
            let version: &'static str = requested
                .and_then(|v| SUPPORTED_PROTOCOL_VERSIONS.iter().find(|s| **s == v))
                .copied()
                .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
            *ctx.protocol.lock().unwrap_or_else(|e| e.into_inner()) = Some(version);
            ok_response(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {
                        "name": "clickup-cli",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }

        "ping" => ok_response(id, json!({})),

        "tools/list" => ok_response(id, json!({"tools": filtered_tool_list(ctx.filter)})),

        "tools/call" => {
            let params = obj.get("params").cloned().unwrap_or(json!({}));
            if let Some(response) = handle_tools_call_early(id, &params, ctx.filter) {
                response
            } else {
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let checked = match ctx.schemas.get(tool_name) {
                    Some(schema) => validate_tool_args(schema, &arguments)
                        .map_err(|e| format!("invalid arguments for {}: {}", tool_name, e)),
                    None => Ok(arguments),
                };
                // The safe profile keeps these tools but refuses arguments
                // that widen access; nothing is sent.
                let checked = checked.and_then(|args| {
                    match (ctx.filter.profile, safe_profile_refusal(tool_name, &args)) {
                        (filter::Profile::Safe, Some(refusal)) => Err(refusal),
                        _ => Ok(args),
                    }
                });
                match checked {
                    Ok(arguments) => ok_response(
                        id,
                        call_tool(tool_name, &arguments, ctx.client, ctx.workspace_id).await,
                    ),
                    // Rejected before dispatch: no request is sent.
                    Err(e) => ok_response(id, tool_error(format!("Error: {}", e))),
                }
            }
        }

        other => {
            eprintln!("Unknown method: {}", other);
            error_response(id, -32601, &format!("Method not found: {}", other))
        }
    };
    Some(resp)
}

// ── Argument validation ───────────────────────────────────────────────────────

/// Check tool arguments against the tool's `inputSchema` before dispatch
/// (#175), so a mistyped value is an error instead of being silently
/// dropped or replaced by a default.
///
/// Only declared properties are checked (unknown keys pass through unless
/// the schema gives an object-valued `additionalProperties`), and a `null`
/// property counts as omitted. `type` (one name or a list), array `items`,
/// nested object `properties` and `additionalProperties` are enforced.
///
/// Lossless conversions keep earlier callers working; the returned
/// arguments carry the converted values:
/// - `integer` accepts a whole-number float (`2.0`) or a digit-only string
///   (`"812"`) and sends an integer;
/// - a value of a later listed type is converted to the first listed type
///   when that is lossless: `["string", "integer"]` sends `812` as `"812"`,
///   `["integer", "string"]` sends `"812"` as `812` (and keeps `"unassigned"`).
pub fn validate_tool_args(schema: &Value, args: &Value) -> Result<Value, String> {
    let args = match args {
        Value::Null => json!({}),
        Value::Object(_) => args.clone(),
        other => {
            return Err(format!(
                "arguments must be a JSON object, got {}",
                json_kind(other)
            ))
        }
    };
    check_value(schema, args, "arguments")
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "an integer",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// A whole-number float (e.g. `2.0`) as an integer; `None` otherwise.
fn whole_number(v: &Value) -> Option<i64> {
    let f = v.as_f64()?;
    (v.is_f64() && f.fract() == 0.0 && f.abs() < 9.0e15).then_some(f as i64)
}

/// A digit-only string (e.g. `"812"`) as an integer; `None` otherwise.
fn digit_string(v: &Value) -> Option<i64> {
    let s = v.as_str()?;
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// The value as an integer, if it is one or converts to one losslessly.
fn as_integer(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| whole_number(v))
        .or_else(|| digit_string(v))
}

/// Whether `v` fits type `ty`. `string_first` is true when the slot lists
/// `string` first: an integer there is sent as text, so any size fits;
/// elsewhere an integer must fit in i64 (a larger one would be dropped).
fn matches_type(ty: &str, v: &Value, string_first: bool) -> bool {
    match ty {
        "string" => v.is_string(),
        "integer" => as_integer(v).is_some() || (string_first && v.is_u64()),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        "null" => v.is_null(),
        // An unknown type name constrains nothing.
        _ => true,
    }
}

/// Convert a value that matched `types` to the canonical form: the first
/// listed type when the conversion is lossless, and a plain integer for an
/// `integer` slot that got `2.0` or `"812"`.
fn canonicalize(types: &[&str], v: Value) -> Value {
    let has = |t: &str| types.contains(&t);
    match &v {
        // A string slot listed first: an integer becomes its decimal text.
        Value::Number(_) if types.first() == Some(&"string") && has("integer") => {
            json!(as_integer(&v)
                .map(|n| n.to_string())
                .unwrap_or_else(|| v.to_string()))
        }
        Value::Number(_) if has("integer") && !has("number") => {
            whole_number(&v).map(|n| json!(n)).unwrap_or(v)
        }
        // A digit-only string where an integer is wanted: only when string
        // is not listed, or integer is listed first.
        Value::String(_) if has("integer") && (!has("string") || types[0] == "integer") => {
            digit_string(&v).map(|n| json!(n)).unwrap_or(v)
        }
        _ => v,
    }
}

fn check_value(schema: &Value, value: Value, path: &str) -> Result<Value, String> {
    let types: Vec<&str> = match schema.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(|t| t.as_str()).collect(),
        _ => Vec::new(),
    };
    let string_first = types.first() == Some(&"string");
    if !types.is_empty() && !types.iter().any(|t| matches_type(t, &value, string_first)) {
        let shown = value.to_string();
        let shown = if shown.chars().count() > 60 {
            format!("{}…", shown.chars().take(60).collect::<String>())
        } else {
            shown
        };
        return Err(format!(
            "{} must be {}, got {} ({})",
            path,
            types
                .iter()
                .map(|t| match *t {
                    "integer" => "an integer",
                    "array" => "an array",
                    "object" => "an object",
                    "string" => "a string",
                    "number" => "a number",
                    "boolean" => "a boolean",
                    other => other,
                })
                .collect::<Vec<_>>()
                .join(" or "),
            json_kind(&value),
            shown
        ));
    }
    let child_path = |key: &str| {
        // Top-level arguments read as `team_id`, nested ones as
        // `entries[0].id`.
        if path == "arguments" {
            key.to_string()
        } else {
            format!("{}.{}", path, key)
        }
    };
    match canonicalize(&types, value) {
        Value::Array(items) => match schema.get("items") {
            Some(item_schema) => items
                .into_iter()
                .enumerate()
                .map(|(i, item)| check_value(item_schema, item, &format!("{}[{}]", path, i)))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array),
            None => Ok(Value::Array(items)),
        },
        Value::Object(mut map) => {
            let props = schema.get("properties").and_then(|p| p.as_object());
            // An object-valued `additionalProperties` types every key that
            // `properties` does not list (e.g. a map of id -> integer).
            let extra = schema.get("additionalProperties").filter(|a| a.is_object());
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                let sub_schema = match props.and_then(|p| p.get(&key)).or(extra) {
                    Some(s) => s,
                    None => continue,
                };
                let Some(v) = map.get(&key).filter(|v| !v.is_null()).cloned() else {
                    continue;
                };
                let checked = check_value(sub_schema, v, &child_path(&key))?;
                map.insert(key, checked);
            }
            Ok(Value::Object(map))
        }
        other => Ok(other),
    }
}

/// Under the `safe` profile, arguments that widen who can see or join
/// something are refused even though the tool itself stays available
/// (#175): renaming a space or channel is ordinary work, making it public
/// or adding members is not. Returns the refusal message, if any.
pub fn safe_profile_refusal(tool: &str, args: &Value) -> Option<String> {
    let given = |key: &str| args.get(key).filter(|v| !v.is_null());
    let visibility = || {
        given("visibility")
            .and_then(|v| v.as_str())
            .map(|v| v.trim().to_ascii_uppercase())
    };
    let refuse = |what: &str| {
        Some(format!(
            "{} {} under the safe profile (it changes who can access it); restart the server with --profile all to allow it",
            tool, what
        ))
    };
    match tool {
        "clickup_space_update" if given("private").is_some() => refuse("cannot change `private`"),
        "clickup_chat_channel_create"
        | "clickup_chat_channel_update"
        | "clickup_chat_channel_create_location"
            if visibility().as_deref() == Some("PUBLIC") =>
        {
            refuse("cannot set visibility PUBLIC")
        }
        "clickup_chat_channel_create_location"
            if given("user_ids")
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty()) =>
        {
            refuse("cannot add members (`user_ids`)")
        }
        "clickup_doc_create" if visibility().is_some_and(|v| v != "PRIVATE" && v != "PERSONAL") => {
            refuse("can only set visibility PRIVATE or PERSONAL")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_search_query_params_include_rich_filters() {
        let args = json!({
            "space_ids": ["space 1"],
            "project_ids": ["folder-1"],
            "list_ids": ["list-1"],
            "statuses": ["in progress"],
            "assignees": ["123"],
            "tags": ["release train"],
            "include_closed": true,
            "subtasks": true,
            "parent": "parent-1",
            "order_by": "due_date",
            "reverse": true,
            "due_date_gt": 1700000000000_i64,
            "date_updated_lt": 1800000000000_i64,
            "custom_items": [0, 1300],
            "include_markdown_description": true,
            "custom_fields": [
                {"field_id": "cf-1", "operator": "IS NOT NULL"},
                {"field_id": "cf-2", "operator": "=", "value": "ready"}
            ]
        });

        let params = task_search_query_params(&args);

        assert!(params.contains(&"space_ids[]=space%201".to_string()));
        assert!(params.contains(&"project_ids[]=folder-1".to_string()));
        assert!(params.contains(&"list_ids[]=list-1".to_string()));
        assert!(params.contains(&"statuses[]=in%20progress".to_string()));
        assert!(params.contains(&"assignees[]=123".to_string()));
        assert!(params.contains(&"tags[]=release%20train".to_string()));
        assert!(params.contains(&"include_closed=true".to_string()));
        assert!(params.contains(&"subtasks=true".to_string()));
        assert!(params.contains(&"parent=parent-1".to_string()));
        assert!(params.contains(&"order_by=due_date".to_string()));
        assert!(params.contains(&"reverse=true".to_string()));
        assert!(params.contains(&"due_date_gt=1700000000000".to_string()));
        assert!(params.contains(&"date_updated_lt=1800000000000".to_string()));
        assert!(params.contains(&"custom_items[]=0".to_string()));
        assert!(params.contains(&"custom_items[]=1300".to_string()));
        assert!(params.contains(&"include_markdown_description=true".to_string()));
        assert!(
            params.iter().any(|param| {
                param.starts_with("custom_fields=%5B")
                    && param.contains("IS%20NOT%20NULL")
                    && param.contains("%22value%22%3A%22ready%22")
            }),
            "custom_fields should be serialized as one encoded JSON query value: {:?}",
            params
        );
    }

    fn find_tool(name: &str) -> Value {
        tool_list()
            .as_array()
            .expect("tool_list is an array")
            .iter()
            .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
            .unwrap_or_else(|| panic!("tool {name} not found"))
            .clone()
    }

    #[test]
    fn task_create_and_update_expose_due_date() {
        for name in ["clickup_task_create", "clickup_task_update"] {
            let tool = find_tool(name);
            let props = tool["inputSchema"]["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("{name} has no properties object"));
            assert!(
                props.contains_key("due_date"),
                "{name} should expose a `due_date` parameter (GH #126)"
            );
            assert_eq!(
                props["due_date"]["type"], "integer",
                "{name} due_date param should be Unix milliseconds"
            );
        }
    }

    #[test]
    fn task_create_and_update_expose_parent() {
        for name in ["clickup_task_create", "clickup_task_update"] {
            let tool = find_tool(name);
            let props = tool["inputSchema"]["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("{name} has no properties object"));
            assert!(
                props.contains_key("parent"),
                "{name} should expose a `parent` parameter (GH #72)"
            );
            assert_eq!(
                props["parent"]["type"], "string",
                "{name} parent param should be a string task ID"
            );
        }
    }
}
