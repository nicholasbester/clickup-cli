---
layout: default
title: MCP Server
description: Built-in Model Context Protocol (MCP) server with 156 tools covering 100% of the ClickUp API. Connect Claude Desktop, Cursor, and any MCP-compatible client.
permalink: /mcp/
---

# MCP Server

The `clickup-cli` CLI (or `clkup` for short) includes a built-in [Model Context Protocol](https://modelcontextprotocol.io/) server, allowing LLMs to interact with ClickUp through structured tool calls instead of shell commands.

**156 tools** covering 100% of the ClickUp API — every endpoint available via CLI is also available as an MCP tool.

### Comments / @mentions

ClickUp does not ping a user just because the comment string contains `@Name`. `clickup_comment_create`, `clickup_comment_reply`, and `clickup_comment_update` resolve `@Display Name`, `<@user_id>`, and `@user_id` against workspace members and submit `type: "tag"` ops, in plain and markdown mode. An update replaces the whole body, so restate every mention that should stay. `assignee` assigns the comment thread; it is not an @mention. Unresolved `@tokens` stay literal. If a display name matches multiple distinct user IDs, it also stays literal; use `<@user_id>` (or a known `@user_id`) to disambiguate. Repeated appearances of the same user ID count as one identity.

## Setup

### Claude Desktop

Add to your Claude Desktop config (`~/Library/Application Support/Claude/claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "clickup": {
      "command": "clickup-cli",
      "args": ["mcp", "serve"]
    }
  }
}
```

### Cursor

Add to your Cursor MCP settings:

```json
{
  "mcpServers": {
    "clickup": {
      "command": "clickup-cli",
      "args": ["mcp", "serve"]
    }
  }
}
```

### Claude Code

Add `.mcp.json` to your project root:

```json
{
  "mcpServers": {
    "clickup-cli": {
      "command": "/opt/homebrew/bin/clickup-cli",
      "args": ["mcp", "serve"]
    }
  }
}
```

Or generate it automatically:

```bash
clickup-cli agent-config init --mcp
```

**Note:** Use the full path to `clickup-cli` (run `which clickup-cli` to find it). Use `clickup-cli` as the server name to avoid conflicts with other ClickUp MCP integrations.

### Docker

Run the MCP server as a Docker container:

```bash
# Build
docker build -t clickup-cli .

# Run MCP server (stdio) with your existing config file.
# Linux host:
docker run -i --rm \
  --user "$(id -u):$(id -g)" \
  -e CLICKUP_CONFIG=/config/config.toml \
  -v ~/.config/clickup-cli/config.toml:/config/config.toml:ro \
  clickup-cli mcp serve

# macOS host (the global config lives under Application Support):
docker run -i --rm \
  --user "$(id -u):$(id -g)" \
  -e CLICKUP_CONFIG=/config/config.toml \
  -v "$HOME/Library/Application Support/clickup-cli/config.toml":/config/config.toml:ro \
  clickup-cli mcp serve
```

The image runs as the unprivileged user `clickup` (uid 10001) with `/home/clickup` as its home and working directory. Running it with your own uid (`--user`) lets it read your `chmod 600` config, and `CLICKUP_CONFIG` points it at the mounted file. Before this image ran as root, the documented mount target was `/root/.config/clickup-cli`; that path is no longer read, and a config that is not readable shows up as "Not configured". Mount the file from your host's config directory: `~/.config/clickup-cli/config.toml` on Linux, `~/Library/Application Support/clickup-cli/config.toml` on macOS (quote the path, it has a space), `%APPDATA%\clickup-cli\config.toml` on Windows.

Or configure with environment variable:

```bash
docker run -i --rm \
  -e CLICKUP_TOKEN=pk_your_token \
  -e CLICKUP_WORKSPACE=your_workspace_id \
  clickup-cli mcp serve
```

Use in `.mcp.json`:

```json
{
  "mcpServers": {
    "clickup-cli": {
      "command": "docker",
      "args": ["run", "-i", "--rm", "-e", "CLICKUP_TOKEN=pk_your_token", "-e", "CLICKUP_WORKSPACE=your_workspace_id", "clickup-cli", "mcp", "serve"]
    }
  }
}
```

### Prerequisites

Run `clickup-cli setup --token pk_your_token` first, or create a project-level `.clickup.toml`:

```bash
clickup-cli agent-config init --token pk_your_token --workspace 12345 --mcp
```

This creates both `.clickup.toml` (auth config) and `.mcp.json` (MCP server config) in one command.

An existing `.mcp.json` keeps its other servers and their values. An existing `clickup-cli` entry that runs the binary directly (its `command` is a `clickup-cli` or `clkup` path and its `args` contain `mcp serve`, possibly after global flags such as `--read-only`) keeps its `args` (such as `--profile read`), `env` and other keys; only `command` is updated to the current binary. Any other `clickup-cli` entry (a `docker`, `npx` or shell wrapper, or a remote `url` server) is left untouched, the file is not rewritten, and `init --mcp` says the entry was not recognised as `clickup-cli mcp serve` so you can edit it by hand if needed. A new `.mcp.json` is created with your umask's default permissions. Otherwise the file is rewritten with sorted keys and standard JSON formatting and replaced by renaming a temp file over it (a symlinked `.mcp.json` is updated at its target). Because of the rename, a `.mcp.json` in a directory you cannot write to is refused, and a hard-linked `.mcp.json` is detached from its other links. `init --mcp` exits 1 without writing anything, not even `.clickup.toml`, if the file cannot be read, is not valid UTF-8 or JSON (for example JSONC with comments or trailing commas), its top level or `mcpServers` is not an object, it is read-only, or it is a dangling symlink. A leading UTF-8 BOM is accepted.

### Limiting MCP tools

By default `clickup-cli mcp serve` exposes all 156 tools. You can restrict this at startup to shrink the LLM's context and enforce access control. The server also logs the active filter to stderr on startup (e.g. `MCP: profile=read, read-only, exposing 55/156 tools`), so you can verify the configuration at a glance. Flags and matching env vars:

| Flag | Env var | Purpose |
| --- | --- | --- |
| `--profile <name>` | `CLICKUP_MCP_PROFILE` | Preset: `all` (default), `read`, `safe` (see [The `safe` profile](#the-safe-profile)) |
| `--read-only` | `CLICKUP_MCP_READ_ONLY=1` (or `CLICKUP_READ_ONLY=1`) | Alias for `--profile read`; also refuses every write at the HTTP client layer. `CLICKUP_READ_ONLY=1` (the CLI-wide switch) implies it, so combining that env var with `--profile all`/`safe` is a startup error |
| `--dry-run` | `CLICKUP_MCP_DRY_RUN=1` (or `CLICKUP_DRY_RUN=1`) | Write tools return the request plan instead of sending it |
| `--groups a,b,c` | `CLICKUP_MCP_GROUPS` | Include only these resource groups |
| `--exclude-groups x,y` | `CLICKUP_MCP_EXCLUDE_GROUPS` | Drop these groups |
| `--tools t1,t2` | `CLICKUP_MCP_TOOLS` | Include only these tools by exact name |
| `--exclude-tools t1` | `CLICKUP_MCP_EXCLUDE_TOOLS` | Drop these tools |

`--read-only` agent:

```json
{
  "mcpServers": {
    "clickup": {
      "command": "clickup-cli",
      "args": ["mcp", "serve", "--read-only"]
    }
  }
}
```

Task-focused agent (task + comment + time groups only):

```json
{
  "mcpServers": {
    "clickup": {
      "command": "clickup-cli",
      "args": ["mcp", "serve", "--groups", "task,comment,time"]
    }
  }
}
```

Filtered tools are rejected at `tools/call` as well as hidden from `tools/list`, so a misbehaving agent can't smuggle a destructive call past the filter. Under `--read-only` the HTTP client additionally refuses any non-GET request (only the typed audit-log query POST is allowed; a raw `clickup_api`/`api` POST is refused even to the audit-log endpoint), so a write can never be sent even if a tool were misclassified.

A bad `--profile`, `--groups` or `--tools` value, or `--read-only` with `--profile all`/`safe`, exits 1 at startup with the reason.

### The `safe` profile

`--profile safe` is for an agent that may create and edit ordinary work items. It hides every destructive tool (any delete, remove, unshare, unlink or unset, `clickup_task_merge`, and the raw `clickup_api`) and these write tools, which can overwrite content wholesale, grant or change access, send workspace data off-host, read local files or mint credentials (#175):

| Why | Tools |
| --- | --- |
| Overwrite | `clickup_doc_edit_page` (replace mode rewrites the page), `clickup_task_replace_estimates` (replaces every assignee's estimate) |
| Access and roles | `clickup_acl_update`, `clickup_user_invite`, `clickup_user_update` (can set `admin`), `clickup_guest_invite`, `clickup_guest_update`, `clickup_guest_share_task`, `clickup_guest_share_list`, `clickup_guest_share_folder` |
| Off-host data | `clickup_webhook_create`, `clickup_webhook_update` (both set the URL ClickUp posts workspace events to) |
| Local files | `clickup_attachment_upload`, `clickup_attachment_entity_upload`, `clickup_doc_embed_image` (each reads a file from the server's disk and uploads it) |
| Credentials | `clickup_auth_oauth_token` |

That leaves 109 of the 156 tools. Group tools (`clickup_group_create`/`update`) stay: they change who is in a user group, which grants nothing unless something is shared with the group. Naming a hidden tool in `--tools` together with `--profile safe` fails at startup; use `--profile all` with `--exclude-tools`/`--exclude-groups` to build a different set.

Some tools stay in `safe` because their ordinary use (renaming a space or channel, creating a doc or channel) is everyday work, but `safe` refuses the arguments that widen who can see or join something. The call returns a tool error and nothing is sent:

| Tool | Refused under `safe` |
| --- | --- |
| `clickup_space_update` | `private` (either value) |
| `clickup_chat_channel_create`, `clickup_chat_channel_update`, `clickup_chat_channel_create_location` | `visibility: PUBLIC` (any case) |
| `clickup_chat_channel_create_location` | a non-empty `user_ids` |
| `clickup_doc_create` | a `visibility` other than `PRIVATE` or `PERSONAL` |

The same calls are allowed under `--profile all`. Leaving `visibility` out keeps ClickUp's default, which for chat channels is public. Two things stay deliberately allowed under `safe`: moving work between containers (`clickup_task_move`, `clickup_list_add_task`, `clickup_folder_move`), which can change who sees it, and `clickup_space_update` with `archived`, which is reversible.

### Protocol notes

- A message without an `id` is a JSON-RPC notification: it is never answered and never executed, so an id-less `tools/call` sends nothing to ClickUp. A request whose `id` is not a string or an integer gets `-32600` and is not run.
- `ping` returns `{}`.
- `initialize` negotiates `protocolVersion`: the server supports `2025-06-18`, `2025-03-26` and `2024-11-05`, echoes the client's version when it is one of them, and otherwise answers `2025-06-18`.
- JSON-RPC batches (a JSON array of messages on one line) are accepted only when `initialize` settled on `2025-03-26`, the one MCP version that has them. Otherwise, including before `initialize`, a batch gets a single `-32600` error with `id: null`. In an accepted batch each request gets its own response in the returned array, notifications get none (a batch of only notifications prints nothing), an empty batch gets `-32600`, and an `initialize` member gets `-32600` for that member.
- A line that is not valid UTF-8 or not valid JSON gets a parse error (`-32700`, `id: null`) and the server keeps reading.
- Tool arguments are checked against the tool's `inputSchema` before anything is sent: a declared argument of the wrong type (`team_id: 42`, `priority: 2.5`, a non-numeric `due_date: "2025-01-01"`, `assignees: "7"`) is a tool error naming the argument. Lossless conversions keep earlier callers working: an integer argument accepts a whole-number float (`2.0`) or a digit-only string (`"812"`, so `assignees: ["812"]` is sent as `[812]`) and sends an integer; arrays of string IDs (`entry_ids`, `task_ids`, `list_ids`, `space_ids`, `project_ids`, `group_ids`, `source_task_ids`, `custom_fields_to_move`, the `task_list`/`task_search` `assignees`, chat `user_ids`, and the audit-log `user_id`) also accept integers and send them as strings. Anything else is still an error: a non-numeric string, a fractional number, a boolean or an object where a number is expected. Array items, the properties of nested objects (`entries[0].id`) and the values of map arguments (`custom_type_map`) are checked the same way. `null` counts as an omitted argument; undeclared arguments are not checked.

### Dry-run

`clickup-cli mcp serve --dry-run` (or `CLICKUP_MCP_DRY_RUN=1`) keeps every tool listed, but any write a tool would send is recorded instead. The tool result is then the plan: `{"dry_run": true, "note": "No writes were sent; reads still ran.", "requests": [{"method", "url", "body"}, ...]}` (plus `error_after_plan` if a later step failed). Reads still run, so read tools return their normal results and lookups inside write tools resolve. Headers, and so the token, are never part of a plan.

### Raw requests: `clickup_api`

`clickup_api` takes `method` (GET/POST/PUT/PATCH/DELETE), `path` (relative, starting with `/v2/` or `/api/v3/`), an optional `query` object and an optional JSON `body`, and returns the raw JSON response. It is in group `api` and classed **destructive**, because it can send any method (a `DELETE`, or a `POST /v2/task/{id}/merge` that `clickup_task_merge` would be hidden for): the `read` and `safe` profiles (and `--read-only`) hide it entirely and reject calls to it. `--exclude-tools`/`--exclude-groups` lists do not constrain what it can reach unless they name `clickup_api` or the `api` group as well. Under `--dry-run` its non-GET requests are returned as a plan and not sent.

## vs. ClickUp's official MCP server

ClickUp ships [its own MCP server](https://developer.clickup.com/docs/connect-an-ai-assistant-to-clickups-mcp-server). Both are valid, aimed at different use cases.

| | `clickup-cli mcp serve` (this project) | ClickUp official MCP |
| --- | --- | --- |
| Auth | Personal API token, or OAuth through your own ClickUp app ([authentication](../authentication/)) | OAuth only |
| Hosting | Local (stdio) | ClickUp-hosted (HTTPS) |
| Data residency | Stays on your machine | Routed through ClickUp |
| Tool count | 156 (100% API coverage) | Curated subset |
| Output | Token-optimized (~98% smaller than raw JSON) | Not specified |
| Filtering | `--profile read/safe/all` + group/tool allowlist/denylist | — |
| Offline / air-gapped | ✅ | ❌ |
| Setup | `clickup-cli mcp serve` (or via .mcp.json) | OAuth flow |

**Pick this project when** you want local execution, personal-token or bring-your-own-app OAuth auth, complete API coverage, and the ability to shape a read-only or task-focused agent via the filter flags.

**Pick ClickUp's official** when you want ClickUp-hosted OAuth with no app of your own to register (multi-user), zero install, or a curated tool set that ClickUp maintains.

## Available Tools (156)

| Category | Tools | Count |
|----------|-------|-------|
| **Auth** | whoami, auth_check, auth_oauth_token | 3 |
| **Workspaces** | workspace_list, workspace_seats, workspace_plan | 3 |
| **Spaces** | space_list, space_get, space_create, space_update, space_delete | 5 |
| **Folders** | folder_list, folder_get, folder_create, folder_update, folder_delete, folder_move | 6 |
| **Lists** | list_list, list_get, list_create, list_update, list_delete, list_add_task, list_remove_task | 7 |
| **Tasks** | task_list, task_get, task_create, task_update, task_delete, task_search, task_time_in_status, task_move, task_set_estimate, task_replace_estimates, task_add_dep, task_remove_dep, task_link, task_unlink, task_add_tag, task_remove_tag, task_merge, task_time_list, task_time_add, task_time_update, task_time_delete | 21 |
| **Checklists** | checklist_create, checklist_update, checklist_delete, checklist_add_item, checklist_update_item, checklist_delete_item | 6 |
| **Comments** | comment_list, comment_create, comment_update, comment_delete, comment_replies, comment_reply, comment_subtypes | 7 |
| **Tags** | tag_list, tag_create, tag_update, tag_delete | 4 |
| **Custom Fields** | field_list, field_set, field_unset | 3 |
| **Task Types** | task_type_list | 1 |
| **Attachments** | attachment_list, attachment_upload, attachment_entity_list, attachment_entity_upload | 4 |
| **Time Tracking** | time_list, time_get, time_create, time_update, time_delete, time_start, time_stop, time_current, time_tags, time_add_tags, time_remove_tags, time_rename_tag, time_history | 13 |
| **Goals** | goal_list, goal_get, goal_create, goal_update, goal_delete, goal_add_kr, goal_update_kr, goal_delete_kr | 8 |
| **Views** | view_list, view_get, view_create, view_update, view_delete, view_tasks | 6 |
| **Members** | member_list | 1 |
| **Users** | user_get, user_invite, user_update, user_remove | 4 |
| **Chat (v3)** | chat_channel_list, chat_channel_create, chat_channel_create_location, chat_channel_get, chat_channel_update, chat_channel_delete, chat_channel_followers, chat_channel_members, chat_dm, chat_message_list, chat_message_send, chat_message_update, chat_message_delete, chat_reaction_list, chat_reaction_add, chat_reaction_remove, chat_reply_list, chat_reply_send, chat_tagged_users | 19 |
| **Docs (v3)** | doc_list, doc_get, doc_create, doc_pages, doc_get_page, doc_add_page, doc_edit_page, doc_embed_image | 8 |
| **Webhooks** | webhook_list, webhook_create, webhook_update, webhook_delete | 4 |
| **Templates** | template_list, template_apply_task, template_apply_list, template_apply_folder | 4 |
| **Guests** | guest_get, guest_invite, guest_update, guest_remove, guest_share_task, guest_unshare_task, guest_share_list, guest_unshare_list, guest_share_folder, guest_unshare_folder | 10 |
| **Groups** | group_list, group_create, group_update, group_delete | 4 |
| **Roles** | role_list | 1 |
| **Shared** | shared_list | 1 |
| **Audit Logs** | audit_log_query | 1 |
| **ACLs** | acl_update | 1 |
| **Raw API** | api | 1 |

All tool names are prefixed with `clickup_` (e.g., `clickup_task_list`).

Argument notes:

- `comment_list`, `comment_create`: pass exactly one of `task_id`, `list_id` or `view_id` (task, list-level or chat-view comments, like `comment list/create --task|--list|--view`); `assignee` is not accepted with `view_id`.
- `field_list`: pass exactly one of `list_id`, `folder_id`, `space_id` or `workspace_level: true` (with an optional `team_id`), like `field list --list|--folder|--space|--workspace-level`.
- `time_create`, `time_start`, `time_list`: `task_id` accepts `CU-` prefixed and custom (`PROJ-42`) IDs, like the task tools.
- `time_add_tags`: `tag_names` must not be empty. Optional `tag_fg` / `tag_bg` hex colours are applied to every tag; a colour not given comes from the workspace's existing tag of that name (exact match first, then case-insensitive), or defaults to `#FFFFFF` / `#000000` (ClickUp requires both on every tag). If the tags can't be read, nothing is sent.
- Update tools (`space_update`, `list_update`, `task_update`, `checklist_update`, `checklist_update_item`, `goal_update`, `user_update`, `guest_update`, `group_update`, `chat_channel_update`, `time_update`, `acl_update`) return a tool error ("nothing to update") and send nothing when no field to change is given. Empty `add_*`/`rem_*` lists count as no change.
- `space_update`: fetches the space and re-sends its current `name`, `color`, `private`, `admin_can_manage`, `multiple_assignees` and `features` with the change, each when the read returns it (ClickUp resets settings left out, e.g. a rename turned multiple assignees off). `goal_update` and `user_update` likewise fetch and re-send the fields ClickUp requires (`user_update` skips the read when `username`, `admin` and `custom_role_id` are all given, and drops a carried-over custom role when `admin` differs from the member's current admin state); `list_update` re-sends the current `name` when not renaming. Each refuses, sending nothing, when the read lacks those values. `view_update` refuses when the view can't be read. These read-then-write updates are not atomic: a change someone else makes between the read and the write is overwritten with the value read.
- `field_set`: a number or boolean `value` for a text-type field (`text`, `short_text`, `email`, `phone`, `url`) is sent as a string re-serialised from JSON (`1.50` becomes `"1.5"`; the CLI keeps the raw `--value` text). `null` is sent as is.
- `comment_reply`: `notify_all` (default `false`) is always sent, as on `comment_create`.
- `chat_channel_create` / `chat_channel_update`: `topic` and `description` are separate fields; `visibility` is `PUBLIC` or `PRIVATE` (any case accepted, anything else is rejected).
- `chat_dm`: `user_ids` are strings (numbers are accepted and stringified).
- `chat_message_send`: `type` is `message` (default) or `post`.
- `doc_create`: `parent` needs both `id` (string) and `type` (integer: 4=space, 5=folder, 6=list, 7=everything, 12=workspace); `visibility` is `PUBLIC`, `PRIVATE`, `PERSONAL`, or `HIDDEN`.
- `doc_pages`: `content: true` reads `/pages` and returns each page's `content`; otherwise `/page_listing` (metadata). Subpages are included: the tree is flattened depth-first and each subpage carries `parent_page_id`.
- `task_get`: besides the flat fields (including `time_estimate` when set), returns `parent` (when set), `tags` (names), `checklists` (`id`, `name`, `items[]` with `id`, `name`, `resolved`, `parent`), `custom_fields` that hold a value (`id`, `name`, `type`, `value`; user values shrink to `id`/`username` (or `id`/`name` for a user group), task values to `id`/`name`, attachments to `id`/`title`/`url`, and `drop_down`/`labels` values become option names), and `subtasks` when `include_subtasks: true`.
- `checklist_add_item`: returns the new item (`id`, `name`, `resolved`, `assignee`), not the whole checklist. The item is the one whose name matches (exact, then trimmed; the newest if several match), so items added in parallel under other names are never reported; only with no name match is the newest dated item used. If none can be identified (no items, or no dates to compare), it returns `{"message": ...}`.
- `user_get` / `guest_get` / `user_invite` / `guest_invite`: return the user's `id`, `username`, `email`, `role` (and `custom_role` when set). An invite response is the workspace and may list other members; the invitee is the member whose email matches (trimmed, case-insensitive), or a lone member with no email. The owner (role 1) is never taken. Otherwise the tool returns `{"invited": email, "note": ...}` instead of guessing.
- `webhook_create`: `events` must be a non-empty array of non-blank names (`["*"]` for all); `space_id` / `folder_id` / `list_id` are numeric (a numeric string is accepted); `task_id` is a string.
- `view_create`: `scope` must be `team`, `space`, `folder`, or `list`.
- `tag_update`: without both `tag_fg` and `tag_bg`, the tag is looked up (exact name first, then case-insensitively) to keep its current colours and name, and its stored name is used in the request path; an unknown tag is a tool error.
- `task_link` / `task_unlink`: `links_to` is parsed like `task_id` (`CU-` stripped, custom IDs supported); a custom/regular mix is rejected.
- `goal_create` requires `due_date`; `goal_update_kr` requires `steps_current`; key-result step values must be whole numbers.
- `space_create`: always sends the full `features` object and `multiple_assignees` (default `false`). ClickUp ignores `private` on create, so `private: true` is applied with a follow-up read and update. If that fails, the tool error names the new space id: the space exists but is public, so call `space_update` with `private: true` rather than creating it again. Under `--dry-run` the plan shows only the create and carries a `warning` that a real run also sends `PUT /v2/space/<new id>`.
- `auth_oauth_token`: exchanges an OAuth code for an access token (`POST /v2/oauth/token`); the request carries no API token.
- `folder_move`: pass one of `parent_folder_id` / `space_id` (or only `position`); `custom_type_map` values are integers.
- `task_merge`: `task_id` is the target, `source_task_ids` the tasks merged into it; custom task IDs are rejected (no endpoint support).
- `task_time_list` / `task_time_add` / `task_time_update` / `task_time_delete`: the legacy `/v2/task/{id}/time` endpoints; `task_id` accepts custom IDs; `time` defaults to `end - start`.
- `template_list`: `type` is `task` (default, paginated), `list` or `folder` (one unpaginated response; `page` is rejected).
- `chat_channel_create_location`: `location_type` is `space`, `folder` or `list`; returns the existing channel if the location already has one.
- `attachment_entity_list` / `attachment_entity_upload`: pass one of `task_id` / `custom_field_id`. Tasks use entity type `tasks` (the spec's `attachments` value 404s on the live API); custom task IDs are rejected.
- `comment_subtypes`: `comment_type` is `post` (default), `ai`, `syncup` or `ai_via_brain`.

## Pagination

Tools backed by paginated ClickUp endpoints expose pagination controls. Sixteen tools currently support pagination, across four styles:

| Tool | Style | Pagination args |
|---|---|---|
| `clickup_task_list` | page-based (v2) | `page`, `limit`, `all` |
| `clickup_task_search` | page-based (v2) | `page`, `limit`, `all` |
| `clickup_view_tasks` | page-based (v2) | `page`, `limit`, `all` |
| `clickup_template_list` | page-based (v2; task templates only) | `page`, `limit`, `all` |
| `clickup_doc_list` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_chat_channel_list` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_chat_channel_followers` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_chat_channel_members` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_chat_message_list` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_chat_reaction_list` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_chat_reply_list` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_chat_tagged_users` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_attachment_entity_list` | cursor-based (v3) | `cursor`, `limit`, `all` |
| `clickup_comment_list` | start-id-based (v2) | `start`, `start_id`, `limit`, `all` |
| `clickup_comment_replies` | start-id-based (v2) | `start`, `start_id`, `limit`, `all` |
| `clickup_audit_log_query` | body-based (v3) | `page_rows`, `page_timestamp`, `page_direction`, `limit`, `all` |

The contract is **opt-in and non-breaking**:

- **No pagination args passed.** The tool's response is identical to the pre-pagination shape — a bare compact array. Existing clients see no change.
- **Any pagination arg passed.** The response becomes an envelope:

  ```json
  {
    "items": [ /* compact items, same shape as before */ ],
    "pagination": {
      "style": "page",                 // or "cursor", "start_id", "body"
      "page": 0,                       // page-style only
      "last_page": false,              // page-style only
      "next_cursor": "...",            // cursor-style only, omitted when exhausted
      "next_start": 1700000000,        // start_id-style only, omitted when exhausted
      "next_start_id": "...",          // start_id-style only, omitted when exhausted
      "next_page_timestamp": 1700000,  // body-style only, omitted when exhausted
      "page_direction": "before",      // body-style only: caller input, or "before" when none was given
      "has_more": true,
      "returned": 42,
      "all": false,
      "truncated": false,             // true when `limit` dropped items, the 100-page cap stopped `all`, or the walk stopped on repeated pages
      "stopped_on_repeat": true        // only present when the walk stopped on repeated pages
    }
  }
  ```

With `all=true` the server walks pages until natural termination:
- **page-style**: ClickUp reports `last_page=true`.
- **cursor-style**: `next_cursor` is null or empty.
- **start-id-style**: the returned page is shorter than ClickUp's documented page size (25).
- **body-style**: the server returns an empty page, or a page that does not move the boundary and is not full while holding only rows at the boundary time (the last page of a server whose `pageTimestamp` is inclusive). A full page of rows at the boundary time stops with `has_more: true`, `truncated: true` and a `note` (more events share that millisecond than one page holds); any other page that does not move the boundary stops with `stopped_on_repeat`.

…or `limit` is reached. A hard cap of 100 pages prevents runaway loops on misbehaving endpoints, and the walk also ends when two pages in a row contain only IDs already returned (a server ignoring the page parameter); a single repeated page is dropped and the walk continues.

`has_more` reports purely whether the **server** has additional pages — not whether `limit` truncated the response. A `limit`-capped call with more results available still surfaces `next_cursor` / `next_start` so callers who want to continue from where the server left off (rather than from where the helper cut the buffer) have what they need. The body-style `next_page_timestamp` is the exception: each page is sorted into walk order before `limit` keeps its first rows, and `next_page_timestamp` is then the time of the last item **returned**, so resuming from it does not skip the items `limit` dropped.

### Audit log (`clickup_audit_log_query`)

The audit-log endpoint is Enterprise-only. Its behaviour is **verified against ClickUp's published v3 OpenAPI spec with a mock server** (`tests/test_audit_log_59.rs`), not against a live Enterprise workspace (#59). What the spec fixes, the tool follows exactly: the body is `{applicability, filter?, pagination?}`, `pagination` is `{pageRows, pageTimestamp, pageDirection}` and `pageDirection` is `before` or `after` (`NEXT`/`PREVIOUS` are accepted as aliases). Where the spec is silent, the tool is tolerant:

- **Response shape.** The spec documents no response schema, so the event array is read from `data`, `events`, `auditLogs`, `audit_logs` or `logs`, or a bare array.
- **Event time.** Read from `eventTime`, `timestamp`, `createdAt`, `created_at` or `date` (a number, a numeric string, or an RFC 3339 string) and taken as Unix milliseconds. The compact event keeps `eventTime`, plus whichever of the others is present. A full page whose last row has no readable time stops the walk with `has_more: true`, `truncated: true` and a `note`.
- **Page order.** The spec says to pass "the timestamp of the last row on the previous page" but not how a page is sorted, so each page is stably sorted into walk order (newest first for `before`, oldest first for `after`) when every row has a readable time, and the last row's time is the next `pageTimestamp`.
- **No direction.** Without `page_direction` the walk is treated as `before` (the spec's choice "for most use cases"): newest first. `pageDirection: "before"` is then sent whenever any pagination arg is given (`all`, `page_rows`, `page_timestamp` or `limit` alone; a call with no pagination args sends no block), so the server pages the same way and a resume with `next_page_timestamp` agrees with the first page. The envelope reports `page_direction: "before"`.
- **Inclusive boundary.** The spec does not say whether `pageTimestamp` is inclusive, so rows an earlier page already returned are dropped (deduplicated by `id`, else by whole value), and a page that does not move the boundary ends the walk quietly when it is not full and holds only rows at the boundary time. "Full" means at least `page_rows` rows, or, without `page_rows`, more than one row and at least as many as the biggest earlier page. A full page of boundary-time rows warns instead, because timestamp paging cannot get past more same-millisecond events than one page holds; a result of exactly one full page of same-millisecond events warns falsely, since the two cases look identical. Without `page_rows`, "full" is judged against earlier pages, so any complete result of several same-millisecond events warns. When some rows have no readable time (so the page is left unsorted), a page that does not move the boundary ends quietly only when it is short.
- **Same-millisecond events.** As with any timestamp paging, if ClickUp's boundary is exclusive, events sharing one millisecond across a page boundary can be missed.
- **First page.** The spec says the first page's `pageTimestamp` "should be the current timestamp"; the tool sends none unless `page_timestamp` is given, leaving the start to ClickUp's default.
- **`filter.eventType`.** The spec's schema types it as a single string but its example sends an array; the tool sends a string. `user_id` / `user_email` are sent as string arrays (numbers become strings, a single value is wrapped).

`truncated` is the separate signal that the returned items may not be everything the request reached. It is `true` when:

- `limit` dropped items (a `limit: 1` call on a 3-item last page returns `has_more: false, truncated: true`);
- `all=true` stopped at the 100-page cap while the server still had more (`has_more` is then also `true`);
- the walk stopped on repeated pages. The envelope then also carries `"stopped_on_repeat": true`. `has_more` and `last_page` still report what the server last said, but the resume pointers (`next_cursor`, `next_start`/`next_start_id`, `next_page_timestamp`) are omitted, because they lead back into the repeated pages. After a repeat stop, `has_more: true` does **not** mean "try `page` + 1" (or the same cursor): the server is ignoring the paging parameter, so further requests return the same items.

Non-paginated list tools that accept `limit` (`clickup_member_list`, and `clickup_template_list` with `type` `list` or `folder`) return the same envelope when `limit` is given, with `style: "none"`, `has_more: false` and `truncated`; without `limit` they return the bare array. Other non-paginated MCP list tools take no `limit`.

The CLI side mirrors this contract on every paginated command via the matching flags: the global `--all`, `--page`, `--cursor`, and `--limit`, plus `--start` + `--start-id` locally on the comment commands. CLI output stays as plain table/JSON/CSV — no envelope — but pagination state is honoured identically, and truncation (the page cap, a repeated page, or more pages after a single one) is reported on stderr.

## How It Works

The MCP server uses JSON-RPC 2.0 over stdio. It reads requests from stdin and writes responses to stdout. The server uses the same HTTP client and authentication as the CLI commands, and returns **token-efficient compact responses** — the same field flattening as the CLI's table output, but as JSON. Status objects, priority objects, assignee arrays, and timestamps are all flattened to simple values. Timestamps come back as RFC 3339 with the server machine's local offset (e.g. `2026-03-10T04:00:00+05:30`, `Z` for UTC; a bare `YYYY-MM-DD` only when ClickUp marks the value date-only), so convert them back to Unix ms before passing a time to a tool.

```
LLM ↔ JSON-RPC (stdio) ↔ clickup-cli mcp serve ↔ ClickUp API
                                ↓
                        Compact JSON response
                   (flattened, essential fields only)
```

## CLI vs MCP

| | CLI Mode (recommended) | MCP Mode |
|---|---|---|
| **Setup cost** | ~1,000 tokens (once) | 156 tool schemas loaded into context |
| **Setup** | `clickup-cli agent-config inject` | Add to MCP server config |
| **Output** | Token-efficient tables (default) | Token-efficient compact JSON |
| **Integration** | Shell commands via agent | Native tool calls |
| **Coverage** | All ~130 endpoints | All ~130 endpoints (156 tools) |
| **Best for** | Claude Code, shell-based agents | Claude Desktop, Cursor, VS Code |

**The CLI approach is preferred for token efficiency** — it costs ~1,000 tokens once for the full command reference, while MCP tool schemas consume significantly more context per session. Both have 100% API coverage with token-efficient output.

Use MCP when your tool requires native tool integration (e.g., Claude Desktop doesn't run shell commands).

Both modes deliver ~98% token reduction compared to raw API JSON. Both use the same authentication and config file.

[← Command Reference](commands)  ·  [Home →](.)

### OAuth credentials

MCP shares the CLI resolver: `--token` / `--token-kind`, then `CLICKUP_TOKEN`, then `CLICKUP_OAUTH_TOKEN`, then configured file/keychain storage. Use [BYO app login](../authentication/) to persist an OAuth credential first. OAuth uses a Bearer header on every request, including uploads. Tokens are process-wide; per-request multi-tenant OAuth is not implemented.
