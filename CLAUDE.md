# clickup-cli

Rust CLI for the ClickUp API, optimized for AI agent consumption. Covers all ~130 endpoints across 28 resource groups and 5 utility commands.

## Build & Test

```bash
cargo build                    # Build
cargo test                     # Run all tests
cargo test --test test_cli     # CLI smoke tests only
cargo test --test test_output  # Output formatting tests only
cargo run -- --help            # Show help
```

## Architecture

- Ships two binaries: `clickup-cli` (canonical) and `clkup` (short alias, identical behaviour)
- Entry: `src/main.rs` → `src/lib.rs`
- Commands: `src/commands/{resource}.rs` — one file per API resource group
- Models: `src/models/{resource}.rs` — serde structs for API responses
- Core: `src/client.rs` (HTTP + retry), `src/config.rs` (TOML), `src/output.rs` (formatting), `src/error.rs` (errors)

## CLI Pattern

```
clickup-cli <resource> <action> [ID] [flags]
```

## Command Groups

### Core (v0.1)
- `setup` — configure API token (or `--oauth` / choice 2: OAuth app browser login) and default workspace
- `auth` — whoami, check, login, logout, status, oauth-token
- `workspace` — list, seats, plan
- `space` — list, get, create, update, delete
- `folder` — list, get, create, update, delete, move
- `list` — list, get, create, update, delete, add-task, remove-task
- `task` — list, search, get, create, update, delete, time-in-status, add-tag, remove-tag, add-dep, remove-dep, link, unlink, move, set-estimate, replace-estimates, merge, time-list, time-add, time-update, time-delete

### Collaboration (v0.2)
- `checklist` — create, update, delete, add-item, update-item, delete-item
- `comment` — list, create, update, delete, replies, reply, subtypes
- `tag` — list, create, update, delete
- `field` — list, set, unset
- `task-type` — list
- `attachment` — list, upload, entity-list, entity-upload

### Tracking (v0.3)
- `time` — list, get, current, create, update, delete, start, stop, tags, add-tags, remove-tags, rename-tag, history
- `goal` — list, get, create, update, delete, add-kr, update-kr, delete-kr
- `view` — list, get, create, update, delete, tasks
- `member` — list
- `user` — invite, get, update, remove

### Communication (v0.4)
- `chat` — channel-list, channel-create, channel-create-location, channel-get, channel-update, channel-delete, channel-followers, channel-members, dm, message-list, message-send, message-update, message-delete, reaction-list, reaction-add, reaction-remove, reply-list, reply-send, tagged-users
- `doc` — list, create, get, pages, add-page, page, edit-page, embed-image
- `webhook` — list, create, update, delete
- `template` — list (--type task|list|folder), apply-task, apply-list, apply-folder

### Admin (v0.5)
- `guest` — invite, get, update, remove, share-task, unshare-task, share-list, unshare-list, share-folder, unshare-folder
- `group` — list, create, update, delete
- `role` — list
- `shared` — list
- `audit-log` — query (Enterprise)
- `acl` — update (Enterprise)

### Utilities
- `status` — offline summary: config path, masked token (a keychain token is not read), auth kind and source, workspace
- `completions` — generate shell completions (bash, zsh, fish, powershell)
- `agent-config` — show or inject CLI reference (auto-detects CLAUDE.md, agent.md, .cursorrules, etc.); `init --mcp` adds the `clickup-cli` server to `.mcp.json` (sorted keys, standard formatting), keeping other servers and a direct `clickup-cli`/`clkup` entry's args/env (args containing `mcp serve`) (only `command` is updated; docker/npx/shell wrappers and remote `url` entries are left untouched), replacing the file by rename, and refuses (exit 1, nothing written) a `.mcp.json` that is unreadable, not UTF-8/JSON, not an object with an object `mcpServers`, read-only, or a dangling symlink
- `api` — raw request: `api METHOD PATH [--body JSON|@file|@-] [--query K=V]...` (PATH starts with `/v2/` or `/api/v3/`)
- `mcp serve` — start MCP server (JSON-RPC over stdio, 156 tools, 100% API coverage)

## Global Flags

