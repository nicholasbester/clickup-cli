---
layout: default
title: Command Reference
description: Complete reference for every clickup-cli command — workspace, task, list, folder, time tracking, docs, chat, webhooks, and more. Covers ~130 ClickUp API endpoints.
permalink: /commands/
---

# Command Reference

Pattern: `clickup-cli <resource> <action> [ID] [flags]` (or `clkup` for short)

## Global Flags

| Flag | Description |
|------|-------------|
| `--output MODE` | `table` (default), `json`, `json-compact`, `csv`, `tsv`. Default precedence: `--output` > `CLICKUP_OUTPUT` env > `[defaults] output` in `.clickup.toml` > global config > `table` |
| `--fields LIST` | Comma-separated field names to display |
| `--no-header` | Omit table header row |
| `-q` / `--quiet` | Print IDs only, one per line |
| `--all` | Auto-walk every page; applies to every paginated list command (hard-capped at 100 pages; hitting the cap prints a stderr warning with the flag to resume from). The walk also stops, with a warning, when a page adds no new IDs |
| `--limit N` | Cap total items returned (enforced after walking, so `--all --limit 500` returns ≤500 across N pages). Applies to every list command, paginated or not |
| `--page N` | Manual page selection (v2 page-style: `task list`, `task search`, `view tasks`, `template list`). An error (exit 1) on any other command |
| `--cursor X` | Manual cursor (v3 cursor-style: `doc list`, `attachment entity-list`, all `chat *` list commands). An error (exit 1) on any other command |
| `--start MS` + `--start-id ID` | Manual boundary pair, local to `comment list` / `comment replies` (not a global flag) |
| `--token TOKEN` | Override config file token |
| `--workspace ID` | Override default workspace |
| `--timeout SECS` | HTTP timeout in seconds for each attempt (default 30, minimum 1; `0` is rejected). A timed-out read is retried once |
| `--dry-run` | Print each write request as one JSON line `{"method","url","body"}` on stdout and send nothing (also `CLICKUP_DRY_RUN=1`). Reads still run, so lookups (tags, @mentions, members) resolve. Uploads show file name, size and any extra text fields, not bytes. The token is never printed, and secret body fields and query parameters (`client_secret`, `password`, `access_token`, `refresh_token`, `token`, `api_key`, `secret`, `authorization`, case-insensitive, at any depth, and the OAuth `code` on `/v2/oauth/token`) show as `[REDACTED]`. Covers ClickUp API requests only: local file writes and keychain changes (`setup`, `auth logout`, `agent-config init` / `inject`) still happen. Exit 0 |
| `--read-only` | Refuse every write (POST/PUT/PATCH/DELETE, uploads) before it is sent, exit 1 (also `CLICKUP_READ_ONLY=1`). Reads and the typed `audit-log query` POST still run; a raw `api POST` is refused even to the audit-log endpoint. Covers ClickUp API requests only: local file writes and keychain changes (`setup`, `auth logout`, `agent-config init` / `inject`) still happen. With `mcp serve`, also limits tools to the read profile |

Paginated output never hides truncation, and stdout keeps its shape (a plain list in every output mode); the signals go to stderr:

- `warning: stopped after 100 pages (the --all cap); more results exist. Resume with ...` names the `--page`, `--cursor`, `--start`/`--start-id` or `--page-timestamp` value to continue from.
- `warning: pages N-1 and N repeated earlier results ...; results may be incomplete` (actual page numbers for page-style lists; `requests N-1 and N` for cursor, comment and audit-log walks) when two pages in a row contain only IDs already returned (a server ignoring the page parameter). A single repeated page is dropped and the walk continues.
- `note: more results exist; next page: --page N` (or `--cursor X`) `(or --all)` when a single page (no `--all`) is not the last one, as reported by the server's `last_page: false` or `next_cursor`. Endpoints that send no such signal (task templates) get no note. Comment lists print `note: more results may exist (full page); next page: --start MS --start-id ID` after a full page of 25, and `audit-log query --page-rows N` prints the next `--page-timestamp` after a full page of N.
- Under `--output json` / `json-compact` each of these is one JSON line instead (`page_cap`, `repeated_page`, `more_results`, with the resume flags in `next`); see [Stderr in JSON modes](#stderr-in-json-modes).
- Notes are skipped once `--limit` is reached. Cursor and ID values are shell-quoted when they contain spaces or shell metacharacters.

---

## setup

Configure API token and default workspace.

```bash
# Interactive
clickup-cli setup

# Non-interactive
clickup-cli setup --token pk_your_token_here

# Non-interactive on an account with several workspaces
clickup-cli --workspace 1234567 setup --token pk_your_token_here

# OAuth with your own ClickUp app (the auth login flow with default options)
clickup-cli setup --oauth
clickup-cli setup --oauth --no-browser   # print the authorization URL instead of opening a browser
```

`--workspace` (or `CLICKUP_WORKSPACE`) picks the default workspace without prompting; it must be one the token can access.

On a terminal, `setup` without `--token` asks `Authenticate with: [1] Personal API token (pk_…) [2] OAuth app (browser login)` (Enter picks 1). The personal token prompt does not echo. Choice 2 and `setup --oauth` run the same browser login as `auth login` with its default options; app credentials come from `CLICKUP_OAUTH_CLIENT_ID` / `CLICKUP_OAUTH_CLIENT_SECRET`, the saved `[oauth] client_id`, or prompts. `setup --no-browser` prints the authorization URL instead of opening a browser on that OAuth path (`--oauth` or choice 2); it is ignored if you then choose a personal token, and combining it with `--token` is a usage error. `setup` has no `--client-id` / `--client-secret` flags: use `auth login` for those and for `--keyring`, `--redirect-port` and `--login-timeout`. `setup --oauth` is refused under `--dry-run` / `--read-only`, and combining it with `--token` is a usage error. With stdin piped, `setup` reads the token from stdin as before. Personal-token setup keeps a saved `[oauth] client_id`.

```
Validating... ✓ Authenticated as Jane Smith

Only one workspace found — setting as default.
  Acme Corp (ID: 1234567)
Config saved to ~/.config/clickup-cli/config.toml
```

The path printed is the global config for your OS: `~/Library/Application Support/clickup-cli/config.toml` (macOS), `~/.config/clickup-cli/config.toml` (Linux, or `$XDG_CONFIG_HOME/clickup-cli/config.toml`), `%APPDATA%\clickup-cli\config.toml` (Windows).

---

## auth

See [OAuth registration, storage and live verification](../authentication/).

```bash
clickup-cli auth whoami    # Show current user
clickup-cli auth check     # Validate token (exit code only)
clickup-cli auth login     # BYO app; set CLICKUP_OAUTH_CLIENT_ID and CLICKUP_OAUTH_CLIENT_SECRET, or enter them at the prompt (terminal only; secret hidden)
clickup-cli auth login --no-browser  # Print URL; still waits for loopback callback
clickup-cli auth login --keyring     # Opt-in OS credential storage
clickup-cli auth login --client-id ID --client-secret @secret.txt  # Secret from a file (@- = stdin)
clickup-cli auth login --client-id ID --client-secret @- --workspace WS < secret.txt  # Secret on stdin: pass --workspace on multi-workspace accounts (the prompt cannot read stdin)
clickup-cli auth status    # Validate identity and report kind/source/workspace
clickup-cli auth logout    # Clear stored credentials (not server-side revocation)
clickup-cli auth oauth-token --client-id ID --client-secret SECRET --code CODE   # Exchange a code you already have; prints the token, stores nothing
```

`auth oauth-token` exchanges the code from an OAuth redirect for an access token
(`POST /v2/oauth/token`). It needs no configured API token and sends none. Pass the
secret as `--client-secret @path` or `@-` (stdin), or set `CLICKUP_OAUTH_CLIENT_SECRET` / `CLICKUP_CLIENT_SECRET` (the client ID can come from `CLICKUP_OAUTH_CLIENT_ID` / `CLICKUP_CLIENT_ID`), to keep
it out of shell history; it is never printed. `-q` prints just the token.

```
+----------+------------+---------------------+
| id       | username   | email               |
+====================================================+
| 12345678 | Jane Smith | jane@acme-corp.com  |
+----------+------------+---------------------+
```

---

## workspace

```bash
clickup-cli workspace list     # List workspaces
clickup-cli workspace seats    # Show seat usage
clickup-cli workspace plan     # Show current plan (plan_name, plan_id; honours --output)
```

```
+---------+-----------+---------+
| id      | name      | members |
+===============================+
| 1234567 | Acme Corp | 24      |
+---------+-----------+---------+
```

---

## space

```bash
clickup-cli space list [--archived]
clickup-cli space get <ID>
clickup-cli space create --name NAME [--private] [--multiple-assignees]
clickup-cli space update <ID> [--name NAME] [--color HEX] [--private true|false]
clickup-cli space delete <ID>
```

`space create` enables the standard feature set (due dates, time tracking, tags, time estimates, checklists, custom fields, dependencies, portfolios, priorities) and always sends `multiple_assignees` (false unless `--multiple-assignees`). ClickUp ignores `private` when it creates a space, so with `--private` the CLI follows up with a `space update` that makes the new space private (under `--dry-run` only the create is printed, plus a stderr note about the follow-up). If the follow-up fails, the error names the new space id and keeps the follow-up's exit code: the space exists but is public, so don't run the create again; run `space update <id> --private true`.

`space update` fetches the space and sends its current `name`, `color`, `private`, `admin_can_manage`, `multiple_assignees` and `features` back with your change, each one when the read returns it. ClickUp's update endpoint resets settings that are left out; a rename alone used to turn multiple assignees off. If the read lacks the name, `multiple_assignees` or `features`, nothing is sent. These read-then-write updates are not atomic: a change someone else makes between the read and the write is overwritten with the value read.

### Updates with nothing to change

Every `update` command that takes only optional flags (`space`, `list`, `task`, `checklist`, `checklist update-item`, `goal`, `user`, `guest`, `group`, `view`, `time`, `chat channel-update`, `acl update`) and its MCP tool fails locally with exit 1 ("nothing to update") when no change is given, and sends nothing. `acl update --body '{}'` counts as no change, as do empty add/remove lists in the MCP `task_update` and `group_update` tools.

```
+----------+-------------+---------+----------+
| id       | name        | private | archived |
+================================================+
| 1001     | Engineering | true    | false    |
| 1002     | Marketing   | false   | false    |
| 1003     | Operations  | true    | false    |
+----------+-------------+---------+----------+
```

---

## folder

```bash
clickup-cli folder list --space <ID> [--archived] [--parent <FOLDER_ID>]
clickup-cli folder get <ID>
clickup-cli folder create --space <ID> --name NAME [--parent <FOLDER_ID>]
clickup-cli folder update <ID> --name NAME
clickup-cli folder delete <ID>
clickup-cli folder move <ID> (--parent <FOLDER_ID> | --space <SPACE_ID>) [--position N] [--type-map SRC_TYPE_ID:DST_TYPE_ID]...
```

Create a subfolder with `--parent`: this sends `parent_folder_id` to the
[Create Folder API](https://developer.clickup.com/reference/createfolder).
The parent must belong to the specified space, and the workspace must have
subfolder support enabled. Omit `--parent` to create a top-level folder.
The MCP `clickup_folder_create` tool accepts the same optional `parent_folder_id`.

List/get tables and `json-compact` include `parent_folder` (the parent folder ID,
or `-` when absent/null). `--output json` retains API fields, including nested
lists, plus the existing derived `list_count`. The API returns folders as a flat
list; `folder list --parent <FOLDER_ID>` filters it locally to direct children.
MCP `clickup_folder_list` accepts `parent_folder_id` for the same local filter;
MCP list/get results also include `parent_folder`.

```text
id    name             parent_folder  task_count  list_count
2001  Q1 Initiatives   -              45          6
2002  Sprint Backlog   2001           128         4
2003  Product Roadmap  -              32          3
```

`folder update` only renames. To move a folder use `folder move`
(`PUT /v2/folder/{id}/position`): `--parent` nests it inside another folder
(needs workspace subfolder support), `--space` makes it a top-level folder of that
space; the two are mutually exclusive. `--position` places it among its new
siblings (top when omitted). `--type-map` (repeatable) fills `custom_type_map`,
which ClickUp requires when a task type used in the folder is unavailable at the
destination. MCP: `clickup_folder_move`.
The public folder create/update schemas and folder response schemas reviewed
on 2026-10-08 do not document a folder color field (status/list colors are
separate). Folder color controls are therefore not exposed here; use ClickUp's
UI. These limitations are based on the public documentation, not live API tests.

---

## list

```bash
clickup-cli list list --folder <ID> [--archived]
clickup-cli list list --space <ID> [--archived]    # folderless lists
clickup-cli list get <ID>
clickup-cli list create --folder <ID> --name NAME [--content TEXT] [--priority N] [--due-date DATE]
clickup-cli list create --space <ID> --name NAME   # folderless
clickup-cli list update <ID> [--name NAME] [--content TEXT]   # ClickUp requires name: without --name the current one is fetched and re-sent
clickup-cli list delete <ID>
clickup-cli list add-task <LIST_ID> <TASK_ID>
clickup-cli list remove-task <LIST_ID> <TASK_ID>
```

```
+-------+-------------------------------+------------+--------+------------+
| id    | name                          | task_count | status | due_date   |
+=========================================================================+
| 3001  | Backlog                       | 87         | -      | -          |
| 3002  | Sprint 12 (4/1/26 - 4/14/26)  | 18         | -      | 2026-04-14 |
+-------+-------------------------------+------------+--------+------------+
```

---

## task

```bash
# List and search
clickup-cli task list --list <ID> [--status S] [--assignee ID] [--tag T] [--include-closed] [--subtasks] [--order-by field] [--reverse]
clickup-cli task search [--space ID] [--folder ID] [--list ID] [--status S] [--assignee ID] [--tag T] [--include-closed] [--subtasks]

# CRUD
clickup-cli task get <ID> [--subtasks] [--custom-task-id] [--markdown]
clickup-cli task create --list <ID> --name NAME [--description TEXT] [--status S] [--priority 1-4] [--assignee ID] [--tag NAME] [--due-date DATE] [--parent TASK_ID]
clickup-cli task update <ID> [--name X] [--status X] [--priority N] [--add-assignee ID] [--rem-assignee ID] [--description TEXT] [--due-date DATE] [--parent TASK_ID]
clickup-cli task delete <ID>

# Relationships and tags
clickup-cli task add-dep <ID> --depends-on <OTHER_ID>
clickup-cli task remove-dep <ID> (--depends-on <OTHER_ID> | --dependency-of <OTHER_ID>)   # exactly one
clickup-cli task link <ID> <TARGET_ID>      # explicit ids only; CU- stripped, custom ids (both or neither) supported
clickup-cli task unlink <ID> <TARGET_ID>
clickup-cli task add-tag <ID> <TAG_NAME>
clickup-cli task remove-tag <ID> <TAG_NAME>

# Time and estimates
clickup-cli task time-in-status <ID>...    # custom ids OK; bulk mode cannot mix custom and regular ids; durations in minutes; -q prints status names (single task) or task ids (bulk)
clickup-cli task move <ID> --list <LIST_ID> [--status-map SRC_STATUS_ID:DST_STATUS_ID]... \
  [--move-custom-fields] [--custom-field FIELD_ID]...
clickup-cli task set-estimate [--id ID] --time MS                      # v2 task-level estimate
clickup-cli task set-estimate [--id ID] --time MS --assignee USER_ID|unassigned  # v3 per-user estimate
clickup-cli task replace-estimates [--id ID] --estimate USER_ID:MS [--estimate USER_ID:MS]...  # replaces every per-user estimate (Business+)

# Legacy task time tracking (prefer the `time` commands for new work)
clickup-cli task time-list [ID]                                    # one row per interval
clickup-cli task time-add [ID] --start MS --end MS [--time MS]     # --time defaults to end - start
clickup-cli task time-update <ID> <INTERVAL_ID> --start MS --end MS [--time MS]
clickup-cli task time-delete <ID> <INTERVAL_ID>

# Merge
clickup-cli task merge <TARGET_ID> --source <ID> [--source <ID>]...
```

`task time-*` use ClickUp's legacy `/v2/task/{id}/time` endpoints. Custom task IDs
(`PROJ-42`) are supported; `time-update`/`time-delete` need the task ID explicitly
(no branch auto-detect). `task merge` merges the source tasks into the target and
requires explicit regular ids: the endpoint has no custom-ID support, so a custom id
fails locally.

```
+-----------+-----------------------------------------+-------------+----------+-------------+------------+
| id        | name                                    | status      | priority | assignees   | due_date   |
+==========================================================================================================+
| abc123    | Migrate database to new cluster         | Open        | urgent   | Alex Chen   | -          |
| def456    | API rate limiter implementation          | in progress | high     | Sara Jones  | 2026-04-15 |
| ghi789    | Update onboarding docs                  | Open        | normal   | -           | -          |
+-----------+-----------------------------------------+-------------+----------+-------------+------------+
```

Priority values: 1=Urgent, 2=High, 3=Normal, 4=Low.

`--assignee` / `--add-assignee` / `--rem-assignee` take numeric user ids; anything else is rejected locally (exit 1).

`--due-date DATE` (on `task create`, `task update`, `list create`, `goal create`, `goal update`) accepts:

| Form | Meaning | `due_date_time` |
|------|---------|-----------------|
| `2026-12-31` | that calendar day in the machine's local timezone (sent as local noon) | omitted |
| `2026-12-31T09:30` / `2026-12-31T09:30:00` | that wall-clock time in the local timezone | `true` |
| `2026-12-31T09:30Z` / `2026-12-31T09:30-05:00` | that exact instant | `true` |
| `1798693200000` | Unix milliseconds (12+ digits), passed through unchanged | omitted |

ClickUp stores a date-only due date as 04:00 in the *workspace* timezone of whichever calendar day the sent instant falls on. Anchoring `YYYY-MM-DD` at local noon keeps it inside the intended day for any realistic offset between your machine and the workspace (earlier versions sent midnight UTC, which landed on the previous day for users west of UTC — #126). Pass an explicit time or offset when you need a precise instant.

`--markdown` on `task get` requests the raw `markdown_description` from ClickUp, preserving inline link URLs (e.g. `[label](https://…)`) that the flattened `description`/`text_content` fields drop. It is added to the displayed columns and appears verbatim in `--output json`.

`--parent` on `task update` re-parents a task — converting a top-level task into a subtask or moving a subtask between parents (`task create --parent` does the same at creation time). ClickUp does not support detaching a subtask back to top-level via this field.

`--description` accepts a file or stdin reference instead of an inline string: `@path` reads the value from a file, `@-` reads from stdin, and `@@text` escapes a literal leading `@`. This makes multiline content portable across shells — notably Windows PowerShell, which otherwise splits an unquoted multiline value into separate arguments. The same convention applies to every free-form text flag — `--text` (`comment create`/`update`/`reply`, `chat message-send`/`message-update`/`reply-send`), `--content` (`doc add-page`/`edit-page`, `list create`/`update`), and `--description` (`task`, `goal update`, `time`). A single trailing newline is trimmed; interior newlines are preserved. Because a leading `@` is significant, a value that should be sent literally and starts with `@` (such as an `@mention`) must be escaped as `@@` — e.g. `--text @@everyone`.

---

## checklist

```bash
clickup-cli checklist create --task <ID> --name NAME
clickup-cli checklist update <ID> [--name NAME] [--position N]
clickup-cli checklist delete <ID>
clickup-cli checklist add-item <ID> --name NAME [--assignee USER_ID]
clickup-cli checklist update-item <ID> <ITEM_ID> [--name NAME] [--resolved[=true|false]] [--assignee USER_ID] [--parent ITEM_ID]
clickup-cli checklist delete-item <ID> <ITEM_ID>
```

`add-item` prints the new item (`id`, `name`, `resolved`, `assignee`), so its `id` can go straight to `update-item` / `delete-item`. The item is the one whose name matches (exact, then trimmed; the newest if several match), so items added in parallel under other names are never reported; only with no name match is the newest dated item used.

`guest invite` and `user invite` print the invited user. ClickUp's response is the workspace and may list other members, so the invitee is the member with the invited email (trimmed, case-insensitive), or a lone member with no email; the owner is never taken. When the new object cannot be identified, a note is printed instead: on stderr under `-q`, `--output csv` and `--output tsv` (stdout stays empty), as the raw response under `--output json`, and as a JSON object under `--output json-compact` (`{"invited", "note"}` for invites, `{"message"}` for `add-item`, as the MCP tools return).

---

## comment

```bash
clickup-cli comment list --task <ID> [--start MS --start-id ID]   # also --list, --view
clickup-cli comment create --task <ID> --text TEXT [--assignee ID] [--notify-all] [--markdown] [--link-preview inline|card]
clickup-cli comment create --list <ID> --text TEXT [--assignee ID] [--notify-all] [--markdown] [--link-preview inline|card]
clickup-cli comment create --view <ID> --text TEXT [--notify-all] [--markdown] [--link-preview inline|card]
clickup-cli comment update <ID> [--markdown] [--link-preview inline|card] --text TEXT [--resolved[=true|false]] [--assignee ID]
clickup-cli comment delete <ID>
clickup-cli comment replies <ID> [--start MS --start-id ID]        # list threaded replies
clickup-cli comment reply <ID> --text TEXT [--assignee ID] [--notify-all] [--markdown] [--link-preview inline|card]
clickup-cli comment subtypes [--type post|ai|syncup|ai_via_brain]   # workspace subtype ids (default: post)

Mentions: ClickUp does not treat `@Name` in `comment_text` as a ping. Write `@Display Name` (the person's ClickUp username — spaces are fine), `<@user_id>`, or `@user_id`. The CLI looks up workspace members and submits `type: "tag"` ops. `--assignee` assigns the comment thread; it is not an @mention. Unresolved `@foo` stays literal. If a display name matches multiple distinct user IDs, it also stays literal; use `<@user_id>` (or a known `@user_id`) to disambiguate. Repeated appearances of the same user ID count as one identity. Do not put mentions inside backticks.
```

`--markdown` parses the text as CommonMark and submits ClickUp's native rich formatting (bold/italic/code/links, bullet/ordered/checked lists, code blocks; headings render bold, blockquotes indent, tables/strikethrough degrade to plain text). A link with a `user:` scheme — `[@Name](user:123)` — becomes a native @mention that notifies that user (find IDs with `member list`); the link text is informational, ClickUp renders the member's real name.

`--link-preview inline|card` turns bare HTTP(S) URLs into inline link mentions or bookmark cards, with or without `--markdown`. With `--markdown`, URLs inside Markdown links, autolinks (`<url>`), images, inline code, code blocks and HTML are left untouched; only bare URLs in text convert. Without `--markdown` the text is not parsed, so every HTTP(S) URL found in it is converted, including one inside backticks or `[text](url)` syntax. MCP tools take `link_preview`.

---

## tag

```bash
clickup-cli tag list --space <ID>
clickup-cli tag create --space <ID> --name NAME [--fg-color HEX] [--bg-color HEX]
clickup-cli tag update --space <ID> --tag NAME [--name NEW_NAME] [--fg-color HEX] [--bg-color HEX]
clickup-cli tag delete --space <ID> --tag NAME
```

Tag names are percent-encoded in the request path, so names with spaces, `#`, `/` or `?` work. `tag create` defaults the colours to `#FFFFFF` on `#7C68EE`. `tag update` always sends name and both colours (ClickUp requires them): an omitted `--name` keeps the current name, and omitted colours are read from the tag's current values. That lookup prefers an exact name match, otherwise the first case-insensitive match, and the matched tag's stored name is used in the request path and as the default name; if the tag isn't found, the command fails (exit 1) without sending anything, so pass both `--fg-color` and `--bg-color` to skip the lookup.

```
+---------------+----------+----------+
| name          | fg_color | bg_color |
+======================================+
| frontend      | #c51162  | #c51162  |
| bug           | #ff0000  | #ff0000  |
| documentation | #FF7800  | #f9d900  |
+---------------+----------+----------+
```

---

## field

Custom fields on tasks.

```bash
clickup-cli field list --list <ID>            # also --folder, --space, --workspace-level
clickup-cli field set <FIELD_ID> --value VALUE [TASK_ID]
clickup-cli field unset <FIELD_ID> [TASK_ID]   # swapped order is auto-corrected with a stderr note
```

Value can be a string, number, or JSON for complex field types. For `drop_down`, use the option ID from the field's `type_config.options`; for `labels`, pass a JSON array of option IDs. A value that parses as a number or boolean (`--value 12345`, `--value true`) is checked against the task's custom fields first: on a text-type field (`text`, `short_text`, `email`, `phone`, `url`) it is sent as the exact text you typed (`1.50` stays `"1.50"`); otherwise it is sent as parsed. MCP `clickup_field_set` does the same for a number or boolean `value`, but re-serialises it from JSON, so `1.50` becomes `"1.5"`; pass a string to keep exact text. `null` is never changed.

---

## task-type

```bash
clickup-cli task-type list
```

```
+------+-----------+-------------+
| id   | name      | name_plural |
+===================================+
| 1    | milestone | -           |
| 1003 | Bug       | Bugs        |
| 1007 | Epic      | Epics       |
+------+-----------+-------------+
```

---

## attachment

```bash
clickup-cli attachment list --task <ID>
clickup-cli attachment upload --task <ID> <FILE_PATH>

# v3 entity attachments: a task or a File-type custom field
clickup-cli attachment entity-list (--task <ID> | --custom-field <FIELD_ID>)   # honours --cursor/--all/--limit
clickup-cli attachment entity-upload <FILE_PATH> (--task <ID> | --custom-field <FIELD_ID>) [--filename NAME]
```

`entity-list`/`entity-upload` use `/v3/workspaces/{id}/{entity_type}/{entity_id}/attachments`.
Tasks are sent as entity type `tasks`: ClickUp's spec lists `attachments`, but the live
API answers 404 on it. File custom fields use `custom_fields`; after uploading to one,
set it on a task with `field set`. The v3 path has no custom-task-ID support, so
`PROJ-42` ids fail locally. `--task` is auto-detected from the branch when neither flag
is given.

---

## time

Time tracking with start/stop timer support.

```bash
# Timer
clickup-cli time start [--task ID] [--description TEXT] [--billable]
clickup-cli time stop

# CRUD
clickup-cli time list [--start-date DATE] [--end-date DATE] [--assignee ID] [--task ID]
clickup-cli time get <ID>
clickup-cli time current                   # idle: "No timer running" (table), [] (json modes), header row only (csv/tsv)
clickup-cli time create --start MS --duration MS [--task ID] [--description TEXT] [--billable]
clickup-cli time update <ID> [--start MS --end MS] [--description TEXT] [--billable BOOL]
clickup-cli time delete <ID>

# Tags
clickup-cli time tags
clickup-cli time add-tags --entry-id ID --tag NAME [--tag NAME...] [--tag-fg HEX] [--tag-bg HEX]
clickup-cli time remove-tags --entry-id ID --tag NAME
clickup-cli time rename-tag --name OLD --new-name NEW --tag-bg HEX --tag-fg HEX   # ClickUp requires both colours

# History
clickup-cli time history <ID>
```

`time list --start-date` / `--end-date` accept the same forms as `--due-date`: `YYYY-MM-DD`, `YYYY-MM-DDTHH:MM[:SS]` (local time), with `Z` or `±HH:MM` for an exact instant, or Unix ms (12+ digits). A bare `YYYY-MM-DD` covers the whole local day: `--start-date` is the start of that day and `--end-date` its last millisecond. Values are sent to ClickUp as Unix ms. A custom task ID (`PROJ-42`) passed to `--task` on `time list`, `time create`, or `time start` adds `custom_task_ids=true&team_id=<ws>` automatically.

`time add-tags` needs at least one `--tag`. ClickUp requires both colours on every tag, so a colour you don't pass is taken from the workspace's existing tag of that name (exact match first, then case-insensitive; adding an existing tag doesn't recolour it), or defaults to `#FFFFFF` on `#000000` for a new tag. If the workspace's tags can't be read, nothing is sent and the error says why; pass both `--tag-fg` and `--tag-bg` to skip the lookup. MCP `clickup_time_add_tags` behaves the same.

---

## goal

```bash
clickup-cli goal list [--include-completed]
clickup-cli goal get <ID>
clickup-cli goal create --name NAME --due-date DATE [--description TEXT] [--color HEX] [--owner ID]...
clickup-cli goal update <ID> [--name NAME] [--due-date DATE] [--description TEXT] [--color HEX] [--add-owner ID]... [--rem-owner ID]...
clickup-cli goal delete <ID>

# Key Results
clickup-cli goal add-kr <GOAL_ID> --name NAME --type TYPE --steps-start N --steps-end N [--unit UNIT] [--owner ID]... [--task-id ID]... [--list-id ID]...
clickup-cli goal update-kr <KR_ID> --steps-current N [--note TEXT]
clickup-cli goal delete-kr <KR_ID>
```

Key result types: `number`, `currency`, `boolean`, `percentage`, `automatic`

Owner ids are numeric user ids (rejected locally otherwise). `goal create` defaults `--description` to empty and `--color` to `#32a852`; `--due-date` takes the same forms as `task create --due-date`. ClickUp's goal update requires every field, so `goal update` fetches the goal and re-sends its current name, due date, description and color with your changes. These read-then-write updates are not atomic: a change someone else makes between the read and the write is overwritten with the value read.

---

## view

```bash
clickup-cli view list --workspace-level       # also --space, --folder, --list
clickup-cli view get <ID>
clickup-cli view create --name NAME --type TYPE --space <ID>   # also --folder, --list, --workspace-level
clickup-cli view update <ID> --name NAME   # fetches the view and re-sends its full config (PUT replaces the view); refuses if the view can't be read
clickup-cli view delete <ID>
clickup-cli view tasks <ID>
```

View types: `list`, `board`, `calendar`, `gantt`, `activity`, `map`, `workload`, `table`

---

## member

```bash
clickup-cli member list --task <ID>
clickup-cli member list --list <ID>
```

---

## user

```bash
clickup-cli user invite --email EMAIL [--admin] [--custom-role-id ID]
clickup-cli user get <ID>
clickup-cli user update <ID> [--username NAME] [--admin true|false] [--custom-role-id ID]
clickup-cli user remove <ID>
```

ClickUp's user update requires `username`, `admin` and `custom_role_id`, so unless you pass all three, `user update` fetches the member and re-sends the values you don't change: `admin` from the member's role (owner or admin), `custom_role_id` from its custom role when it has one. When `--admin` differs from the member's current admin state and `--custom-role-id` isn't given, the member's custom role is not re-sent (it belongs to the old role); passing the current value keeps it. A pending invite with no username yet is updated without one. If the read has no username field at all, or no role while `--admin` isn't given, nothing is sent. These read-then-write updates are not atomic: a change someone else makes between the read and the write is overwritten with the value read.

---

## chat (v3)

```bash
# Channels
clickup-cli chat channel-list [--include-closed]
clickup-cli chat channel-create --name NAME [--topic TEXT] [--description TEXT] [--visibility PUBLIC|PRIVATE]
clickup-cli chat channel-create-location (--space ID | --folder ID | --list ID) [--topic TEXT] [--description TEXT] [--visibility PUBLIC|PRIVATE] [--user ID]...
clickup-cli chat channel-get <ID>
clickup-cli chat channel-update <ID> [--name NAME] [--topic TEXT] [--description TEXT] [--visibility PUBLIC|PRIVATE]
clickup-cli chat channel-delete <ID>
clickup-cli chat channel-followers <ID>
clickup-cli chat channel-members <ID>
clickup-cli chat dm <USER_ID> [USER_ID...]

# Messages
clickup-cli chat message-list --channel <ID>
clickup-cli chat message-send --channel <ID> --text TEXT [--type message|post]
clickup-cli chat message-update <ID> --text TEXT
clickup-cli chat message-delete <ID>

# Reactions and replies
clickup-cli chat reaction-list <MSG_ID>
clickup-cli chat reaction-add <MSG_ID> --emoji NAME
clickup-cli chat reaction-remove <MSG_ID> <EMOJI>
clickup-cli chat reply-list <MSG_ID>
clickup-cli chat reply-send <MSG_ID> --text TEXT [--type message|post]
clickup-cli chat tagged-users <MSG_ID>
```

`--visibility` is case-insensitive and sent uppercase; anything other than `PUBLIC`/`PRIVATE` is rejected locally.

`channel-create-location` creates the channel of a space, folder or list; if that location already has one, ClickUp returns it. `--user` (repeatable, up to 100, de-duplicated) adds members.

---

## doc (v3)

```bash
clickup-cli doc list [--creator ID] [--archived]
clickup-cli doc create --name NAME [--visibility PUBLIC|PRIVATE|PERSONAL|HIDDEN] [--parent-type SPACE|FOLDER|LIST|EVERYTHING|WORKSPACE --parent-id ID]
clickup-cli doc get <ID>
clickup-cli doc pages <ID> [--content] [--max-depth N]
clickup-cli doc add-page <DOC_ID> --name NAME [--parent-page ID] [--content TEXT]
clickup-cli doc page <DOC_ID> <PAGE_ID>
clickup-cli doc edit-page <DOC_ID> <PAGE_ID> --content TEXT [--mode replace|append|prepend]
clickup-cli doc embed-image <DOC_ID> <PAGE_ID> <FILE> [--via-task TASK_ID] [--alt TEXT] [--mode append|prepend]
```

`doc pages` lists subpages too: the page tree is flattened depth-first, with a `parent_page_id` column (also in `--output json`, which is a flat list without nested `pages`). Default columns are `id`, `name`, `parent_page_id`; `--content` adds `date_created` and `date_updated`. `doc list` / `get` / `create` show `public` (ClickUp has no `visibility` field on docs).

`create`: `--parent-type` and `--parent-id` must be given together (the type is sent as its number: SPACE=4, FOLDER=5, LIST=6, EVERYTHING=7, WORKSPACE=12; the number itself is also accepted). `--visibility` is case-insensitive and sent uppercase. `pages` lists page metadata via `/page_listing`; `--content` switches to `/pages`, which returns page bodies. `--max-depth` applies to both.

`embed-image` uploads a local image and embeds it inline in a doc page. The ClickUp API has no doc-level upload, so the image is stored as an attachment on a host task (`--via-task`, auto-detected from the current git branch like other task-scoped commands) and referenced from the page as `![alt](url)` markdown, which ClickUp converts into a native inline image block. `--alt` defaults to the file name. `--mode` is `append` (default) or `prepend`; `replace` is intentionally unsupported — use `edit-page` to rewrite a page. Output shows the CDN url, page_id, and mode; `-q` prints just the URL.

---

## webhook

```bash
clickup-cli webhook list
clickup-cli webhook create --endpoint URL --event EVENT [--event EVENT...] [--space ID | --folder ID | --list ID | --task ID]
clickup-cli webhook update <ID> --endpoint URL --event EVENT [--event EVENT...] [--status active]
clickup-cli webhook delete <ID>
```

`--space`, `--folder`, and `--list` take numeric IDs (sent as integers); `--task` takes a task ID string. Both `create` and `update` need at least one `--event`, and `create` rejects a blank one (`update` replaces the event list; `*` subscribes to every event). MCP `clickup_webhook_create` rejects a missing or empty `events` array, or a blank name in it.

Events: `taskCreated`, `taskUpdated`, `taskDeleted`, `taskStatusUpdated`, `taskCommentPosted`, `taskCommentUpdated`, and more.

---

## template

```bash
clickup-cli template list [--type task|list|folder]   # default: task templates
clickup-cli template apply-task <TEMPLATE_ID> --list <ID> --name NAME
clickup-cli template apply-list <TEMPLATE_ID> --folder <ID> --name NAME
clickup-cli template apply-list <TEMPLATE_ID> --space <ID> --name NAME
clickup-cli template apply-folder <TEMPLATE_ID> --space <ID> --name NAME
```

Task templates are paginated (`--page`/`--all`/`--limit`). List and folder templates come
back in one response, so `--page` is rejected for them (`--limit` still caps the output).

---

## guest (Enterprise)

```bash
clickup-cli guest invite --email EMAIL [--can-edit-tags] [--can-see-time-spent] [--can-create-views] [--custom-role-id ID]
clickup-cli guest get <ID>
clickup-cli guest update <ID> [--can-edit-tags] [--can-see-time-spent] [--can-create-views]
clickup-cli guest remove <ID>

# Share/unshare resources with guests
clickup-cli guest share-task <TASK_ID> <GUEST_ID> --permission read|comment|edit|create
clickup-cli guest unshare-task <TASK_ID> <GUEST_ID>
clickup-cli guest share-list <LIST_ID> <GUEST_ID> --permission LEVEL
clickup-cli guest unshare-list <LIST_ID> <GUEST_ID>
clickup-cli guest share-folder <FOLDER_ID> <GUEST_ID> --permission LEVEL
clickup-cli guest unshare-folder <FOLDER_ID> <GUEST_ID>
```

---

## group

```bash
clickup-cli group list
clickup-cli group create --name NAME --member ID [--member ID...]
clickup-cli group update <ID> [--name NAME] [--add-member ID] [--rem-member ID]
clickup-cli group delete <ID>
```

---

## role (Enterprise)

```bash
clickup-cli role list    # id, name, inherited_role (the built-in role it extends)
```

---

## shared

```bash
clickup-cli shared list    # Tasks, lists, and folders shared with you
```

---

## audit-log (Enterprise, v3)

```bash
clickup-cli audit-log query --applicability APPLICABILITY [--event-type TYPE] [--event-status STATUS] \
  [--user-id ID]... [--user-email EMAIL]... [--start-time MS] [--end-time MS] \
  [--page-rows N] [--page-timestamp MS] [--page-direction before|after]
```

`--applicability` is required: `auth-and-security` (most use cases), `custom-fields`, `hierarchy-activity`, `user-activity`, `agent-settings-activity`, or `other-activity`; other values fail locally. `--event-type` takes ClickUp's upper-snake event names such as `USER_LOGIN`, `ROLE_CHANGE`, `TASK_CREATED` (case-insensitive). `--event-status` is one of `success`, `failed`, `warn`, `skipped`, `started`, `completed`, `error`, `system_error`. `--user-id` and `--user-email` are repeatable. Times are Unix milliseconds. `--page-direction` is `before` (older, the usual choice) or `after` (newer); `NEXT`/`PREVIOUS` are accepted as aliases. `--page-rows` must be at least 1. `--all` walks pages (maximum 100); `--limit N` caps returned items. The table shows `id`, `eventType`, `eventStatus`, `userId` and `eventTime`.

This command is verified against ClickUp's published v3 spec with a mock server, not against a live Enterprise workspace (#59). The spec documents no response schema, so the events are read from `data`, `events`, `auditLogs`, `audit_logs` or `logs` (or a bare array), and the event time from `eventTime`, `timestamp`, `createdAt`, `created_at` or `date` (Unix ms or RFC 3339). Each page is sorted into walk order (newest first for `before`, oldest first for `after`), rows an earlier page already returned are dropped (by `id`, else by whole value; identical rows within one page are kept), and the next `pageTimestamp` is the last row's time. Without `--page-direction` the walk is treated as `before`, and `pageDirection: "before"` is sent whenever a pagination block is (`--all`, `--page-rows` or `--page-timestamp`), so the first page and a resume with `--page-timestamp T` agree; a query with none of these sends no pagination block. A single full page of events all at the boundary millisecond warns instead of printing a resume note, since resuming there would repeat it. `--all` stops at an empty page, or when a page does not move the boundary: quietly when that page is not full and holds only rows at the boundary time (the last page of a server whose boundary is inclusive), with a warning that more events share timestamp T than one page holds when it is full, and with the repeat warning otherwise. A full page whose events have no readable time stops the walk with a stderr warning that results may be incomplete; without `--all` the full-page note then says the next boundary could not be read. Event times are taken as Unix milliseconds. As with any timestamp paging, events sharing one millisecond across a page boundary can be missed if ClickUp's boundary is exclusive. Without `--page-timestamp` the first request sends no timestamp, leaving the start to ClickUp's default. `--event-type` is sent as a single string, as the spec's schema says (its example shows an array). See [MCP: Audit log](mcp.md#audit-log-clickup_audit_log_query) for the full list of assumptions.

---

## acl (Enterprise, v3)

```bash
clickup-cli acl update <OBJECT_TYPE> <OBJECT_ID> [--private true|false] \
  [--grant-user USER_ID[:LEVEL]]... [--grant-group GROUP_ID[:LEVEL]]... \
  [--revoke-user USER_ID]... [--revoke-group GROUP_ID]... [--body JSON]
```

`LEVEL` is `read` (the default), `comment`, `edit` or `create` (or the numbers 1, 3, 4, 5). `--private` takes a value: `true` makes the object private, `false` removes the flag. `--revoke-user`/`--revoke-group` remove access. `--body JSON` sends a raw body and overrides the other flags.

---

## api

Raw request escape hatch for endpoints or request shapes the typed commands don't cover. It uses the same transport as every command: auth, `--timeout`, the retry policy (only GETs are retried after a 5xx), `--read-only` and `--dry-run`.

```bash
clickup-cli api GET /v2/team
clickup-cli api GET /v2/list/123/task --query 'statuses[]=in progress' --query page=0
clickup-cli api POST /api/v3/workspaces/123/docs --body '{"name":"Spec"}'
clickup-cli api PUT /v2/task/abc --body @body.json
clickup-cli api DELETE /v2/task/abc --dry-run
```

`PATH` is relative to the API base and must start with `/v2/` or `/api/v3/` (`/api/v2/` and `/v3/` are accepted too). Absolute URLs, query strings in `PATH`, `.`/`..` segments (also percent-encoded, at any depth) and whitespace are rejected (exit 1). `--query KEY=VALUE` is repeatable; values are percent-encoded. `--body` takes a JSON object or array, `@file` or `@-` (stdin) and is not allowed with GET. The raw JSON response is printed (`--output json-compact` prints it on one line).

---

## agent-config

Generate compressed CLI reference for AI agent configs.

```bash
clickup-cli agent-config show              # Print to stdout
clickup-cli agent-config inject            # Inject into CLAUDE.md
clickup-cli agent-config inject path/to/AGENT.md   # Inject into specific file
```

The injected block is delimited with `<!-- clickup-cli:begin -->...<!-- clickup-cli:end -->` and can be updated in place by re-running the command.

---

## Output Examples

### Table (default)
```
+---------+------------------------------+-------------+----------+------------+
| id      | name                         | status      | priority | assignees  |
+==============================================================================+
| abc123  | Migrate database             | Open        | urgent   | Alex Chen  |
| def456  | API rate limiter             | in progress | high     | Sara Jones |
+---------+------------------------------+-------------+----------+------------+
```

### JSON (`--output json`)
Full API response — use for scripting with `jq`.

### JSON Compact (`--output json-compact`)
Only default fields, as JSON:
```json
[{"id":"abc123","name":"Migrate database","status":"Open","priority":"urgent"}]
```

### CSV (`--output csv`)
```
id,name,status,priority,assignees,due_date
abc123,Migrate database,Open,urgent,Alex Chen,-
```

### Timestamps
ClickUp sends timestamps as Unix milliseconds. The CLI shows them in the machine's local timezone:

| Mode | Example |
|------|---------|
| table, csv, tsv | `2026-03-10 04:00` |
| json-compact, MCP responses | `2026-03-10T04:00:00+05:30` (RFC 3339 with the local offset; `Z` for UTC; fractional seconds when non-zero) |
| json | raw value, e.g. `"1773095400000"` |

The machine modes carry the offset, so an agent can convert a value back to Unix ms exactly (for example to pass it to an MCP tool, which takes Unix ms), and two instants that share a wall-clock time across a DST change stay distinct.

A bare `YYYY-MM-DD` appears only when the item's `<field>_time` flag is `false` (ClickUp's `due_date_time` / `start_date_time` for date-only dates). ClickUp may not include that flag in every response; without it a date-only due date shows its stored time (ClickUp stores date-only dates at 04:00 workspace time), and the day shown matches the workspace's day only when the machine's timezone equals the workspace's.

String values are formatted whenever they hold a millisecond timestamp. Numeric values (e.g. v3 doc `date_created`) are formatted only under date-like field names (`date*`, `*_date`, `*date_*`, `start`, `end`, `since`, `*_at`, `due*`, `timestamp`, and camelCase `*At` / `*Time` such as `createdAt`, `eventTime`). ID fields (`id`, `*_id`, `*Id`, `userid`) are never formatted.

`comment list` shortens `comment_text` to 60 characters in the table only; every other mode carries the full text.

### Quiet (`-q`)
Prints the ID of each item, one per line, whether the ID is a string or a number (member, user, role and task-type IDs are numbers).
```
abc123
def456
```

---

## status

Show current configuration.

```bash
clickup-cli status
```

```
clickup-cli v{{ site.version }}

Config:    ~/.config/clickup-cli/config.toml
Token:     pk_abc...wxyz
Workspace: 1234567
```

`Config:` shows the real path for your OS: `~/Library/Application Support/clickup-cli/config.toml` on macOS, `~/.config/clickup-cli/config.toml` on Linux, `%APPDATA%\clickup-cli\config.toml` on Windows.

`Config:` is the file whose credentials are in effect. `Project:` names the nearest `.clickup.toml` when it is not that file: it holds no token, but its workspace, output and `[git]` settings still apply over the global config. A config that exists but cannot be read or parsed is shown on an `Error:` line with a `Hint:` (`setup` is suggested only for a malformed global config; otherwise fix or remove the named file). The token and workspace that would have come from the config then read `(unknown: config unreadable, see Error)` instead of `(not configured)`; a token from `--token` or the environment is still shown masked, and `--workspace` / `CLICKUP_WORKSPACE` still shows.

---

## completions

Generate shell completions.

```bash
clickup-cli completions bash       # Bash
clickup-cli completions zsh        # Zsh
clickup-cli completions fish       # Fish
clickup-cli completions powershell # PowerShell
```

See [Installation](install) for setup instructions.

---

## mcp

Start the MCP server for native LLM tool integration. See [MCP Server](mcp) for full documentation.

```bash
clickup-cli mcp serve
```

---

## Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | Client error (bad input, 400) — includes CLI usage/parse errors |
| 2 | Auth/permission error (401, 403) |
| 3 | Not found (404) |
| 4 | Rate limited (429) |
| 5 | Server error (5xx) or request timeout (except a write already answered with a 2xx: exit 1, change applied) |

Retries: a GET (and the read-only `audit-log query` POST) is retried up to 3 times with 1/2/4-second backoff after a 5xx or a transport error (refused or dropped connection, or a response body cut off mid-read); a timeout is retried only once, because `--timeout` applies to each attempt. A write is never replayed after a 5xx or once the request may have reached ClickUp; it is retried only when the connection could not be opened (nothing was sent). A 429 is retried once for every method, uploads included, after waiting for `X-RateLimit-Reset` plus one second (1 second without the header); if the reset is more than 60 seconds away (a few seconds of clock-skew slack allowed) the command fails at once with exit 4 and a `Retry after N seconds` hint. A request timeout exits 5; the error status line shows the real 5xx code. Exception: a write ClickUp already answered with a 2xx whose response body then fails or times out exits 1 and says the change was applied (do not repeat it). Under `--output json` or `json-compact`, stderr is JSON Lines; see [Stderr in JSON modes](#stderr-in-json-modes).

### Stderr in JSON modes

Under `--output json` or `json-compact` (from the flag, `CLICKUP_OUTPUT` or the config), every line the CLI writes to stderr is one compact JSON object (#195). Table, csv and tsv print the same information as plain text, worded as before.

- A note or warning is `{"note": CODE, "message": TEXT, ...}` or `{"warning": CODE, "message": TEXT, ...}`. `message` is the plain-text line without its `note:`/`warning:` prefix; the extra fields depend on the code (below). A diagnostic never carries an `error` key.
- An error is the last line: `{"error": true, "message": ..., "exit_code": N, "hint": ... , "status": N}` (`status` only when there was an HTTP response). Usage errors (unknown flag, missing argument, a command group without its subcommand) are JSON errors with exit 1 when `--output json`/`json-compact` is in the arguments or `CLICKUP_OUTPUT` asks for it: `message` is clap's first paragraph (e.g. `unexpected argument '--bogus' found`, `the following required arguments were not provided:\n  --list <LIST>`, or `'clickup-cli task' requires a subcommand but one was not provided`) and `hint` holds the rest (tip, usage, and for a missing subcommand the group's help). A `[defaults] output` in the config is not read for them. An invalid `--output` value is reported in the mode `CLICKUP_OUTPUT` or the config gives.
- Keys are unordered: read them by name, not by position.
- Exceptions, which stay plain text: interactive prompts on a terminal (`setup` asking for a token or a workspace; `auth login` asking for a client ID or secret). Without a terminal on stdin no prompt is printed: `setup` lists the workspaces as a `workspace_choices` note and reads the piped choice, skipping up to two leading blank lines (EOF: `No workspace selected: stdin is closed ...`; only blank lines: `No workspace selected: no choice was given ...`, both ending `Pass --workspace ID or set CLICKUP_WORKSPACE`), and reads a piped token the same way (`No token provided` when stdin is empty). The other exception is everything `mcp serve` writes to stderr (stdout carries the protocol; its stderr is a log). `--help` and `--version` print to stdout. A crash (Rust panic) is not JSON.

| Code | Kind | Extra fields | When |
|------|------|--------------|------|
| `rate_limited` | note | `status` (429), `retry_after_secs` | A 429 is retried once after the wait |
| `server_error_retry` | note | `status`, `retry_after_secs` | A GET (or the audit-log query POST) got a 5xx and is retried |
| `transport_retry` | note | `reason` (`timed out`, `could not connect`, `transport error`), `retry_after_secs` | A request failed in transport and is retried |
| `more_results` | note | `next` | A single page is not the last. `next` holds the flags that fetch the next page: `--page N`, `--cursor X` (shell-quoted when needed), `--start MS --start-id ID` or `--page-timestamp MS`; add `--all` to walk the rest instead. `null` when the audit-log boundary could not be read |
| `page_cap` | warning | `pages` (100), `next` | `--all` stopped at the 100-page cap. Unlike `more_results`, `next` already ends in `--all` (e.g. `--page 100 --all`) |
| `repeated_page` | warning | `repeated` (e.g. `pages 6 and 7`, `requests 2 and 3`) | Two pages in a row held only IDs already returned; the walk stopped |
| `no_page_boundary` | warning | | An audit-log page was full but its last row had no event time; the walk stopped |
| `crowded_timestamp` | warning | `timestamp` | More audit-log events share one timestamp than a page holds |
| `dry_run` | note | `writes` | `--dry-run` printed this many write requests on stdout instead of sending them |
| `dry_run_followup` | note | `method`, `path` | `space create --private --dry-run`: a real run also sends this request |
| `unresolved_result` | note | | `-q` (or csv/tsv): a write succeeded but the created object could not be identified |
| `mention_lookup_failed` | warning | | `comment create`/`reply`/`update`: the member lookup for @mentions failed; the comment was still sent |
| `arguments_swapped` | note | `field_id`, `task_id` | `field set`/`unset` got a task ID and a field UUID in swapped order and used them the other way round |
| `embed_failed` | warning | `url`, `doc_id`, `page_id` | `doc embed-image` uploaded the image but could not edit the page; the message has the command to finish without re-uploading |
| `unknown_output_mode` | warning | `value`, `source` | An invalid output mode from `CLICKUP_OUTPUT` or the config was ignored (the output is then `table`, so this is plain text in practice) |
| `config_unreadable` | warning | | The config could not be read, so its `[defaults] output` was not applied (output is then `table`) |
| `non_default_api_url` | warning | `origin` | `auth oauth-token` / `auth login` send the client secret to a base URL other than `https://api.clickup.com` |
| `keychain_remove_failed` | warning | | A previous OS keychain credential could not be removed; file storage is used |
| `authenticated` | note | `username` | `setup` / `auth login` validated the token |
| `workspace_choices` | note | `workspaces` (`[{id, name}]`) | `setup` / `auth login` found several workspaces and needs one; on a terminal the picker follows; otherwise the piped choice is read without a prompt (leading blank lines skipped), and an empty stdin fails with exit 1 (pass `--workspace ID` or set `CLICKUP_WORKSPACE`) |
| `workspace_selected` | note | `workspace_id`, `reason` (`configured_default` or `only_workspace`), `name` (only_workspace) | `setup` / `auth login` chose the default workspace without asking |
| `config_saved` | note | `path` | `setup --token` saved the config |
| `config_replaced` | warning | `path`, `backup` | `setup` / `auth login` replaced a malformed config after copying it to `backup` |
| `project_override` | note | `path`, `setting` (`token` or `workspace_id`), `workspace_id` | The nearest `.clickup.toml` overrides what was just saved, when run from this directory |
| `project_config_unreadable` | warning | `path` | That `.clickup.toml` could not be read |
| `authorize_url` | note | `url` | `auth login`: the URL to open in a browser |
| `waiting_for_callback` | note | `timeout_secs`, `redirect_uri` | `auth login` is waiting for the browser callback |
| `browser_open_failed` | warning | | `auth login` could not open a browser; open `url` by hand |
| `oauth_saved` | note | `path`, `storage` (`file` or `keychain`) | `auth login` saved the OAuth credentials |
| `override_hint` | note | | `auth login`: flag, env or project tokens may still override the login |
| `credentials_removed` | note | `path` | `auth logout` removed stored credentials from this file |
| `logout_failed` | warning | `path`, `detail`, `hint` | `auth logout` could not use this file; `message` and `detail` are the error text, `hint` the advice (or `null`). The command then exits non-zero with a JSON error |
| `logged_out` / `no_stored_credentials` | note | | `auth logout` summary |
| `reference_injected` | note | `path` | `agent-config inject` wrote the reference into this file |
| `project_config_created` / `project_config_exists` | note | `path` | `agent-config init` created `.clickup.toml`, or left an existing one |
| `gitignore_hint` | note | | `agent-config init`: add `.clickup.toml` to `.gitignore` if it holds a token |
| `mcp_config_created` / `mcp_config_updated` / `mcp_config_unchanged` | note | `path` | `agent-config init --mcp` and `.mcp.json` |
| `mcp_tools` | note | | `agent-config init --mcp`: what the MCP server provides |

The branch-detect breadcrumb (`task_from_branch`) is printed only in table mode, so it never appears in JSON modes.

[← Home](.)  ·  [Installation →](install)  ·  [MCP Server →](mcp)