- `--token TOKEN` — override config file token
- `--token-kind personal|oauth` — kind of the `--token` value (default `personal`, never inferred from the prefix); OAuth tokens are sent as `Authorization: Bearer …`, personal tokens bare
- `--workspace ID` — override default workspace
- `--output MODE` — table (default), json, json-compact, csv
- `--fields LIST` — comma-separated field names
- `--no-header` — omit table header
- `--all` — auto-walk every page; applies to every paginated list command (page, cursor, start-id, body styles)
- `--limit N` — cap total items returned (enforced after walking, so `--all --limit 500` returns up to 500 across N pages); also caps non-paginated lists
- `--page N` — manual page (v2 page-style endpoints: `task list`, `task search`, `view tasks`, `template list`); an error on any other command
- `--cursor X` — manual cursor (v3 cursor-style endpoints: `doc list`, `attachment entity-list`, all `chat *` list commands); an error on any other command
- Truncation is reported on stderr (stdout shape unchanged): a `warning:` when `--all` stops at the 100-page cap (with the flag to resume) or two pages in a row repeat earlier IDs, and a `note:` with the next `--page`/`--cursor`/`--start`/`--page-timestamp` value when a single page is not the last (only when the server signals it). MCP envelopes carry `pagination.truncated`
- `--start MS` + `--start-id ID` — manual boundary pair, local to `comment list` / `comment replies` (not global; a global `--start` collided with `time create`/`time update --start`, see #91)
- `-q` / `--quiet` — IDs only (string or numeric)
- Timestamps (Unix ms) render as local `YYYY-MM-DD HH:MM` in table, csv and tsv, and as RFC 3339 with the local offset (`2026-03-10T04:00:00+05:30`, `Z` for UTC) in json-compact and MCP output, so agents can convert them back to Unix ms for MCP inputs. A bare `YYYY-MM-DD` appears only when the matching `<field>_time` flag is `false`; without the flag a date-only due date shows its stored time (ClickUp stores those at 04:00 workspace time), and the day matches only when the machine zone equals the workspace zone. Numbers are formatted only under date-like field names; ID fields never are. `--output json` keeps the raw value
- `--timeout SECS` — HTTP timeout per attempt (default 30, minimum 1; `0` is rejected); a timed-out read is retried once
- `--output tsv` — tab-separated table columns (untruncated; `\t`, `\n`, `\r`, `\\` escaped). Default output: `--output` > `CLICKUP_OUTPUT` > `[defaults] output` in `.clickup.toml` > global config > `table`
- `--dry-run` (or `CLICKUP_DRY_RUN=1`) — print each write as one JSON line `{method,url,body}` and send nothing; reads still run so lookups resolve; token never printed
- `--read-only` (or `CLICKUP_READ_ONLY=1`) — refuse every write before sending (exit 1); reads and the typed `audit-log query` POST still run (a raw `api POST` to the audit-log endpoint is still refused). `CLICKUP_READ_ONLY=1` also puts `mcp serve` in the read profile
- `--dry-run` and `--read-only` cover ClickUp API requests only; local file writes and keychain changes (`setup`, `auth logout`, `agent-config init` / `inject`) still happen

## Config

| Level | File |
|-------|------|
| Project | `.clickup.toml` (nearest ancestor of the current directory) |
| Global | `~/Library/Application Support/clickup-cli/config.toml` (macOS), `~/.config/clickup-cli/config.toml` (Linux), `%APPDATA%\clickup-cli\config.toml` (Windows); `CLICKUP_CONFIG` overrides |

```toml
[auth]
token = "pk_..."

[defaults]
workspace_id = "12345"

[git]
enabled = true      # auto-detect task ID from current git branch (default: true)
verbose = true      # print "resolved task X from branch Y" breadcrumb (default: true)
```

Resolution: `--flag` > `CLICKUP_TOKEN`/`CLICKUP_WORKSPACE` env > `.clickup.toml` > global config, per key: the two files are merged, so a token-less project file still sets `workspace_id`, `output` and `[git]` over the global ones. `[auth]` moves as a unit and comes from the project file only when it holds a token or keychain marker. `CLICKUP_CONFIG` selects one file and disables project discovery. `setup` rewrites only the token and workspace of the global config (and notes when a project file overrides them). `[oauth] client_id` is global-only.

A missing config file means "not configured". A file that exists but cannot be read or parsed is an error naming the path (never the token): `status` shows it and keeps going, the default output falls back to `table` with a warning, branch detection refuses instead of assuming `enabled = true` (only when the branch names a task), and `mcp serve` warns and starts with no default workspace. Because files are merged, an invalid global config also breaks a project file that holds its own token. A dangling config symlink is an error; a path whose parent is not a directory counts as missing.

## Auto-detect task ID from git branch

When a task-scoped command runs without an explicit ID, the CLI resolves the ID from the current git branch. Matches `CU-abc123` (→ `abc123`) and custom `PREFIX-NUMBER` IDs (→ `PROJ-42` with `custom_task_ids=true&team_id=<ws>` auto-injected). Conventional-commits prefixes (`feat/`, `fix/`, etc.) are stripped first; workflow keywords (`FEATURE-`, `BUGFIX-`, `WIP-`, `TMP-`, …) and a small set of exact technical tokens (`UTF-8`, `HTTP-2`, `SHA-256`, `X86-64`, `CVE-…`, …; a real `ES-42` or `MD-7` still resolves) are excluded. This is a heuristic: other tech-looking branches (`GPT-4-…`, `NODE-18-…`) can still resolve, so pass an explicit ID or set `CLICKUP_TASK_ID`. These exclusions apply to branch names only; an explicit or `CLICKUP_TASK_ID` value like `BUG-12` is a custom ID.

Resolution order: explicit arg → `CLICKUP_TASK_ID` env var → git branch. Explicit `CU-abc123` is stripped transparently. Destructive/ambiguous commands (`task delete`, `task link`, `task unlink`, `guest share-task`, `guest unshare-task`) never auto-detect: they ignore both the branch and `CLICKUP_TASK_ID` — pass the ID explicitly.

Disable with `CLICKUP_GIT_DETECT=0` for one call, or `[git] enabled = false` in config.

## MCP Server

Start with `clickup-cli mcp serve`. Returns token-efficient compact JSON (same flattening as CLI tables). Exposes 156 tools with 100% ClickUp API coverage — every endpoint available via CLI is also available as an MCP tool.

To limit what the server exposes, pass `--profile {all|read|safe}`, `--read-only`, `--groups`, `--exclude-groups`, `--tools`, or `--exclude-tools` (or the matching `CLICKUP_MCP_*` env vars). `--read-only` also refuses writes at the client layer; `--dry-run` (or `CLICKUP_MCP_DRY_RUN`) makes write tools return the request plan instead of sending. `clickup_api` is the raw-request tool. It can send any method, so it is classed Destructive: the `read` and `safe` profiles (and `--read-only`) hide it. `--exclude-tools`/`--exclude-groups` lists only drop it when they name `clickup_api` or the `api` group. `CLICKUP_READ_ONLY=1` also puts `mcp serve` in the read profile, so combining it with `--profile all`/`safe` is a startup error.

The `safe` profile (109 tools) hides every destructive tool plus the write tools that overwrite wholesale (`doc_edit_page`, `task_replace_estimates`), grant or change access (`acl_update`, `user_invite`, `user_update`, `guest_invite`, `guest_update`, `guest_share_*`), send data off-host (`webhook_create`, `webhook_update`), upload local files (`attachment_upload`, `attachment_entity_upload`, `doc_embed_image`) or mint credentials (`auth_oauth_token`); the list is `SAFE_EXCLUDED` in `src/mcp/classify.rs`. It also refuses access-widening arguments on tools it keeps (`space_update` `private`, chat channel `visibility: PUBLIC` and create-location `user_ids`, `doc_create` visibility other than PRIVATE/PERSONAL; `safe_profile_refusal` in `src/mcp.rs`). Tool arguments are checked against each tool's `inputSchema` before dispatch (`validate_tool_args` in `src/mcp.rs`); an id-less request is a notification and is never executed or answered; `ping` returns `{}`; `initialize` negotiates `protocolVersion` (`SUPPORTED_PROTOCOL_VERSIONS`); an invalid UTF-8 or JSON line is a `-32700` parse error and the server keeps running; batches are accepted only under the negotiated `2025-03-26`.

## Exit Codes

- 0: success
- 1: client error (400, bad input — includes CLI usage/parse errors)
- 2: auth/permission error (401, 403)
- 3: not found (404)
- 4: rate limited (429)
- 5: server error (5xx) or request timeout (except a write ClickUp already answered with a 2xx whose body then fails or times out: exit 1, and the error says the change was applied)

GETs are retried (1/2/4s backoff, 3 retries) after a 5xx or transport error, including a 2xx body cut off mid-read; a timeout only once (`--timeout` is per attempt). Writes are retried only when the connection could not be opened. A 429 is retried once for every method (uploads too) after waiting for `X-RateLimit-Reset` + 1s (1s without the header), unless the reset is more than 60s away (a few seconds of skew allowed; then exit 4 at once with a `Retry after N seconds` hint). `--output json` and `json-compact` both print errors as JSON, with `status` when known.

## Key API Notes

- "team_id" in v2 = workspace_id
- All timestamps are Unix milliseconds
- Priority: 1=Urgent, 2=High, 3=Normal, 4=Low
- task_count on folders is a string, not integer
- Custom task IDs (`PROJ-42`) are NOT accepted by `task move`, `task set-estimate --assignee`, `task replace-estimates`, or `list add-task`/`remove-task` (their endpoints have no custom-ID support) — these fail locally with guidance; pass the regular task id instead
- v3 endpoints (chat, docs, attachments) use cursor pagination; the audit-log query uses body pagination (`pagination: {pageRows, pageTimestamp, pageDirection: before|after}`)
- Tag create uses tag_fg/tag_bg, tag update uses fg_color/bg_color (API inconsistency)
- Webhook update/delete use /v2/webhook/{id} path
- Guest, audit-log, and ACL endpoints require Enterprise plan
- Audit-log query (CLI and MCP) is verified against ClickUp's published v3 spec with mocks (`tests/test_audit_log_59.rs`), not a live Enterprise workspace (#59). The spec has no response schema, so events are read from `data`/`events`/`auditLogs`/`audit_logs`/`logs` or a bare array, and the event time from `eventTime`/`timestamp`/`createdAt`/`created_at`/`date`
- Some PUTs reset fields left out of the body: `PUT /v2/space/{id}` without `multiple_assignees` turns it off (confirmed live). `space`/`goal`/`user` update fetch the current object and merge (helpers `full_space_update_body`, `full_goal_update_body`, `full_user_update_body`, shared with MCP), `list update` re-sends the current name, and every update with nothing to change (also `checklist update-item`, `acl update`) fails locally via `commands::no_changes` (#176)
- `space create` ignores `private: true`; `--private` is applied with a follow-up full update. A failed follow-up is reported with the new space id (same exit code) so the create is not retried
- Read-then-write updates (space/goal/user/list/view update) are not atomic: a concurrent change between the GET and the PUT is overwritten
- **Comments / @mentions:** ClickUp does not ping someone just because the text contains `@Name`. `comment create`/`reply`/`update` (and the MCP twins) resolve `@Display Name`, `<@user_id>`, or `@user_id` against `GET /v2/team` members and submit `type: "tag"` ops. `--assignee` only assigns the comment thread. Look up the username with `group list` or `member list`; it is the ClickUp `username` field (often `"Ada Lovelace"`, not `alovelace`). Unresolved `@tokens` stay plain text and notify nobody. If the `GET /v2/team` lookup fails and the text has an `@Name`, `@id` or `<@id>` mention (not an email address, not only `[@Name](user:id)` links), the comment still posts and the CLI prints a warning on stderr; the MCP tools (also under `--dry-run`) add a `warning` field to their result.

<!-- clickup-cli:begin -->To interface with ClickUp, use the `clickup-cli` CLI (LLM-agnostic, works with any AI agent; a short alias `clkup` is also installed). Pattern: `clickup-cli <resource> <action> [ID] [flags]`. Global flags: --output table|json|json-compact|csv|tsv (default: CLICKUP_OUTPUT env, then [defaults] output in config, then table; tsv = table columns tab-separated, untruncated, with \t \n \r \\ escaped), --fields LIST, -q (IDs only), --no-header, --token TOKEN, --token-kind personal|oauth (kind of --token; default personal), --workspace ID, --timeout SECS (per attempt, min 1; a timed-out read is retried once), --dry-run (also CLICKUP_DRY_RUN=1: each write is printed as one JSON line {method,url,body} and NOT sent; reads still run so lookups resolve; the token is never printed), --read-only (also CLICKUP_READ_ONLY=1: every write is refused before sending with exit 1; reads and the typed audit-log query POST still run, but an api POST is refused even to the audit-log endpoint; also puts mcp serve in the read profile). --dry-run/--read-only cover ClickUp API requests only, not local file writes and keychain changes (setup, auth logout, agent-config init/inject). Pagination: every paginated list command honours --all (auto-walk every page, hard-capped at 100), --limit N (cap total items after walking; also caps every other list command), --page N (v2 page-style: task list/search, view tasks, template list), --cursor X (v3 cursor-style: doc list, attachment entity-list, every chat * list), --start MS + --start-id ID (v2 comment endpoints: comment list, comment replies); --page/--cursor on any other command is an error (exit 1). audit-log query keeps --page-rows / --page-timestamp / --page-direction and now respects --all. Incomplete results are reported on stderr, never in stdout: 'warning: stopped after 100 pages ... Resume with --page N|--cursor X|...' when --all hits the cap, 'warning: pages N-1 and N (or requests N-1 and N) repeated earlier results ... results may be incomplete' when two pages in a row add no new IDs (the walk stops), and 'note: more results exist; next page: --page N|--cursor X' when the server says a single page is not the last ('more results may exist' with --start MS --start-id ID after a full comment page, or --page-timestamp T after a full audit-log page of --page-rows; not printed once --limit is reached). MCP envelopes carry pagination.truncated (limit dropped items, 100-page cap, or repeated pages). Commands: setup [--token T | --oauth [--no-browser]] (interactive setup asks: [1] personal token, typed hidden, or [2] OAuth app; --no-browser prints the login URL for the OAuth path and is a usage error with --token); auth whoami|check|status|logout|login [--no-browser] [--keyring] [--client-id ID --client-secret SECRET] [--redirect-port PORT] [--login-timeout SECS]|oauth-token --client-id ID --client-secret S --code C (prints the token, stores nothing); workspace list|seats|plan; space list [--archived]|get ID|create --name N [--private]|update ID [--name N] [--color H] [--private true|false]|delete ID; folder list --space ID [--parent ID]|get ID|create --space ID --name N [--parent ID]|update ID --name N|delete ID|move ID --parent ID|--space ID [--position N] [--type-map SRC:DST]...; list list --folder ID|--space ID|get ID|create --folder ID|--space ID --name N [--content T] [--due-date DATE]|update ID|delete ID|add-task LIST TASK|remove-task LIST TASK; task list --list ID [--status S] [--assignee ID] [--tag T] [--include-closed] [--subtasks]|search [--space ID] [--status S] [--include-closed] [--subtasks]|get [ID] [--subtasks] [--custom-task-id] [--markdown]|create --list ID --name N [--description T] [--status S] [--priority 1-4] [--assignee ID] [--tag T] [--due-date DATE] [--parent ID]|update [ID] [--name N] [--status S] [--priority N] [--add-assignee ID] [--rem-assignee ID] [--description T] [--due-date DATE] [--parent ID]|delete ID|time-in-status [ID...]|add-tag [ID] TAG|remove-tag [ID] TAG|add-dep [ID] --depends-on ID|remove-dep [ID] (--depends-on ID or --dependency-of ID)|link ID TARGET|unlink ID TARGET|move [ID] --list ID [--status-map SRC:DST]... [--move-custom-fields] [--custom-field ID]...|set-estimate [--id ID] --time MS [--assignee ID|unassigned] (task ID via --id, not positional; without --assignee sets the v2 task-level estimate)|replace-estimates [--id ID] --estimate ASSIGNEE:MS... (replaces every per-user estimate; Business+)|merge TARGET --source ID...|time-list [ID]|time-add [ID] --start MS --end MS [--time MS]|time-update ID INTERVAL --start MS --end MS [--time MS]|time-delete ID INTERVAL; checklist create --name N [--task ID]|update ID [--name N]|delete ID|add-item ID --name N (prints the new item)|update-item ID ITEM [--name N] [--resolved[=true|false]] [--assignee ID] [--parent ITEM]|delete-item ID ITEM; comment list [--task ID]|--list ID|--view ID|create [--task ID]|--list ID|--view ID --text T [--notify-all] [--markdown] [--link-preview inline|card]|update ID --text T [--resolved[=true|false]] [--markdown] [--link-preview inline|card]|delete ID|replies ID|reply ID --text T [--notify-all] [--markdown] [--link-preview inline|card]|subtypes [--type post|ai|syncup|ai_via_brain]; tag list --space ID|create --space ID --name N [--fg-color H] [--bg-color H]|update --space ID --tag N [--name NEW]|delete --space ID --tag N; field list --list ID|--folder ID|--space ID|--workspace-level|set FIELD --value V [TASK]|unset FIELD [TASK]; task-type list; attachment list [--task ID]|upload FILE [--task ID]|entity-list [--task ID]|--custom-field ID|entity-upload FILE [--task ID]|--custom-field ID [--filename N]; time list [--start-date D] [--end-date D] [--task ID]|get ID|current|create --start MS --duration MS [--task ID]|update ID [--start MS --end MS] [--description T] [--billable B]|delete ID|start [--task ID]|stop|tags|add-tags --entry-id ID --tag N [--tag-fg H] [--tag-bg H]|remove-tags --entry-id ID --tag N|rename-tag --name OLD --new-name NEW --tag-bg H --tag-fg H|history ID; goal list|get ID|create --name N --due-date DATE [--description T] [--color H] [--owner ID]...|update ID [--due-date DATE] [--add-owner ID]... [--rem-owner ID]...|delete ID|add-kr ID --name N --type T --steps-start N --steps-end N [--unit U] [--owner ID]... [--task-id ID]... [--list-id ID]...|update-kr ID --steps-current N [--note T]|delete-kr ID; view list --workspace-level|--space ID|--folder ID|--list ID|get ID|create --name N --type T --space ID|--folder ID|--list ID|update ID --name N|delete ID|tasks ID; member list [--task ID]|--list ID; user invite --email E|get ID|update ID|remove ID; chat channel-list|channel-create --name N [--topic T] [--description T] [--visibility PUBLIC|PRIVATE]|channel-create-location --space ID|--folder ID|--list ID [--topic T] [--description T] [--visibility PUBLIC|PRIVATE] [--user ID]...|channel-get ID|channel-update ID [--name N] [--topic T] [--description T] [--visibility PUBLIC|PRIVATE]|channel-delete ID|channel-followers ID|channel-members ID|dm USER...|message-list --channel ID|message-send --channel ID --text T [--type message|post]|message-update ID --text T|message-delete ID|reaction-list MSG|reaction-add MSG --emoji E|reaction-remove MSG EMOJI|reply-list MSG|reply-send MSG --text T [--type message|post]|tagged-users MSG; doc list|create --name N [--visibility PUBLIC|PRIVATE|PERSONAL|HIDDEN] [--parent-type SPACE|FOLDER|LIST|EVERYTHING|WORKSPACE --parent-id ID]|get ID|pages ID [--content] [--max-depth N] (includes subpages, with parent_page_id)|add-page DOC --name N [--content T]|page DOC PAGE|edit-page DOC PAGE --content T [--mode replace|append|prepend]|embed-image DOC PAGE FILE [--via-task ID] [--alt T] [--mode append|prepend]; webhook list|create --endpoint URL --event E [--space ID|--folder ID|--list ID]|update ID --endpoint URL --event E|delete ID; template list [--type task|list|folder]|apply-task TPL --list ID --name N|apply-list TPL --folder ID|--space ID --name N|apply-folder TPL --space ID --name N; guest invite --email E|get ID|update ID|remove ID|share-task TASK GUEST --permission P|unshare-task TASK GUEST|share-list LIST GUEST --permission P|unshare-list LIST GUEST|share-folder FOLDER GUEST --permission P|unshare-folder FOLDER GUEST; group list|create --name N --member ID|update ID [--add-member ID] [--rem-member ID]|delete ID; role list; shared list; audit-log query --applicability auth-and-security|custom-fields|hierarchy-activity|user-activity|agent-settings-activity|other-activity [--event-type T] [--event-status S] [--user-id ID]... [--user-email E]... [--start-time MS] [--end-time MS] [--page-rows N] [--page-timestamp MS] [--page-direction before|after] (Enterprise; verified against the published spec with mocks, not a live workspace); acl update TYPE ID [--private true|false] [--grant-user ID[:LEVEL]]... [--grant-group ID[:LEVEL]]... [--revoke-user ID]... [--revoke-group ID]... [--body JSON] (LEVEL read|comment|edit|create, default read); api METHOD PATH [--body JSON|@file|@-] [--query K=V]... (raw request through the same auth/retry/--read-only/--dry-run; PATH starts with /v2/ or /api/v3/; prints the raw JSON response). Updates: an update given nothing to change (including checklist update-item and acl update) exits 1 (nothing to update) and sends nothing, in the CLI and MCP; space update, goal update and user update fetch the current object and re-send the fields ClickUp requires (space update keeps multiple_assignees, private and features when the read returns them, which ClickUp otherwise resets; user update skips the read when all three fields are given), list update re-sends the current name; a change made between that read and the write is overwritten; space create --private is applied with a follow-up update because ClickUp ignores it on create, and if that fails the error names the new space id (it exists but is public: do not retry the create, run space update ID --private true); webhook create needs at least one non-blank --event; time add-tags takes a missing --tag-fg/--tag-bg from the existing tag (exact, then case-insensitive name match) or uses #FFFFFF/#000000, and sends nothing if the tags cannot be read; field set sends a numeric or boolean --value as the typed string on text-type fields. Priority: 1=Urgent 2=High 3=Normal 4=Low. Dates (--due-date): YYYY-MM-DD = that calendar day in the machine's local timezone (sent as local noon, so ClickUp's date-only snap lands on the right day in any workspace timezone); YYYY-MM-DDTHH:MM[:SS] = local wall-clock time; append Z or ±HH:MM for an exact instant; a bare integer is passed through as Unix ms. Any form with a time sets due_date_time=true. goal create/update --due-date and time list --start-date/--end-date accept the same forms (in time list a bare date means the start/end of that local day). All timestamps Unix ms. Display: table/csv/tsv show local YYYY-MM-DD HH:MM; json-compact and MCP output show RFC 3339 with the local offset (e.g. 2026-03-10T04:00:00+05:30, Z for UTC), so convert back to Unix ms before passing a time to an MCP tool; a bare YYYY-MM-DD appears only when the matching *_time flag is false (without the flag a date-only due date shows its stored time, 04:00 workspace time, and its day matches only when the machine zone equals the workspace zone); --output json keeps the raw value. -q prints numeric IDs too. team_id=workspace_id in API. 
Exit codes: 0=ok 1=client-error 2=auth 3=not-found 4=rate-limited (a 429 is retried once only if the reset is within 60s) 5=server-error-or-timeout (a write already answered 2xx whose body fails or times out exits 1: the change was applied); errors are JSON on stderr under --output json/json-compact. Config: the global config.toml (macOS ~/Library/Application Support/clickup-cli/config.toml, Linux ~/.config/clickup-cli/config.toml, Windows %APPDATA%\clickup-cli\config.toml; CLICKUP_CONFIG=PATH overrides) and the nearest ancestor .clickup.toml (project-level), merged key by key with the project file winning (workspace_id, output, [git]); [auth] comes from the project file only when it holds a token or keychain marker, so a token-less .clickup.toml can still set the workspace. setup changes only the token and workspace. A missing config means not configured; one that exists but cannot be read or parsed is an error (status shows it; branch detection refuses rather than assume enabled). 
Setup: `clickup-cli setup --token pk_XXX`. Branch-detect: when a task-scoped command runs without an explicit ID, the CLI resolves the ID from the current git branch (CU-abc123, PROJ-42 custom IDs; workflow prefixes like feat/, fix/ stripped; FEATURE-, BUGFIX-, WIP- etc. and exact tech tokens like UTF-8, HTTP-2, SHA-256, CVE-* excluded in branch names only (heuristic: GPT-4-, NODE-18- etc. can still match, so pass an explicit ID or CLICKUP_TASK_ID); an explicit or CLICKUP_TASK_ID value like BUG-12 is a custom ID). Priority: explicit arg > CLICKUP_TASK_ID env > branch. Explicit CU-abc123 is stripped to abc123. Destructive/ambiguous commands (task delete, task link/unlink, guest share-task/unshare-task) never auto-detect from the branch or CLICKUP_TASK_ID. Disable with CLICKUP_GIT_DETECT=0 or [git] enabled=false in config. OAuth: bring your own ClickUp app (CLICKUP_OAUTH_CLIENT_ID/CLICKUP_OAUTH_CLIENT_SECRET), register http://127.0.0.1:53682/callback, then auth login (refused under --dry-run/--read-only, as is setup --oauth; on a terminal it prompts for a missing client ID and, hidden, the secret; non-interactive runs fail with guidance instead). After a successful login the client ID (never the secret) is saved as [oauth] client_id in the config; client ID precedence: --client-id > CLICKUP_OAUTH_CLIENT_ID > CLICKUP_CLIENT_ID > saved [oauth] client_id > prompt; auth logout keeps [oauth] (delete that section to forget it); this redirect is verified to work with ClickUp. Token order: --token (personal unless --token-kind oauth) > CLICKUP_TOKEN (personal) > CLICKUP_OAUTH_TOKEN (OAuth) > config. Personal tokens are sent bare in Authorization; OAuth tokens as Bearer, including uploads and MCP. Config auth defaults to kind=personal, storage=file; kind=oauth selects OAuth, storage=keychain is opt-in. auth status validates identity/kind/source/workspace; auth logout clears local stored credentials, not server-side grants. task get --markdown adds include_markdown_description=true so the raw markdown_description (inline link URLs intact) is returned. comment create/reply/update --markdown converts markdown to ClickUp rich comment formatting (bold/italic/code/links/lists/code blocks; headings render bold, blockquotes indent, tables/strikethrough degrade to plain text); a link with a user: scheme ([@Name](user:123)) becomes a native @mention that notifies that user id. Comment @mentions without markdown: write `@Display Name` (ClickUp username, spaces OK), `<@user_id>`, or `@user_id` in comment create/reply/update (CLI and MCP); workspace members are resolved into `type: tag` ops. Plain `@Name` left unresolved in comment_text is NOT a mention and notifies nobody. If the member lookup (GET /v2/team) fails, the comment still posts but prints a warning on stderr (MCP: a `warning` field in the tool result) that @Name/@id/<@id> text mentions were not resolved; [@Name](user:id) links are unaffected. `--assignee` assigns the comment thread, it is not an @mention. Free-form text flags (--description, --text, --content across task/comment/doc/list/chat/goal/time) accept @path (read value from a file), @- (read from stdin), or @@text (literal leading @); useful for multiline content on shells like PowerShell that split unquoted multiline args. A value beginning with a literal @ must be escaped as @@ (e.g. @@everyone) to avoid being read as a file path. MCP server: `clickup-cli mcp serve [--profile all|read|safe] [--read-only] [--dry-run] [--groups LIST] [--tools LIST]` (also via `CLICKUP_MCP_PROFILE`, `CLICKUP_MCP_READ_ONLY`, `CLICKUP_MCP_DRY_RUN`, `CLICKUP_MCP_GROUPS`, `CLICKUP_MCP_TOOLS`); `--dry-run` makes write tools return the request plan instead of sending; `clickup_api` is the raw-request tool (classed destructive: hidden by the read and safe profiles; --exclude-groups/--exclude-tools only drop it when the api group or clickup_api is listed); the safe profile also hides tools that overwrite wholesale, change access, send data off-host, upload local files or mint credentials (109 of 156 tools); MCP comment_list/comment_create take exactly one of task_id, list_id or view_id, and field_list exactly one of list_id, folder_id, space_id or workspace_level; tool arguments are type-checked against each tool's input schema before anything is sent (an integer argument also takes 2.0 or a digit-only string; string-ID arrays also take integers, sent as strings); under the safe profile, space_update private, chat channel visibility PUBLIC or create-location user_ids, and doc_create visibility other than PRIVATE/PERSONAL are refused; an id-less tools/call is a notification and is never run.<!-- clickup-cli:end -->
