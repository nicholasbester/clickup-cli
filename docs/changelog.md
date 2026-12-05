---
layout: default
title: Changelog
description: Release notes for clickup-cli — every version's additions, changes, and fixes.
permalink: /changelog/
---

# Changelog

All notable changes to this project are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Security
- Release hardening (#179). The npm installer verifies the downloaded archive against SHA-256 hashes shipped inside the npm package (written at publish time from the release's new `SHA256SUMS`), so a replaced release asset fails the install; a missing entry or mismatch also fails. It picks the musl build on x86_64 musl systems such as Alpine, instead of the glibc build that could not start (arm64 musl keeps the glibc build, with a warning that it needs gcompat). The Homebrew formula now declares the correct licence, Apache-2.0 (it said BUSL-1.1), and takes its hashes from the published `SHA256SUMS`. The release workflow is read-only by default: only the release job can write to the repository, and only the npm job can mint the npm publish token. crates.io still publishes first, and GitHub release, npm and Homebrew publishing are separate jobs after it. Release assets are never overwritten, and the run checks them against `SHA256SUMS` before anything records a hash. Every third-party GitHub Action is pinned to a commit SHA. Every cargo build, test, clippy, coverage and publish step in CI, the release and the Docker image uses `--locked`. A release fails early if the tag does not match the `Cargo.toml` version. The AUR workflow passes the tag through environment variables instead of interpolating it into shell, accepts only `vX.Y.Z` tags (whole-value match), and skips prereleases. The docs-sync workflow retries its push when `main` has moved.

### Fixed
- Task ID resolution (#169). `task delete` no longer reads `CLICKUP_TASK_ID`: commands that never auto-detect (`task delete`, `task link`/`unlink`, `guest share-task`/`unshare-task`) now ignore the env var as well as the branch, so an exported `CLICKUP_TASK_ID` can no longer delete a task by accident. The workflow-keyword exclusion (`BUG-`, `FEATURE-`, `TEST-`, …) now applies only to branch names, so an explicit (CLI or MCP) or `CLICKUP_TASK_ID` value like `BUG-12` is sent as a custom ID with `custom_task_ids=true&team_id=<ws>`. Branch names with a small set of exact uppercase technical tokens (`UTF-8-fix`, `HTTP-2-support`, `SHA-256-check`, `X86-64`, `CVE-2024-…`) no longer resolve to bogus custom IDs; real prefixes such as `ES-42` or `MD-7` still resolve. This is a heuristic: other tech-looking branches (`GPT-4-…`, `NODE-18-…`) can still resolve, and the remedy is an explicit ID or `CLICKUP_TASK_ID`. When a custom-shaped match in the branch was skipped on purpose, the no-task-ID error now says so and suggests an explicit ID or `CLICKUP_TASK_ID`. When branch auto-detect is disabled (`CLICKUP_GIT_DETECT=0` or `[git] enabled = false`), the error says so and how to re-enable it. The MCP schemas of `clickup_guest_share_task`/`unshare_task` now describe CU- and custom `task_id` values and the optional `team_id`. `guest share-task`/`unshare-task` and their MCP tools now strip `CU-` and send custom IDs with `custom_task_ids`/`team_id`.

- Output fixes (#170): `-q` now prints numeric IDs (`member list`, `auth whoami`, `role list`, `task-type list`, `user get` printed nothing). `comment list` shortens `comment_text` to 60 characters only in the table; json, json-compact, csv and tsv carry the full text. Millisecond timestamps render in the local timezone instead of a bare UTC date that could show the previous day: `YYYY-MM-DD HH:MM` in table, csv and tsv, and RFC 3339 with the local offset (`2026-03-10T04:00:00+05:30`, `Z` for UTC) in json-compact and MCP output, so agents can convert them back to Unix ms for MCP inputs. Only a value whose `<field>_time` flag is `false` shows the date alone. Numeric timestamps (e.g. v3 doc `date_created`) are formatted under date-like field names; ID fields (`id`, `*_id`, `*Id`, `userid`) never are. `task time-in-status` labels durations as minutes (it said `ms`) and gives structured rows under json-compact/csv/tsv (`-q` then prints status names); the MCP `clickup_task_time_in_status` description now says `by_minute` is minutes and `since` is Unix ms. `time current` with no running timer (`data` null or absent) prints "No timer running" (`[]` in json modes, header row only in csv/tsv, `[]` in MCP `clickup_time_current`) instead of a row of dashes or `[null]`. `workspace seats` keeps ClickUp's `"Infinity"` guest seats instead of showing 0.

- HTTP client error handling (#172). Uploads now share the status mapping of other requests: a 403 exits 2 with the plan hint, a 429 is retried once, and a `{"message": …}` error body is shown instead of "HTTP 400". The 429 wait for `X-RateLimit-Reset` is capped at 60 seconds: a later reset fails at once with exit 4 instead of blocking (under `mcp serve`, every other tool call too), and rate-limit errors with a known reset carry the `Retry after N seconds` hint. Server errors report their real status (a 502 printed `Status: 500`). `--timeout 0`, which made every request time out before it was sent, is rejected. `--output json-compact` now prints errors as JSON like `--output json`, and `workspace plan`, `acl update`, `task time-in-status`, `shared list` and plain status messages print JSON under it. GETs (and the read-only `audit-log query` POST) are retried with the 1/2/4-second backoff after a transport error (refused or dropped connection, or a 2xx body cut off mid-read, which used to exit 1 with `Status: 200`); a timeout is retried only once, since `--timeout` applies to each attempt. A write is retried only when the connection could not be opened, so nothing was sent. A request timeout now exits 5 instead of 1, with a timeout-specific hint. The 429 wait adds one second to `X-RateLimit-Reset`, reads a millisecond value correctly, allows a few seconds of clock skew on the 60-second cap, and is available even after earlier 5xx or transport retries; without the header it still retries after 1 second but gives no `Retry after` hint. JSON errors include `status` when known. A write whose 2xx response body cannot be read, even through a timeout, is not retried, exits 1 instead of 5, and says ClickUp accepted it (with the real status) and the change was applied. The MCP `doc` embed-image tool gives the same no-attachment-URL advice as the CLI. `doc embed-image` reports an upload that returned no attachment URL as exit 1 with advice to check the task's attachments before retrying (it used to exit 5 like a server error). The human error output no longer prints `Status: 0` for errors without an HTTP status.

- Config resolution (#171): `setup` now keeps the rest of the config (`[defaults] output`, `[git]`, the saved OAuth client ID) and changes only the token and workspace; before, it dropped `output` and `[git]`, silently turning branch detection back on. A project `.clickup.toml` and the global config are now merged key by key (project wins), so a token-less project file's `workspace_id` and `[git]` settings apply instead of being ignored, and a token-only project file keeps the global workspace. `[auth]` still comes whole from the project file only when it holds a token or keychain marker. `status` shows a `Project:` line when such a file applies, and `setup` notes when the current directory's `.clickup.toml` overrides the token or workspace it just saved. `[oauth] client_id` stays global-only. `setup` now reads the existing global config before any network call, so an unusable one fails first (a malformed one is still backed up and replaced, but by `setup` and `auth login` only after the new credentials are validated), and it refuses a config path that is a dangling symlink instead of replacing it.
- Unreadable or invalid config (#183): a config file that exists but cannot be read or parsed is reported with its path and the reason (never the token) instead of being treated as "not configured" or skipped. `status` stays offline and successful but prints an `Error:` line with a hint (`setup` only for a malformed global config, otherwise fix or remove the named file); the `[defaults] output` lookup warns and falls back to `table`; branch detection fails closed when the branch names a task, instead of assuming `enabled = true`; `mcp serve` warns and starts with no default workspace instead of dropping it silently. A missing config (or a path under a non-directory) still just means "not configured"; a dangling config symlink (global, or a project `.clickup.toml`) is an error. `auth logout` clears what it can and exits non-zero naming any config file it could not use (for example a dangling project link), instead of stopping at the first one. An empty `CLICKUP_CONFIG` gets its own hint (unset it or point it at a file). Because project and global configs are now merged, an invalid global config also breaks a directory whose `.clickup.toml` holds its own token.

- Audit-log query, CLI and MCP, checked against ClickUp's published v3 spec with a spec-shaped mock (#59); it is still not verified against a live Enterprise workspace. Fixes: the CLI read events only from `data`/`audit_logs` and the MCP tool only from `data`/`events`; both now share one list (`data`, `events`, `auditLogs`, `audit_logs`, `logs`, or a bare array). Event times are also read from `createdAt`/`created_at` and RFC 3339 strings, so `--all` no longer stops after one page when events carry no numeric `eventTime`. Each page is sorted into walk order (newest first for `before` or no direction, oldest first for `after`) before rows already returned are dropped (by `id`, else by whole value) and before `limit` applies, and the next `pageTimestamp` is the last row's time; a page sorted against the walk no longer loses rows or stops on repeated pages. With no direction the walk is treated as `before`: whenever a pagination block is sent (`--all`/`all`, `--page-rows`/`page_rows`, `--page-timestamp`/`page_timestamp`, or MCP `limit` alone) it carries `pageDirection: "before"`, so a resume agrees with the first page, and the MCP envelope reports `page_direction: "before"`. A page that does not move the boundary ends the walk quietly when it is not full and holds only boundary-time rows (an inclusive `pageTimestamp`); a full page of boundary-time rows warns that more events share that timestamp than one page holds (MCP: `has_more`/`truncated` true and a `note`); anything else stops with the repeat warning / `stopped_on_repeat`. Identical id-less rows within one page are both kept. A full page with no readable event time no longer ends `--all` silently: the CLI warns that results may be incomplete (and the single-page note says the boundary could not be read), and MCP returns `has_more: true`, `truncated: true` and a `note`. MCP: `next_page_timestamp` is the time of the last item returned, so resuming after a `limit` cut skips nothing; `user_id`/`user_email` are sent as string arrays (numbers converted, a single value wrapped) and other value types are an error instead of a silently dropped filter; `page_rows` must be an integer of at least 1, as must CLI `--page-rows`. The compact MCP event keeps `timestamp`/`createdAt`/`created_at`/`date` when present. The CLI table now shows `id, eventType, eventStatus, userId, eventTime` (filled from whichever time field the event has) instead of `createdAt`. The remaining assumptions are listed in `docs/mcp.md`.
- Pagination no longer hides truncation (#173). `--all` stopping at the 100-page cap prints a stderr warning naming the `--page`/`--cursor`/`--start --start-id`/`--page-timestamp` value to resume from; a single page that is not the last prints a stderr note with the next `--page`/`--cursor`/`--start` value (so a v3 list's `next_cursor` is no longer discarded); `audit-log query --page-rows N` without `--all` notes the next `--page-timestamp` after a full page; endpoints without a `last_page` signal (task templates) print no note; cursor and ID values in hints are shell-quoted when needed. Every walker, CLI and MCP, drops a page whose IDs were all returned already and stops after two such pages in a row (for example `template list --all` against a server that ignores `page=`); the CLI warns that results may be incomplete. Stdout keeps its shape. MCP pagination envelopes gain `truncated`, true when `limit` dropped items, the page cap stopped `all=true`, or the walk stopped on repeated pages (then `stopped_on_repeat: true` is added and the resume pointers are omitted); `has_more` and `last_page` still report only server state. `clickup_member_list` gains `limit`, and it and `clickup_template_list` (`type` list/folder) return the envelope with `truncated` when `limit` is given. **MCP shape change:** `clickup_template_list` with `type` `list` or `folder` plus `limit` now returns `{items, pagination}` instead of a bare array (without `limit` it is still a bare array). `--limit` now caps every list command, including non-paginated ones such as `member list` (one-row summaries such as `workspace seats` and `shared list` are not affected), and `--page` / `--cursor` on a command that does not paginate that way fail with exit 1 instead of being ignored.

- Commands and MCP tools that printed `-` or dropped data because they read the wrong level of ClickUp's response (#174). `guest get`/`update`/`share-*` show the guest's user (id, username, email, role). `guest invite`, `user invite` and the MCP invite tools pick the invitee out of `team.members[]` (which may list other members) by email (trimmed, case-insensitive), or as a lone member with no email, never the owner; when neither applies they say so instead of reporting another member (`{invited, note}` in MCP and under `--output json-compact`, the raw response under `--output json`, the note on stderr under `-q`, csv and tsv). MCP `clickup_user_get`/`clickup_guest_get`/`clickup_user_invite`/`clickup_guest_invite` return `id`, `username`, `email`, `role`, `custom_role`. `workspace plan` reads the integer `plan_id` and `plan_name` and honours `--output` (it always printed `Plan: -`; table output is now a `plan_name`/`plan_id` table). `checklist add-item` and `clickup_checklist_add_item` return the new item (a name match always wins, exact then trimmed, newest among matches; only without one the newest dated item; a note when none can be identified) instead of the checklist, so its id feeds update/delete-item. `doc pages` and `clickup_doc_pages` list subpages, flattened depth-first with `parent_page_id`; **`doc pages --output json` is now a flat list** (no nested `pages` arrays), and without `--content` the table drops the date columns `/page_listing` never returned. The MCP tool returns `content` when asked. `clickup_task_get` now returns `subtasks` (with `include_subtasks`), `parent`, `time_estimate`, `tags`, `checklists` with item ids, and set `custom_fields` with compact values (users/tasks/attachments trimmed to identifying keys, `drop_down`/`labels` as option names). Columns that never existed in the API are replaced: docs show `public` (not `visibility`), chat reactions `user_id` (not `user`), and `role list` `inherited_role` (not `custom`).

- Updates no longer reset settings or send empty bodies (#176). `space update` (and MCP `clickup_space_update`) fetches the space and re-sends its current `multiple_assignees`, `private`, `admin_can_manage`, `features`, name and color with the change, each when the read returns it: before, a rename silently turned multiple assignees off for the whole space. `space update` gains `--private true|false`. `goal update` and `user update` likewise fetch and re-send the fields ClickUp requires (`user update` skips the read when all three fields are given, leaves out a null username, and drops a carried-over custom role when `--admin` differs from the current admin state), `list update` re-sends the current name when not renaming, and each refuses (sending nothing) when the read doesn't return those values; `view update` now also refuses an empty read instead of sending `name: ""` with default settings. These read-then-write updates can overwrite a change made between the read and the write. Every update with nothing to change (`space`, `list`, `task`, `checklist`, `checklist update-item`, `goal`, `user`, `guest`, `group`, `view`, `time`, `chat channel-update`, `acl update`, and their MCP tools, where empty add/remove lists count as no change) fails locally with exit 1 instead of sending `{}`. `space create --private` is applied with a follow-up update, since ClickUp creates the space public; if the follow-up fails, the error names the new space id and keeps the follow-up's exit code, so the create isn't retried, and `--dry-run` notes the follow-up on stderr (MCP: a `warning` field in the plan). `webhook create` requires at least one non-blank `--event` (MCP: a non-empty `events` array of non-blank names). `time add-tags` requires a `--tag` and always sends `tag_fg`/`tag_bg`, from the flags, the existing tag of that name (matched exactly, then case-insensitively), or `#FFFFFF`/`#000000`; if the tags can't be read it sends nothing. `field set` sends a numeric or boolean `--value` as the typed string when the field is a text type (MCP re-serialises the JSON value). MCP tool descriptions mention the extra reads.

- `agent-config init --mcp` no longer replaces a `.mcp.json` it cannot parse (dropping the user's other MCP servers) and no longer panics when the top level or `mcpServers` is not a JSON object: it exits 1, says why, and writes nothing (not even `.clickup.toml`). It now says "created" for a new file instead of always "updated". An existing `clickup-cli` entry that runs the binary directly (a `clickup-cli`/`clkup` command with `args` containing `mcp serve`, possibly after global flags) keeps its `args` (such as `--profile read`), `env` and other keys; only `command` is updated, so a read-only server no longer silently gains write access. Any other `clickup-cli` entry (a `docker`, `npx` or shell wrapper, or a remote `url` server) is left untouched (reported as not recognised as `clickup-cli mcp serve`) and the file is not rewritten. A new `.mcp.json` gets the umask's default permissions. `.mcp.json` is validated and written (temp file plus rename, at a symlink's target) before `.clickup.toml`, so a refused or failed `.mcp.json` leaves `.clickup.toml` uncreated; unreadable, non-UTF-8 and read-only files and dangling symlinks are refused with exit 1, and a leading UTF-8 BOM is accepted. The file is rewritten with sorted keys and standard JSON formatting; other servers' values are kept. Because `.mcp.json` is replaced by renaming a temp file over it, a writable `.mcp.json` in a non-writable directory is refused cleanly, and a hard-linked `.mcp.json` is detached from its other links. `agent-config init` now validates `--token` before the "`.clickup.toml` already exists" check, so a malformed token exits 1 even when `.clickup.toml` exists. Comment create/reply/update (CLI and MCP) no longer hide a failed `GET /v2/team` member lookup: when the text has an `@Name`, `@id` or `<@id>` mention (not an email address, not only `[@Name](user:id)` links), the comment still posts, but the CLI prints a warning on stderr and the MCP result, including a `--dry-run` plan, gains a `warning` field saying those mentions were not resolved and will notify nobody (#177).

### Changed
- **Docker:** the image runs as the unprivileged user `clickup` (uid 10001) with `/home/clickup` as its home and working directory, instead of root (#179). A config mounted at the old `/root/.config/clickup-cli` is no longer read (it shows as "Not configured"). Mount it and point `CLICKUP_CONFIG` at it, running as your own uid: `docker run --user "$(id -u):$(id -g)" -e CLICKUP_CONFIG=/config/config.toml -v ~/.config/clickup-cli/config.toml:/config/config.toml:ro …`, or pass `CLICKUP_TOKEN` and `CLICKUP_WORKSPACE` instead (`docs/mcp.md`).

- Library API (#172): `CliError::ServerError` gained a `status: Option<u16>` field (the real 5xx code, `None` for a timeout or unusable response), so code that builds or destructures it must change. Its `Display` now appends ` (HTTP <status>)`, and `RateLimited` appends ` (retry after N seconds)` when known, so MCP tool errors carry them; the new `CliError::message()` returns the bare message. New public items: `client::MAX_RATE_LIMIT_WAIT_SECS`, `ClickUpClient::with_retry_unit` and `output::is_json_mode`.
- The "bring your own OAuth app" error and `docs/authentication.md` now give ClickUp's current registration path (Settings > Apps > OAuth apps > Create, in a workspace you own or administer) instead of "Create new app".
- Website: the Authentication page is in the navigation, Quick Start shows `setup --oauth` and `auth status`, and the homepage has a "Built for Agents" section covering `--dry-run`, `--read-only`, `--output tsv`, `api` and OAuth login.

## [0.21.0] - 2026-12-03

### Added
- OAuth 2.0 with your own ClickUp app (#7). `auth login` opens ClickUp's consent page, receives the code on a loopback listener (it waits through stray requests until the redirect with this login's `state` arrives) at `http://127.0.0.1:53682/callback` (`--redirect-port`, `--no-browser`, `--login-timeout`), exchanges it and saves the token with `kind = "oauth"`. `--keyring` stores the token in the OS keychain instead of the config file (`keyring` Cargo feature, on by default; build with `--no-default-features` to drop it). `auth status` validates the effective credentials and reports user, kind, source and workspace; `auth logout` clears stored credentials (not the server-side grant). OAuth tokens are sent as `Authorization: Bearer …` on every request, including uploads and MCP; personal tokens are still sent bare. An existing OAuth token can be supplied with `CLICKUP_OAUTH_TOKEN` or `--token … --token-kind oauth`; `CLICKUP_CONFIG` selects an explicit config file. The callback listener keeps waiting through stray requests (wrong state, other paths, preflights, idle sockets) until the right one arrives or `--login-timeout` passes, and compares `state` in constant time. Login reuses `--workspace`, `CLICKUP_WORKSPACE` or a still-authorized saved default before prompting. App credentials come from `--client-id`/`--client-secret` (the secret also as `@path` or `@-`), `CLICKUP_OAUTH_CLIENT_ID`/`CLICKUP_OAUTH_CLIENT_SECRET` or `CLICKUP_CLIENT_ID`/`CLICKUP_CLIENT_SECRET` for both `auth login` and `auth oauth-token`, and a warning names the origin when the API base URL would send the secret somewhere other than https://api.clickup.com. A failed exchange reports ClickUp's real HTTP status with a "codes are single-use, authorize again" hint. `auth logout` says "No stored credentials found" when there was nothing to remove. `status` stays offline: it shows a masked token (prefix/suffix) for flag, environment and file tokens, and says a keychain token is in the keychain without reading it. `setup` and `auth login` back up a config that is not valid TOML to `<config>.bak` and replace it instead of failing (other read errors still fail), and switching from keychain to file storage only warns when the old keychain entry cannot be removed. `auth logout` leaves files without credentials untouched and, when the keychain is unavailable, names the `storage = "keychain"` line to remove. `CLICKUP_CONFIG` also stops the project `.clickup.toml` from supplying the default output mode. `auth logout` and `agent-config init` write local files without `--dry-run`/`--read-only` gating, like `setup`. Verified live against ClickUp: the `http://127.0.0.1:53682/callback` redirect is accepted and the exchanged token works as `Bearer`; see `docs/authentication.md`.

- `auth login` and `setup --oauth` prompt on a terminal for a missing OAuth app client ID and secret (the secret without echo), after a one-line pointer to app registration (#7). Without a terminal the existing bring-your-own-app error is unchanged, so scripts never wait on a prompt.
- `setup --oauth`, and choice 2 of the new interactive `setup` question (`[1] Personal API token` / `[2] OAuth app`), run the `auth login` browser flow with default options (#7); `setup --no-browser` prints the authorization URL instead of opening a browser. It is refused under `--dry-run` / `--read-only`; `--oauth` or `--no-browser` with `--token` is a usage error. Non-interactive `setup` is unchanged. Hidden prompts switch echo off before printing the prompt, so input typed after the secret prompt appears is never shown, and the terminal is restored if the process is interrupted or terminated (Ctrl-C, SIGTERM, SIGHUP, SIGQUIT) during the read. A blank line at the workspace picker asks again (up to 3 times). On Windows only a real console counts as interactive (Git Bash/mintty does not), and a terminal that cannot read hidden input fails with exit 1 naming the non-interactive alternatives.
- A successful OAuth login remembers the app's client ID (never the secret) as `[oauth] client_id` in the config (#7). Precedence: `--client-id` > `CLICKUP_OAUTH_CLIENT_ID` > `CLICKUP_CLIENT_ID` > saved value > prompt. `auth logout` and personal-token `setup` keep it; delete the `[oauth]` section to forget it. `status` shows it when present.

### Changed
- Interactive `setup` no longer echoes the personal API token as you type it (#7).
- `auth login`, `auth oauth-token` and MCP `clickup_auth_oauth_token` share one code exchange (#7): it sends no `Authorization` header, is never retried, does not follow redirects, caps the response at 64 KiB and reports only the HTTP status on failure, so a provider error body cannot echo the client secret or code. `--read-only` refuses it and `--dry-run` prints it with `client_secret`/`code` redacted. `auth login` itself is refused under `--dry-run`/`--read-only`, before it binds the port or opens the browser.
- `setup` honours `--workspace` and `CLICKUP_WORKSPACE` (the workspace must be one the token can access) instead of always showing the workspace picker, so it can run non-interactively on an account with several workspaces. When the picker does run and stdin is closed, it fails with "No workspace selected: stdin is closed" instead of "Invalid selection".

## [0.20.0] - 2026-12-02

### Fixed
- Writes are no longer retried after a 5xx (#161). ClickUp can apply a POST/PUT/PATCH/DELETE and still answer 5xx, so the old 4-attempt backoff could create duplicate tasks, comments or time entries. Only reads are retried now (GET/HEAD, plus the read-only `audit-log query` POST); a failed write (5xx, timeout, or a connection dropped after the request was sent, including `attachment upload`/`doc embed-image`) exits with a "not retried … check its current state before repeating it" message. 429 is still retried once for every method.
- `--output csv` quotes fields per RFC 4180 (commas, double quotes, CR/LF), so multi-value cells such as several assignees no longer shift the following columns (#161).
- `workspace seats` reads the documented `members.*` / `guests.*` objects instead of a non-existent `seats.members.*` wrapper that always printed 0/0, and adds `empty_seats`, `filled_guest_seats`, `total_guest_seats` and `empty_guest_seats` columns (#161).
- Table/CSV output for wrapped single-resource responses no longer prints `-` (#161): `chat channel-get`/`channel-create`/`channel-update`/`dm` (and the MCP channel tools) unwrap `{data: …}`, `tag update` unwraps `{tag: …}` and maps `fg_color`/`bg_color` to the `tag_fg`/`tag_bg` columns, `webhook create`/`update` unwrap `{id, webhook: …}`, `webhook list` (CLI and MCP) fills `status` from `health.status`, and `task set-estimate --assignee` / `task replace-estimates` show `total_time_estimate` plus the per-user estimates from `{data: …}`.
- The 404 hint names the request path (e.g. `Check the IDs in '/v2/task/abc'`) instead of `Check the ID ''`, and only suggests `--custom-task-id` for task endpoints (#161).

Request bodies that did not match ClickUp's OpenAPI spec (#161):
- `task set-estimate --assignee` and MCP `clickup_task_set_estimate` with `user_id` send the spec's bare array `[{assignee, time}]` to `PATCH time_estimates_by_user` instead of `{time_estimates: [{user_id, time_estimate}]}`. `--assignee` (and MCP `user_id`) accepts a numeric user id or `unassigned`; any other MCP `user_id` is an error instead of silently setting the task-level estimate.
- `time update` (CLI and MCP) always sends the required `tags` field (an empty `add`, so existing tags are untouched) and sends `start`/`end` as integers. `start` and `end` must now be given together, as the spec requires; MCP `clickup_time_update` gains `end`.
- `acl update --revoke-user/--revoke-group` send `permission_level: null` (the spec's "remove access") instead of `0`, which is outside the 1/3/4/5 enum. MCP `clickup_acl_update` accepts `null` and still maps a legacy `0` to `null`; other values fail locally.
- `audit-log query` and MCP `clickup_audit_log_query` use the spec's values: `--applicability` is one of `auth-and-security`, `custom-fields`, `hierarchy-activity`, `user-activity`, `agent-settings-activity`, `other-activity` (validated locally), `--event-status` is lowercase (`success`, `failed`, …), `--event-type` is upper snake case (`USER_LOGIN`, …), and `--page-direction` is `before`/`after` (`PREVIOUS`/`NEXT` still accepted as aliases).
- `chat reply-send` and MCP `clickup_chat_reply_send` send the required `type` (default `message`; `--type post` available; other values fail locally).
- `comment create --list` sends `--assignee` and `notify_all`, and `--view` sends `notify_all`, instead of silently dropping them. `--assignee` with `--view` is now a usage error (view comments have no assignee). MCP `clickup_comment_create` always sends `notify_all` (default `false`).
- `view update` and MCP `clickup_view_update` fetch the view and send its full configuration with the changes applied, since `PUT /v2/view/{id}` replaces the whole view; previously only `{name}` (or `{name, type}`) was sent.

Lower-impact request differences from the spec (#161):
- User input in URLs is percent-encoded:
  - tag names in `tag update`/`delete` and `task add-tag`/`remove-tag` paths;
  - status, assignee, tag and id filters in `task list`/`task search` (and MCP `clickup_task_list`);
  - `group_ids` in MCP `clickup_group_list`;
  - `start_id` on comment pagination;
  - every v3 cursor (user-supplied and server `next_cursor`, for `doc list` and all `chat *` lists, in the CLI and MCP).

  A `&`, `#`, `+` or `/` no longer cuts off or reshapes the request.
- Numbers are sent as JSON numbers instead of strings:
  - `time create --start`/`--duration`;
  - `goal create`/`update --due-date` (now the same date forms as `task create --due-date`) and owner ids;
  - `goal add-kr --owner`;
  - `webhook create --space`/`--folder`/`--list`;
  - `user invite`/`update --custom-role-id`;
  - MCP key-result `steps_start`/`steps_end`/`steps_current` (integers, no longer `10.0`).
- Spec-required fields are always sent:
  - `space create` sends the full `features` object and `multiple_assignees` (CLI and MCP);
  - `tag create` defaults `tag_fg`/`tag_bg`;
  - `tag update` always sends `name`, `fg_color` and `bg_color`, reading missing colours from the existing tag;
  - `task update` sends both `assignees.add` and `assignees.rem`;
  - `goal create` sends `description`, `owners` and `color`;
  - `goal add-kr` sends `owners`, `task_ids`, `list_ids` and `unit`;
  - key-result update sends `note`;
  - `comment reply` sends `notify_all`;
  - MCP `clickup_group_create` sends `members`;
  - MCP `clickup_user_invite` sends `admin`.
- `time list --start-date`/`--end-date` are converted to Unix ms (a bare date means the start/end of that local day) instead of being passed through raw.
- Custom task ids (`CU-…`, `PROJ-42`) work in:
  - `time create`/`start`/`list --task`, and their MCP tools;
  - `task link`/`unlink`;
  - `task time-in-status`.

  `task link`/`unlink` and bulk `time-in-status` reject a mix of custom and regular ids.
- Values are validated locally (exit 1 or tool error) instead of being sent:
  - `task create`/`update` assignee ids (previously sent as `0`);
  - `chat message-send --type`;
  - chat channel visibility (normalised to `PUBLIC`/`PRIVATE`);
  - `doc create --visibility` and the `--parent-type`/`--parent-id` pair (now required together);
  - `doc edit-page --mode`;
  - MCP `clickup_view_create` scope;
  - MCP `clickup_doc_create` `parent`;
  - MCP `clickup_chat_dm` `user_ids` (now strings, as the spec says).
- `doc pages` no longer sends the non-spec `content`/`include_content` params. Without `--content` (or MCP `content: false`) it calls `/page_listing`, so MCP no longer returns full page bodies when content was not asked for.
- `view list`/`view create` no longer reject the global `--workspace` flag: their scope flags conflicted with `workspace` instead of `workspace_level`.
- `view create --type` and `goal add-kr --type` work as documented; the flags were really named `--view-type`/`--kr-type`, which remain as aliases.
- MCP `clickup_role_list` reads `custom_roles`, so it no longer always returns an empty list.

### Added
- `--resolved[=true|false]` on `comment update` and `checklist update-item`, so a comment or item can be un-resolved with `--resolved=false`; a bare `--resolved` still means true, wherever it appears.
- New CLI flags:
  - `comment reply --notify-all`;
  - `time add-tags --tag-fg/--tag-bg`;
  - `chat channel-create --topic`;
  - `chat channel-create`/`channel-update --description`;
  - `chat channel-create`/`channel-update --visibility`;
  - `goal add-kr --task-id/--list-id` (repeatable).
- New MCP arguments:
  - `tags` on `clickup_task_list`;
  - `multiple_assignees` on `clickup_space_create`;
  - `color` on `clickup_space_update`, `clickup_goal_create` and `clickup_goal_update`;
  - `add_owners`/`rem_owners` on `clickup_goal_update`;
  - `note` on `clickup_goal_update_kr`;
  - `parent` on `clickup_checklist_update_item`;
  - `custom_role_id` on `clickup_user_invite`/`clickup_user_update`/`clickup_guest_invite`/`clickup_guest_update`;
  - `notify_all` on `clickup_comment_reply`;
  - `tag_fg`/`tag_bg` on `clickup_time_add_tags`;
  - `topic` on `clickup_chat_channel_create`/`clickup_chat_channel_update`;
  - `visibility` on `clickup_chat_channel_update`.
- `task move` accepts `--status-map SOURCE_STATUS_ID:DESTINATION_STATUS_ID` (repeatable), `--move-custom-fields` and `--custom-field ID` (repeatable), sent as `status_mappings`, `move_custom_fields` and `custom_fields_to_move`. ClickUp requires a status mapping when the task's status does not exist in the destination list. MCP `clickup_task_move` gains the matching `status_mappings`, `move_custom_fields` and `custom_fields_to_move` arguments. A plain move still sends `{}`.
- The 13 ClickUp operations the CLI did not cover (#161), each as a CLI command and an MCP tool:
  - `auth oauth-token --client-id --client-secret --code` / `clickup_auth_oauth_token`: `POST /v2/oauth/token`, exchanging an OAuth code for an access token. It needs no configured API token and sends none; the secret can come from `@path`, `@-` or `CLICKUP_CLIENT_SECRET` and is never printed.
  - `folder move ID (--parent ID | --space ID) [--position N] [--type-map SRC:DST]...` / `clickup_folder_move`: `PUT /v2/folder/{id}/position`.
  - `task merge TARGET --source ID...` / `clickup_task_merge`: `POST /v2/task/{id}/merge` (explicit regular ids only; the endpoint has no custom-ID support).
  - Legacy task time tracking: `task time-list [ID]`, `task time-add [ID] --start MS --end MS [--time MS]`, `task time-update ID INTERVAL ...` and `task time-delete ID INTERVAL` / `clickup_task_time_list`, `_add`, `_update`, `_delete` (`GET`/`POST /v2/task/{id}/time`, `PUT`/`DELETE /v2/task/{id}/time/{interval}`). Custom task IDs are supported; update/delete never auto-detect the task from the branch.
  - `template list --type task|list|folder` and the `type` argument of `clickup_template_list`: `GET /v2/team/{id}/list_template` and `/folder_template`. The default stays task templates.
  - `chat channel-create-location (--space|--folder|--list) ID` / `clickup_chat_channel_create_location`: `POST /v3/workspaces/{id}/chat/channels/location`.
  - `attachment entity-list` and `attachment entity-upload FILE` (`--task ID` or `--custom-field ID`) / `clickup_attachment_entity_list` and `clickup_attachment_entity_upload`: the v3 `GET`/`POST /v3/workspaces/{id}/{entity_type}/{entity_id}/attachments` endpoints, cursor-paginated on list. Tasks use entity type `tasks`: ClickUp's spec lists `attachments`, but the live API answers 404 on it. `attachment list`/`upload` are unchanged.
  - `comment subtypes [--type post|ai|syncup|ai_via_brain]` / `clickup_comment_subtypes`: `GET /v3/workspaces/{id}/comments/types/{type}/subtypes`, the post subtype IDs used with `chat message-send --type post`.
- `--dry-run` global flag (or `CLICKUP_DRY_RUN=1`) for every command (#161): each write (POST/PUT/PATCH/DELETE, uploads) is printed as one JSON line `{method, url, body}` and not sent; the command's normal output is suppressed and a stderr note counts the planned writes. Reads still run, so lookups (tag, @mention member resolution, task types) resolve and multi-step commands print every step. Secret body fields and query parameters (`client_secret`, `password`, `access_token`, `refresh_token`, `token`, `api_key`, `secret` and `authorization`, matched case-insensitively at any nesting depth, plus the authorization `code` on `/v2/oauth/token`) are shown as `[REDACTED]`. Uploads describe the file name, size and any extra text fields (e.g. `filename`), never the bytes; headers (and the token) are never printed.
- `--read-only` global flag (or `CLICKUP_READ_ONLY=1`) (#161): every write is refused before it is sent, exit 1. Reads and the typed `audit-log query` POST still run; a raw `api POST` is refused even to the audit-log endpoint. `--dry-run` and `--read-only` cover ClickUp API requests only, not local file writes (`setup`, `agent-config inject`).
- `--output tsv` (#161): the table's columns tab-separated, untruncated, header unless `--no-header`, with `\t`, `\n`, `\r` and `\\` escaped inside values. The default output can now be set with `CLICKUP_OUTPUT` or `[defaults] output` in `.clickup.toml` / the global config (`--output` > env > project config > global config > `table`). An unknown value from `CLICKUP_OUTPUT` or a config file prints a one-line warning naming its source and falls back to `table`.
- `api METHOD PATH [--body JSON|@file|@-] [--query K=V]...` raw-request command (#161), through the same auth, timeout, GET-only retry, `--read-only` and `--dry-run`. `PATH` must start with `/v2/` or `/api/v3/`; absolute URLs and `.`/`..` segments (including percent-encoded forms such as `%2e%2E`) are rejected. `--body` must be a JSON object or array. Transport errors show the request path with secret query values redacted, never the raw URL.
- MCP (#161): `clickup_api` raw-request tool (group `api`). It can send any method, so it is classed destructive: the `read` and `safe` profiles hide it, and `--exclude-tools`/`--exclude-groups` only drop it when they name `clickup_api` or the `api` group; `mcp serve --dry-run` / `CLICKUP_MCP_DRY_RUN` makes write tools return the request plan instead of sending; `mcp serve --read-only` now also refuses writes at the HTTP client layer.
- The MCP server now exposes 156 tools.

### Changed
- `--output json` for the commands above now prints the unwrapped resource rather than ClickUp's envelope (#161): `chat channel-get`/`channel-create`/`channel-update`/`dm` and `task set-estimate --assignee`/`task replace-estimates` drop the `{data: …}` wrapper, `tag update` drops `{tag: …}` and adds `tag_fg`/`tag_bg`, and `webhook create`/`update` drop `{id, webhook: …}`; `webhook list`/`create`/`update` add a top-level `status` copied from `health.status`. Scripts that read the old wrapper keys need updating.
- An unknown `--output` value now exits 1 with an error naming the valid modes, instead of silently falling back to `table` (#161).
- `[defaults] output` in `.clickup.toml` / the global config is now honoured as the default output mode (#161).
- `CLICKUP_READ_ONLY=1` now also puts `mcp serve` in the read profile, so combining it with `--profile all`/`safe` is a startup error (#161).
- `task time-list` table/CSV output adds a `user_id` column, matching MCP `clickup_task_time_list` (#161).
- Request-body fixes from #161 that can break existing invocations: `time update --start`/`--end` take integer Unix ms and must be given together (one without the other is a usage error); `audit-log query --applicability` only accepts the spec values, so the previously documented `WORKSPACE`/`TEAMS`/`USERS` now fail locally; `comment create --view --assignee` is a usage error instead of silently dropping `--assignee`.
- Lower-impact #161 fixes that can break existing invocations:
  - `time create --start` now takes Unix ms only (non-numeric values fail locally).
  - `goal create --owner`, `goal update --add-owner/--rem-owner`, `goal add-kr --owner`, `webhook create --space/--folder/--list` and `user invite/update --custom-role-id` accept numeric ids only. The owner flags are now repeatable.
  - `webhook update` requires at least one `--event`.
  - `goal create --description` is optional and defaults to empty.
  - `tag create` without colours now sends white on `#7C68EE` instead of letting ClickUp choose.
  - `tag update` without both colours looks the tag up (exact name first, then case-insensitively) and uses its stored name in the request path; an unknown tag now fails locally instead of being sent.
  - `--resolved` on `comment update` / `checklist update-item` takes an explicit value only as `--resolved=false`; `--resolved false` (with a space) is now a usage error.
  - `time list --start-date`/`--end-date` reject values outside the `--due-date` forms (e.g. a 10-digit seconds timestamp), which were previously passed through.
  - `doc create` rejects `--parent-type` or `--parent-id` on its own.
  - `chat channel-update --topic` (and the new chat `--topic`/`--description` flags) accept `@path`/`@-`/`@@`, so a topic that starts with a literal `@` must be written as `@@`.
  - MCP `clickup_goal_create` requires `due_date`, MCP `clickup_goal_update_kr` requires `steps_current`, and MCP key-result step values reject fractions.
  - MCP `clickup_task_link`/`unlink` parse `links_to` like `task_id` (CU- stripped, custom ids supported, a custom/regular mix rejected).

## [0.19.0] - 2026-11-19

### Fixed
- `task remove-dep` and MCP `clickup_task_remove_dep` now send the dependency direction and task ID as encoded query parameters, as required by ClickUp's Delete Dependency endpoint, instead of an ignored JSON body that could report success without removing the relationship (#135). Custom task ID/workspace handling is preserved. The MCP tool now enforces its documented requirement for exactly one string-valued `depends_on` or `dependency_of`; invalid inputs fail before sending a request.
- Markdown comments (`--markdown` / MCP `markdown: true`) keep their line layout in ClickUp. A blank line between top-level blocks (paragraph, list, heading, code block, blockquote, rule) now emits one extra plain `"\n"` op, so ClickUp shows a visible blank line instead of running the blocks together; consecutive list items stay tight, blocks written back to back stay adjacent, and no leading or trailing blank line is added. A single newline (CommonMark soft break) outside a list now ends the line instead of becoming a space, matching how comment authors write (`**Heading:**\nbody` no longer collapses onto one line); inside a list item it is still a space so the bullet stays on the item's line.

### Added
- Subfolders (#130): `folder create --parent <FOLDER_ID>` sends `parent_folder_id` to create a folder inside another folder of the same space (the workspace must have subfolder support enabled), and `folder list --parent <FOLDER_ID>` filters the flat API list locally to direct children. List/get tables and `json-compact` gain a `parent_folder` column (`-` when absent). The MCP `clickup_folder_create` and `clickup_folder_list` tools accept the matching optional `parent_folder_id`, and MCP folder list/get results include `parent_folder`. `folder update` still only renames: ClickUp's Update Folder endpoint ignores `parent_folder_id`, so folders cannot be moved, and folder colour is not exposed because the public API documents no colour field.
- Display-name @mentions on `comment create`, `comment reply`, and `comment update` (CLI and the `clickup_comment_*` MCP tools), in plain and `--markdown` mode: `@Display Name` (exact ClickUp username, spaces OK), `<@user_id>`, and `@user_id` are resolved against `GET /v2/team` into ClickUp's `type: "tag"` op with a numeric user id, which notifies the member. This complements the v0.17.0 `[@Name](user:id)` markdown link, which still requires the caller to know the id and to opt into markdown; existing tag ops are never re-resolved. Names match longest username first; unmatched `@tokens` stay plain text; inline and fenced code are not rewritten; a plain `comment_text` body is promoted to a `comment` ops array only when a mention resolves, so requests without a resolving mention are byte-identical to before. On update the whole body is replaced, so every mention that should stay must be restated. `--assignee` still only assigns the comment thread. Resolution is token-safe (#125): text with unmatched Unicode is left as is, markdown angle-ID (`<@user_id>`) and escaped or entity-containing names resolve as whole tokens, and a display name shared by several members stays literal instead of picking one arbitrarily; use a numeric user id to disambiguate.
- `comment create`, `update`, and `reply` accept `--link-preview inline|card` to turn bare HTTP(S) URLs into ClickUp link mentions or bookmark cards, with or without `--markdown` (#132). The matching MCP tools accept `link_preview`.

### Changed
- `folder list --output json` now returns the full API folder objects (including nested `lists` and `parent_folder`) plus the derived `list_count`, instead of only `id`, `name`, `task_count` and `list_count`. Table and `json-compact` output keep their selected columns.
- Homebrew install docs add a formula-scoped `brew trust --formula nicholasbester/clickup-cli/clickup-cli` step before `brew install` (#148).

### Dependencies
- `dirs` 6 → 7.
- New direct dependency `linkify` 0.11, used to find bare URLs for `--link-preview`.
- Grouped minor/patch bumps: `clap` 4.6.7, `clap_complete` 4.6.11, `reqwest` 0.13.5, `toml` 1.1.6, `thiserror` 2.0.21, `comfy-table` 8.0.1, `serde_json` 1.0.154, `tokio` 1.54.1.
- `pulldown-cmark` 0.13.4 → 0.13.6, which resolves RUSTSEC-2026-0433 (not exploitable here: wikilinks are not enabled).
- TLS dependency patch updates (`rustls` 0.23.46, `rustls-webpki` 0.103.16, `webpki-root-certs` 1.0.10).

## [0.18.0] - 2026-09-15

### Dependencies
- Bumped transitive `rustls` 0.23.39 → 0.23.45 to clear RUSTSEC-2026-0285 ("TLS 1.3 handshake messages incorrectly accepted across encryption level boundaries"), newly flagged by the cargo-deny CI check. Pulls `aws-lc-rs` 1.16.3 → 1.18.1 and `rustls-webpki` 0.103.13 → 0.103.15 with it. A plain `cargo update -p rustls` only reaches 0.23.43, which is still affected; the lock is pinned to 0.23.45.

### Fixed
- `task create --due-date` and `list create --due-date` interpreted `YYYY-MM-DD` as midnight **UTC**. ClickUp snaps a date-only due date to 04:00 in the workspace timezone of whatever calendar day that instant falls on, so every user west of UTC got the previous day stored (#126). The date is now anchored at **local noon** on the requested day (the machine's timezone via chrono `Local`), which lands inside the intended day for any realistic machine/workspace offset and also sidesteps DST transitions where local midnight does not exist. `due_date` is now sent as a JSON integer rather than a numeric string.

### Added
- `--due-date` on `task update`, so an existing (or previously mis-stored) due date can be corrected from the CLI. The MCP `clickup_task_update` tool gains the matching `due_date` argument (it previously had none, unlike `clickup_task_create`), restoring CLI/MCP parity.
- `--due-date` (task create/update, list create) accepts more than `YYYY-MM-DD`: `YYYY-MM-DDTHH:MM[:SS]` (local wall-clock), the same with a `Z` or `±HH:MM` suffix (exact instant), or a bare Unix-millisecond integer of at least 12 digits (passed through). A shorter all-digit value is rejected rather than read as milliseconds, so a compact date like `20261231` cannot silently become a 1970 instant. Any form carrying a time-of-day also sets `due_date_time: true` so ClickUp keeps the exact instant. Invalid input fails locally (exit 1) with the accepted forms listed.

## [0.17.0] - 2026-08-28

### Added
- Comment formatting v2 (#120): the MCP `clickup_comment_reply` tool gains the `markdown` argument (parity with CLI `comment reply --markdown`); `comment update --markdown` (CLI) and a `markdown` argument on `clickup_comment_update` (MCP) — ClickUp's comment-formatting docs confirm the ops format applies to updates, un-parking the v1 out-of-scope item; and native @mentions in markdown mode: a CommonMark link with a `user:` scheme (`[@Nick](user:81618)`) becomes ClickUp's documented mention op `{"type": "tag", "user": {"id": ...}}`, which notifies the user — the link text is informational (ClickUp renders the member's real name), a non-numeric id degrades to a normal link, and styling around a mention is dropped (mention ops carry no attributes).

## [0.16.0] - 2026-08-20

### Dependencies
- Bumped transitive `h2` 0.4.13 → 0.4.16 to clear a new RUSTSEC advisory ("unbounded empty DATA frames") flagged by the cargo-deny CI check.

### Added
- `--subtasks` on `task list` and `task search`, and `--include-closed` on `task search` (both map to ClickUp's query params; `task list` already had `--include-closed`). The MCP `clickup_task_list` tool gains a matching `subtasks` argument (`clickup_task_search` already supported both).
- `--markdown` on `comment create` and `comment reply`, plus a `markdown` argument on the MCP `clickup_comment_create` tool: the text is parsed as CommonMark and submitted via ClickUp's documented rich-comment ops format (https://developer.clickup.com/docs/comment-formatting) — bold, italic, inline code, links, bullet/ordered/checked lists (with nesting via indent), and fenced code blocks render natively. Constructs the format cannot express degrade gracefully: headings render as bold lines, blockquotes as indentation, strikethrough/tables/raw HTML pass through as plain text. Only documented API surface is used; without the flag, requests are byte-identical to before. Implemented clean-room from ClickUp's docs (new dependency: pulldown-cmark). The MCP `clickup_comment_reply` tool does not yet have the flag (CLI `comment reply --markdown` does).

### Fixed
- `task search` now actually paginates: `--all` was silently ignored (a single request, client-side truncation — at most one page returned); it now walks pages via the shared walker alongside the already-working `--page`/`--limit`. `task list`'s hand-rolled pagination loop also moves onto the shared walker, which fixes three defects at once: the documented 100-page hard cap was missing, `--all --limit N` could return more than N items when the walk ended naturally (the limit was only enforced mid-walk, never on the final page), and `--all --page N` sent duplicate `page` params instead of starting the walk at page N.

## [0.15.5] - 2026-08-14

### Fixed
- `task move`, `task set-estimate --assignee`, `task replace-estimates`, and `list add-task`/`remove-task` — plus their MCP twins (`clickup_task_move`, `clickup_task_replace_estimates`, `clickup_list_add_task`/`remove_task`) — now strip explicit `CU-` prefixes from task IDs like other task-scoped commands (`task link`/`unlink` keep passing IDs verbatim, as before) (#104). The MCP `clickup_task_set_estimate` tool's `user_id` branch (the same undocumented v3 endpoint) gets the identical guard. Custom-format IDs (`PROJ-42`) on these operations now fail locally with an actionable message ("requires the regular task id — find it with: task get PROJ-42") instead of being sent raw: their endpoints (the v3 `home_list`/`time_estimates_by_user` routes and v2 Add/Remove Task To List) document no `custom_task_ids` support, so the previous behavior was a confusing upstream error.

## [0.15.4] - 2026-08-14

### Fixed
- CLI usage errors (unknown subcommand, unknown flag, missing required argument) now exit with code 1 — the documented "client error / bad input" code — instead of clap's default 2, which this CLI's exit-code contract reserves for auth/permission errors (401/403) (#109). Agents and scripts branching on exit codes previously misclassified every typo as an auth failure. `--help` and `--version` still print to stdout and exit 0, rendered by clap exactly as before; a bare `clickup-cli` with no subcommand shows help on stderr and exits 1 (previously 2). **Behavior change:** anything that specifically matched exit code 2 to detect malformed invocations must switch to 1.
- The repo Dockerfile had been broken since the binary rename in #41: it copied a binary named `clickup` that no longer exists (the crate ships `clickup-cli`/`clkup`), and its `rust:1.87-slim` build stage fell below the crate's MSRV once that was bumped to 1.88. This also broke Glama's hosted MCP-server build, whose inferred build spec mirrored the same wrong binary name. The build stage now major-pins `rust:1-slim-trixie` (tracks stable, stays above future MSRV bumps) with the runtime on the matching `debian:trixie-slim` (mismatched Debian suites between stages fail at runtime on glibc), builds `--bin clickup-cli`, and installs it under the image's historical command name `clickup`. Verified by building the image and driving the containerized MCP server over stdio.

## [0.15.3] - 2026-08-14

### Fixed
- MCP: `clickup_member_list` now routes `task_id` through the same `resolve_task` handling as every other task-scoped MCP tool (#101). Previously it passed the ID raw into `/v2/task/{id}/member`, so custom-format IDs (`PROJ-42`) drew ClickUp's misleading 401 "Team not authorized" and explicit `CU-` prefixes were not stripped. `clickup_guest_share_task`/`unshare_task` keep taking raw IDs, matching their CLI twins.
- Release pipeline: the npm publish step failed on every tag since npm 12 raised its engine floor to Node ≥ 22 while the release job pinned Node 20 (#105). As a result, **versions 0.15.0–0.15.2 never reached npm, Homebrew, or AUR** — those channels jump from 0.14.0 directly to this release. crates.io and the GitHub release binaries were published normally for all versions. The release job now runs Node 24.

## [0.15.2] - 2026-08-14

### Fixed
- Custom-format task IDs (`PROJ-42`) now work on every task-scoped `/v2/task/{id}/...` command, not just `task get/update/delete` and `doc embed-image` (#98). `field set`/`unset`, `comment list`/`create`, `checklist create`, `member list`, `attachment upload`/`list`, `task add-tag`/`remove-tag`/`add-dep`/`remove-dep`, and the auto-detected single-ID path of `task time-in-status` previously dropped the `custom_task_ids=true&team_id=<ws>` query pair, so a custom ID drew ClickUp's misleading 401 "Team not authorized". The pair is now appended by a shared helper (`custom_task_query`), which the existing hand-rolled copies in `task.rs`/`doc.rs` also use; regular task IDs produce byte-identical requests. When a custom ID is used with no workspace configured, the CLI fails locally with the setup hint instead of sending a request ClickUp will reject. Not covered: `time list/create/start --task` (task IDs go to team-scoped endpoints via a different mechanism) and explicit IDs passed to `task time-in-status`/`task link`/`task unlink`/`guest share-task`/`guest unshare-task` (passed through verbatim, as before). One inherent API semantic worth knowing: ClickUp applies `custom_task_ids=true` to every ID in the request, so e.g. `task add-dep PROJ-42 --depends-on <plain_id>` asks ClickUp to interpret the body ID as custom too — mixing ID styles in one call may not resolve (previously the same call was a guaranteed 401, so this is strictly no worse).

## [0.15.1] - 2026-08-13

### Fixed
- `field set` / `field unset` invoked with the two positionals in the natural API order (`<task_id> <field_uuid>` instead of the CLI's `<FIELD_ID> [TASK_ID]`) silently built the request URL with the IDs reversed, which ClickUp answers with a misleading 401 "Team not authorized" (#96). Field IDs are always UUIDs and task IDs never are, so the swap is unambiguous: the CLI now detects it, reinterprets the arguments, and prints a `note: arguments looked swapped …` breadcrumb to stderr. The documented order and the git-branch auto-detect path are unchanged; when both arguments are UUIDs the input is used exactly as given.

## [0.15.0] - 2026-08-05

### Added
- MCP task tools now include the task's `custom_id` in their compact responses (#82). Applies to `clickup_task_get`, `clickup_task_search`, `clickup_task_list`, `clickup_task_create`, `clickup_task_update`, and `clickup_view_tasks`. The field is only present when the task actually has a custom ID, so workspaces that don't use custom task IDs see byte-identical output (and pay no extra tokens). The ClickUp API already returns `custom_id` on task objects — no request changes; the `custom_task_ids=true` query parameter remains input-side only (addressing a task *by* its custom ID), which the MCP server already supported.

### Fixed
- `time create --start` and `time update --start` panicked during argument parsing (clap downcast panic, exit 101), making it impossible to log a time entry for a past interval (#91). The global pagination flag `--start` (Unix-ms boundary, typed `i64`) collided with the `time` subcommands' own `--start` (typed `String`); clap stored the value under one definition and read it back as the other. The pagination pair `--start` + `--start-id` is no longer global — it is now declared directly on the two commands that use it, `comment list` and `comment replies` (usage there is unchanged, and the pair is now validated as requiring each other). Behavior change: commands that don't define `--start` (e.g. `time list`, which uses `--start-date`) now reject the flag with a clap error instead of silently accepting a no-op global.

## [0.14.0] - 2026-06-24

### Added
- `@file` value support for every free-form text flag (#70): `task create`/`update` `--description`, `comment create`/`update`/`reply` `--text`, `doc add-page`/`edit-page` `--content`, `list create`/`update` `--content`, `chat message-send`/`message-update`/`reply-send` `--text`, `goal update --description`, and `time create`/`update`/`start` `--description`. A value of `@path` reads the argument from a file, `@-` reads from stdin, and `@@text` escapes a literal leading `@` (so `@@everyone` is sent verbatim). Resolution is wired uniformly as a clap `value_parser`, so coverage is consistent across flags rather than per-command. This works around shells — notably Windows PowerShell — that split an unquoted multiline value into separate argv tokens at the process boundary, which previously caused `error: unexpected argument '<word>' found`. A single trailing newline is trimmed from file/stdin content; interior newlines are preserved. MCP tools are unaffected (they receive structured JSON, not shell args).
- `--markdown` flag on `task get` and an `include_markdown_description` parameter on the `clickup_task_get` MCP tool (#65). The flattened `description`/`text_content` fields reduce a markdown link to its label text, dropping the URL. With the flag set, the CLI passes `include_markdown_description=true` to ClickUp's Get Task endpoint and surfaces the raw `markdown_description` (e.g. `[Desktop](https://www.figma.com/design/…)`), so agents and scripts can recover inline link URLs without bypassing the CLI. The field is appended to the displayed columns for table/csv/json-compact output — even alongside an explicit `--fields` list — and is present verbatim in `--output json`; the MCP tool adds `markdown_description` to its compact response.
- `parent` parameter on the `clickup_task_create` and `clickup_task_update` MCP tools, and a matching `--parent` flag on the `task update` CLI command (#72). `task create` already accepted `--parent`; the gap was that the MCP surface and `task update` could not set it. You can now create a task directly as a subtask (`parent` on create) and re-parent an existing task — converting a top-level task into a subtask, or moving a subtask between parents — from both the CLI and MCP. (ClickUp has no way to detach a subtask back to top-level via this field.)
- `doc embed-image` CLI command and `clickup_doc_embed_image` MCP tool (144 tools): upload a local image and embed it inline in a ClickUp doc page. The ClickUp API has no doc-level upload endpoint (the v3 attachment endpoint rejects `docs`/`pages` entity types), so the image is stored as an attachment on a host task (`--via-task`, auto-detected from the git branch like other task-scoped commands), and the returned public CDN URL is appended/prepended to the page as `![alt](url)` markdown, which ClickUp converts into a native inline image block.

### Changed
- **Behavior change (#70):** a value passed to any free-form text flag (`--description`/`--text`/`--content`) that **begins with a literal `@`** is now interpreted as a file reference. To send text that genuinely starts with `@` (e.g. an `@mention` like `@everyone`), escape it as `@@everyone`. Previously such values were sent verbatim. If the referenced file does not exist the command fails with a message that names the `@@` escape form, so the case is self-correcting.

### Fixed
- npm install was broken on every platform (#74). The package's `bin` entries (`bin/clickup-cli`, `bin/clkup`) were placeholder shell stubs, and the `postinstall` downloader either mistook the stub for an already-installed binary and skipped the download (so the CLI permanently printed `Run: npm rebuild clickup-cli`), or — on Windows — could never wire up the downloaded `clickup-cli.exe` at all, because npm's static `bin` map points at an extension-less path that Windows can't execute. The `bin` entries are now small Node launchers (`bin/clickup-cli`, `bin/clkup` → `bin/launch.js`) that npm bin-links uniformly on every platform (a `node <launcher>` shim on Windows, a symlink on Unix); `postinstall` downloads the platform binary into `bin/vendor/` and the launcher re-execs it, forwarding args, stdio, and exit code. This fixes installation on **macOS, Linux, and Windows**. The native binaries are excluded from the published package (`.npmignore`) and fetched at install time; the GitHub release archives are unchanged, so Homebrew/AUR/direct-download installs are unaffected.

### Dependencies
- Bumped `reqwest` 0.13.3 → 0.13.4, `serde_json` → 1.0.150, `chrono` → 0.4.45, and `regex` → 1.12.4 (minor/patch, #73), and CI `actions/checkout` 6 → 7 (#76) and `codecov/codecov-action` 6 → 7 (#68).

## [0.13.0] - 2026-05-22

### Changed
- `.clickup.toml` resolution now walks up from the current directory to filesystem root and uses the nearest config file, mirroring how git locates `.git` (#64). Previously the CLI only checked the current directory, so running from any subdirectory of a project silently fell back to the global `~/.config/clickup-cli/config.toml`, which commonly surfaced as a `401 Team not authorized` when the global token belonged to a different workspace. `setup` and `agent-config init` still write to the current directory — only the read path changed.

## [0.12.1] - 2026-05-20

### Fixed
- npm publish pipeline migrated to OIDC-based Trusted Publishing (#63). v0.12.0's npm/Homebrew/AUR/GitHub Packages publish chain failed because npm rotated all granular access tokens with write access that bypassed 2FA following the "Mini Shai-Hulud" supply-chain attacks — the `NPM_TOKEN` repo secret was invalidated mid-release. v0.12.1 has the same code as v0.12.0 but re-publishes via the new TP flow so all distribution surfaces reach 0.12.x. No `NPM_TOKEN` secret is involved any more; the workflow exchanges GitHub's per-run OIDC token for a short-lived publish credential at publish time.

## [0.12.0] - 2026-05-20

### Added
- MCP pagination support across the 15 tools whose underlying ClickUp endpoint is paginated (#14, #48, #49, #51). Page-based (v2): `clickup_task_list`, `clickup_task_search`, `clickup_view_tasks`, `clickup_template_list` accept optional `page` / `limit` / `all`. Cursor-based (v3): `clickup_doc_list`, `clickup_chat_channel_list`, `clickup_chat_message_list`, `clickup_chat_reply_list`, `clickup_chat_channel_followers`, `clickup_chat_channel_members`, `clickup_chat_reaction_list`, `clickup_chat_tagged_users` accept optional `cursor` / `limit` / `all`. Start-id-based (v2 comments): `clickup_comment_list`, `clickup_comment_replies` accept optional `start` / `start_id` / `limit` / `all`. Body-based (v3 audit log): `clickup_audit_log_query` accepts the existing `page_rows` / `page_timestamp` / `page_direction` plus new `limit` / `all`. The contract is **opt-in and non-breaking**: when no pagination arg is passed, the response is unchanged — a bare compact array, same shape existing MCP clients see today. When ANY pagination arg is passed, the response becomes `{"items": [...], "pagination": {style, page|next_cursor|next_start+next_start_id|next_page_timestamp, has_more, returned, last_page, all}}`. With `all=true` the helper walks pages until the natural termination signal (ClickUp's `last_page=true` for page-based, `next_cursor=null` for cursor-based, page shorter than 25 items for start-id-based, empty response for body-based) or `limit` is reached (hard-capped at 100 pages to prevent runaway loops). Introduces `crate::mcp::pagination` with `PageArgs`, `CursorArgs`, `StartIdArgs`, `BodyPaginationArgs`, `page_dispatch`, `cursor_dispatch`, `start_id_dispatch`, and `body_pagination_dispatch` helpers backed by wiremock-driven tests.

### Changed
- `clickup_chat_channel_followers`, `clickup_chat_channel_members`, `clickup_chat_reaction_list`, `clickup_chat_tagged_users` MCP tools now return **compact** response objects (matching every other chat list tool). Previously these four returned the raw API response object verbatim with all per-item fields (initials, profilePicture, color, etc.); now they return only the documented compact field set per item: members/followers/tagged_users → `id, name, username, email`; reactions → `reaction, user, date`. Callers that depended on `initials`, `profilePicture`, or `color` will see those fields absent. The shape narrowing is unconditional — applies whether or not pagination args are passed.

### Fixed
- CLI commands that call paginated ClickUp endpoints now honour the global `--all` / `--page` / `--limit` flags consistently (#50). Previously only `task list` and `task search` actually paginated; every other paginated list command silently returned just the first page or applied `--limit` as a client-side cap on the first page only — misleading users into thinking they had all results. 13 CLI commands fixed: `view tasks`, `template list` (page-based v2); `doc list`, `chat channel-list`, `chat channel-followers`, `chat channel-members`, `chat message-list`, `chat reaction-list`, `chat reply-list`, `chat tagged-users` (cursor-based v3); `comment list`, `comment replies` (start-id-based v2); `audit-log query` (body-based v3). New global flags `--cursor` (cursor pagination continuation), `--start` + `--start-id` (start-id pagination continuation pair) accompany the existing `--page`. The CLI now uses a shared `crate::commands::pagination` module that mirrors the MCP-side helpers from #14/#48/#49/#51; the shared module handles loop termination, MAX_PAGES guard (100), and the cli-flag → walker plumbing. `--limit` is now correctly enforced AFTER walking (so `--all --limit 500` returns up to 500 items across N pages, not "first page truncated to 500"). Breaking change for two subcommands: `clickup-cli view tasks` and `clickup-cli template list` no longer accept their command-local `--page` arg (the global one supersedes); callers passing `--page 0` continue to work unchanged.

## [0.11.0] - 2026-05-19

### Changed
- **BREAKING — binary rename (#39):** the shipped binary is no longer named `clickup`. The previous name collided with the official ClickUp desktop app on Linux, which installs a `clickup` binary on `PATH`. From 0.11.0 onwards two binaries ship from the same code:
  - **`clickup-cli`** — the canonical name. Matches the crate name (`cargo install clickup-cli`) and the AUR package (`clickup-cli-bin`). All documentation and help text reference this name.
  - **`clkup`** — a short alias for daily ergonomics (5 chars, no hyphen, no collision with the desktop app). Identical behaviour to `clickup-cli`.
  - The previous `clickup` binary is **removed**, not aliased. Existing users must migrate.

  Migration:
  - **MCP configs** (Claude Desktop, Cursor, Codex, etc.): replace `"command": "clickup"` with `"command": "clickup-cli"` (or `"clkup"`) in `claude_desktop_config.json` / `.mcp.json` / equivalent.
  - **Shell aliases & scripts**: replace `clickup ` invocations with `clickup-cli ` (or `clkup `). A one-shot rewrite: `sed -i 's/\bclickup /clickup-cli /g' your-script.sh` (review the diff — don't blindly replace if you reference the ClickUp brand name in prose).
  - **Shell completions**: regenerate via `clickup-cli completions <shell> > /path/to/completion`. Old completion files keyed off the `clickup` binary name still source-load but won't fire on the new binaries until regenerated.
  - **Injected agent-config blocks** (`clickup agent-config inject`): re-run `clickup-cli agent-config inject` to refresh the CLI reference baked into your CLAUDE.md / .cursorrules / equivalent. The injection markers (`<!-- clickup-cli:begin -->` / `<!-- clickup-cli:end -->`) are unchanged, so the re-inject is a clean in-place update.

  Why a hard break: keeping `clickup` alongside `clickup-cli` would defeat the rename — the collision with the desktop app would persist. Pre-1.0 semver allows the break.
- **BREAKING:** `audit-log query` (CLI and `clickup_audit_log_query` MCP tool) request body reshaped to match ClickUp's v3 OpenAPI spec. Previous implementation invented `{type, user_id, date_filter:{start_date,end_date}}`, none of which the endpoint recognises. Correct shape is `{applicability, filter?:{...}, pagination?:{...}}` where the inner filter fields are `eventType`, `eventStatus`, `userId` (array), `userEmail` (array), `startTime`, `endTime`. CLI flags renamed: `--type` is gone, replaced by `--applicability` (required) plus optional `--event-type`. `--user-id` is now repeatable. New flags: `--event-status`, `--user-email`, `--start-time`, `--end-time`, `--page-rows`, `--page-timestamp`, `--page-direction`. No working caller exists because the previous body shape produced no useful response.
- **BREAKING:** `acl update` (CLI and `clickup_acl_update` MCP tool) body reshaped to match the v3 spec. Previous implementation invented `{access_type, grant, revoke}` arrays; the endpoint accepts `{private?:bool, entries?:[{kind, id, permission_level?}]}`. CLI flags now: `--private true|false`, `--grant-user USER_ID[:LEVEL]` (repeatable), `--grant-group GROUP_ID[:LEVEL]` (repeatable), `--revoke-user USER_ID` (repeatable), `--revoke-group GROUP_ID` (repeatable). Permission level accepts `read|comment|edit|create` (mapped to spec's `1|3|4|5` integers). `--body` raw JSON escape hatch retained. MCP gains an `entries` array parameter (objects of `{kind, id, permission_level?}` with kind enum `user|group`) so MCP callers can grant/revoke access — previously only `private` was exposed on the MCP side. Same justification as audit-log.

### Fixed
- `chat channel-list`, `chat message-list`, and `chat reply-list` CLI commands now read the v3 `data` envelope first and fall back to the older `channels`/`messages`/`replies` keys for compatibility (#39). Before this fix the commands consistently returned empty results because the v3 endpoints return their list under `data` — the matching MCP tools were already fixed in 0.10.0 but the CLI parity was missed.

## [0.10.0] - 2026-05-18

### Changed
- **BREAKING:** `task replace-estimates` (CLI and `clickup_task_replace_estimates` MCP tool) reworked to match ClickUp's spec and remove a data-loss footgun. The old shape `{time_estimates: [{user_id, time_estimate}]}` was wrong on three fronts: the body should be a bare array (no wrapper), the field names are `assignee` and `time` (not `user_id` / `time_estimate`), and accepting only one assignee meant the "replace" operation silently erased every other user's estimate. CLI: `--assignee` / `--time` removed, replaced by repeatable `--estimate ASSIGNEE:MS` (ASSIGNEE accepts a numeric user id or the literal `unassigned`); new `--body` raw JSON escape hatch. MCP: `user_id` / `time_estimate` scalars replaced by an `estimates` array of `{assignee, time}` objects.
- **BREAKING:** `time rename-tag` (CLI and `clickup_time_rename_tag` MCP tool) now sends the required `tag_bg` and `tag_fg` hex-colour fields per ClickUp's spec. The endpoint marks them required even when the caller only wants to rename; previously omitting them likely 400'd or silently failed. CLI gains required `--tag-bg` and `--tag-fg` flags; MCP gains required `tag_bg` and `tag_fg` schema parameters. Callers who want to keep the existing colours should pass the current hex values.
- CLI help and MCP tool descriptions corrected after an audit against ClickUp's official OpenAPI spec. No behaviour change; documentation only.
  - `comment create`, `comment update`, `comment reply` (and the corresponding `clickup_comment_*` MCP tools) no longer claim markdown support. ClickUp's v2 comment API only accepts plain `comment_text` and renders neither markdown nor rich text; markdown syntax is stored verbatim. @mentions are still rendered.
  - `clickup_doc_create` MCP `parent.type` cheat sheet corrected: the enum is 4=space, 5=folder, 6=list, 7=everything, 12=workspace. The previous text said 7=task, which is wrong.
  - `clickup_webhook_delete` MCP description: the alternative-to-delete suggestion now points at `status='inactive'`. The previous text said `'suspended'`, which is not a value the API accepts.
  - `clickup_audit_log_query` MCP `type` parameter description: corrected example enum values to ClickUp's actual categories (AUTH, HIERARCHY, USER, CUSTOM_FIELDS, AGENT, OTHER). The previous text invented `task_created`, `user_added`, `permission_changed`.
  - `clickup_chat_channel_update` MCP `description` field no longer claims markdown support; ClickUp's chat-channel description field is plain text.

### Fixed
- MCP task-scoped tools now auto-detect custom task IDs (e.g. `PROJ-42`) and inject the required `?custom_task_ids=true&team_id=<ws>` query string. Affects `clickup_task_get`, `clickup_task_update`, `clickup_task_delete`, `clickup_task_add_tag`, `clickup_task_remove_tag`, `clickup_task_add_dep`, `clickup_task_remove_dep`, `clickup_task_link`, `clickup_task_unlink`, `clickup_field_set`, `clickup_field_unset`, `clickup_task_time_in_status`, `clickup_attachment_list`, `clickup_attachment_upload`, `clickup_comment_list`, `clickup_comment_create`, `clickup_checklist_create`. Previously the CLI commands handled custom IDs but the MCP equivalents always treated the value as an internal ClickUp ID and 404'd for custom-format IDs. The `CU-` prefix is also now transparently stripped on the MCP side, matching CLI behaviour. Schema parameter names are unchanged; detection is automatic based on ID format.
- Chat v3 fixes after auditing against ClickUp's OpenAPI spec:
  - `clickup_chat_message_send` MCP tool now sends the required `type` field (default `"message"`, configurable via a new optional `type` schema arg). ClickUp's v3 endpoint rejects message-send requests that omit `type`. The CLI was already sending it.
  - `clickup_chat_dm` MCP tool reworked: previously sent `{user_id, content}`, which is not in the spec at all. The endpoint creates a DM channel (no message body) and takes `user_ids: [...]` per spec. New schema takes a `user_ids` array and returns the channel object; callers should follow with `clickup_chat_message_send` to post a message. CLI was already correct.
  - `clickup_chat_message_list`, `clickup_chat_channel_list`, and `clickup_chat_reply_list` MCP tools now read the v3 `data` envelope first and fall back to the older `messages`/`channels`/`replies` keys for compatibility. Before this fix the MCP tools consistently returned empty arrays because the v3 endpoints return their list under `data`.
  - `chat reaction-remove` CLI and `clickup_chat_reaction_remove` MCP tool now percent-encode the emoji segment in the request path. Sending a raw multi-byte emoji like `👍` previously produced a malformed URL.
- `goal create` (CLI and `clickup_goal_create` MCP tool) now sends the required `multiple_owners` boolean field that ClickUp's spec requires on goal create. CLI sends false (only single `--owner` is supported via the flag). MCP derives the value from the size of the `owner_ids` array. Without this fix the goal-create endpoint rejected requests with `multiple_owners is required`.
- `group create` CLI wire-level: body field is `members` (ClickUp's spec), the CLI was sending `member_ids`. Values must be integers, the CLI was sending strings. Parses `--member` values into integers and now bails clearly when a value is not numeric.
- `group list` CLI: ClickUp's `GET /v2/group` endpoint requires `team_id` as a query parameter. The CLI omitted it and the request 400'd. Now passes the resolved workspace id automatically.
- `group update` CLI: add/remove member arrays in the body are integers per spec, not strings. Now parsed and validated; non-numeric IDs produce a clear error before the request goes out.
- `clickup_doc_edit_page` MCP tool now supports the `mode` parameter (`replace` / `append` / `prepend`) and forwards it to ClickUp as `content_edit_mode`. The CLI's `doc edit-page --mode` flag was already wired; the MCP equivalent silently dropped any mode value and always replaced. Invalid values now error out before the request.
- `view create` (CLI and `clickup_view_create` MCP tool) now sends the seven required complex body fields (`grouping`, `divide`, `sorting`, `filters`, `columns`, `team_sidebar`, `settings`) populated with ClickUp's documented neutral defaults. The previous body sent only `{name, type}` which ClickUp's spec rejects (all seven are required). The resulting view can be customised in the ClickUp UI afterwards.
- `task create --description` and `task update --description` (and the `clickup_task_create` / `clickup_task_update` MCP tools) now render markdown in the ClickUp UI (#22). The CLI was sending the plain-text `description` API field, which doesn't interpret markdown; switched to `markdown_content`, ClickUp's documented markdown-rendering field. Plain-text descriptions still display identically. User-facing flag and MCP schema parameter name (`description`) are unchanged.
- `list create --content` and `list update --content` (and the `clickup_list_create` / `clickup_list_update` MCP tools) now render markdown in the ClickUp UI. Same root cause as the task-description bug above: the CLI was sending the plain-text `content` field, but ClickUp's docs explicitly say to use `markdown_content` to format a list description. CLI flag and MCP arg name (`content`) are unchanged.
- `clickup_chat_reaction_add` MCP tool and `chat reaction-add` CLI: the request body field was `emoji`, ClickUp's OpenAPI spec names it `reaction`. The CLI/MCP input arg name remains `emoji`, only the wire field changed. Without this fix the endpoint returned `Reaction required`.
- `clickup_tag_update` MCP tool sent `tag_fg` / `tag_bg` on the tag-update endpoint. ClickUp's update endpoint uses `fg_color` / `bg_color` (an inconsistency with the create endpoint, which still uses `tag_fg` / `tag_bg`). The CLI was already correct; the MCP tool now matches. Caller-facing arg names unchanged.
- `task time-in-status` bulk mode comma-joined every task ID into a single `task_ids=` query parameter, which ClickUp treats as one unknown ID. Switched to repeated `task_ids=A&task_ids=B&...` query params per the OpenAPI spec.
- `doc create --parent-type` sent the type as a string (`"SPACE"` etc.). ClickUp's spec requires an integer enum (4=space, 5=folder, 6=list, 7=everything, 12=workspace). CLI now accepts the string names case-insensitively (plus the raw integers) and translates to the integer enum. Help text expanded to list the new values (EVERYTHING, WORKSPACE).
- `doc list --creator` sent `creator_id=` as the query param, ClickUp's docs name it `creator`. Filter was silently ignored before; now applies as documented.

## [0.9.1] - 2026-04-23

### Fixed
- `msrv` CI job had been failing on every push since it was introduced (`5f21db6`) because `Cargo.lock` is format v4 (default for cargo 1.78+) but the declared MSRV was `1.75`. Bumped `rust-version` to `1.88` — the actual minimum enforced by transitive dependencies today (`toml_writer` needs edition 2024 → 1.85; `icu_*@2.2.0` → 1.86; `comfy-table 7.2.2` uses let-chains → 1.88). No runtime behaviour change.
- AUR publish workflow had never fired for any release. Root cause: our releases are created by `softprops/action-gh-release@v2` using `GITHUB_TOKEN`, and GitHub deliberately does not fire downstream workflow triggers for release events produced by `GITHUB_TOKEN` (anti-loop safeguard). Switched the AUR workflow's trigger from `release: [released]` to `workflow_run` after "Build and Release" completes successfully. Also added `workflow_dispatch` with a `tag` input so past releases can be rerun manually.
- Bumped `KSXGitHub/github-actions-deploy-aur` from `v4.1.1` → `v4.1.3`. v4.1.1 is broken upstream (`runuser` rewrites `-c` as `--command`, which bash rejects); fixed in v4.1.2, hardened in v4.1.3.

## [0.9.0] - 2026-04-23

### Added
- Task ID auto-detection from git branch names (#8). Task-scoped CLI commands (`task get`, `task update`, `task add-dep`, `comment create`, `attachment upload`, `checklist create`, `field set`, `member list`, `time list/create/start`, and more) now resolve the task ID from the current git branch when no explicit ID is given. Matches ClickUp default IDs like `CU-abc123` and custom `PREFIX-NUMBER` IDs; standard workflow prefixes (`feat/`, `fix/`, `hotfix/`, `bugfix/`, `release/`, `chore/`, `docs/`, `refactor/`, `test/`, `ci/`, `perf/`, `build/`, `style/`) are stripped before matching. Explicit CLI args always win; destructive or ambiguous commands (`task delete`, `task link`, `task unlink`, `guest share-task`, `guest unshare-task`) never auto-detect. Resolution chain: explicit arg → `CLICKUP_TASK_ID` env → git branch. A one-line breadcrumb `"resolved task X from branch Y"` is printed to stderr on table output; suppressed by `-q` or `--output json`.
- Explicit `CU-` prefix on task IDs is now transparently stripped (`clickup task get CU-abc123` → `GET /v2/task/abc123`).
- Custom-format explicit IDs (`PROJ-42`) auto-inject `custom_task_ids=true&team_id=<ws>` on all task-scoped commands, not just `task get --custom-task-id`.
- New config section `[git] enabled = true / verbose = true` in `~/.config/clickup-cli/config.toml` and `.clickup.toml`. Turn detection off entirely with `[git] enabled = false` or per-invocation with `CLICKUP_GIT_DETECT=0`.
- `CLICKUP_TASK_ID` environment variable as an alternative source (overrides branch, overridden by explicit CLI arg).
- `CLICKUP_API_URL` environment variable to point the CLI at a mock server (integration-test infrastructure; not for end users).
- MCP server is explicitly **out of scope** for branch-detect because the host editor pins the MCP server's `cwd` at spawn time — branch-detect from MCP would reliably resolve the wrong branch.

### Fixed
- `clickup attachment list` and the `clickup_attachment_list` MCP tool returned HTTP 400 for every task (#9). The CLI was calling `GET /v3/workspaces/{ws}/task/{id}/attachments`, which does not exist on ClickUp's side. Fixed to call `GET /v2/task/{id}` and extract the inline `attachments` array — per ClickUp's API docs, there is no dedicated list-attachments endpoint; attachments come back with the task itself.

### Changed
- `task add-tag` and `task remove-tag` now accept either `<task_id> <tag_name>` (two positionals, explicit) or `<tag_name>` alone (one positional, task auto-detected from branch). Fully backward compatible with the existing two-arg form.
- The `[ID]` positional on `task get`, `task update`, `task add-dep`, `task remove-dep`, `task move`, `task set-estimate`, `task replace-estimates`, and `task delete` is now optional in `--help` output. Non-branch-detect behaviour of `task delete` is unchanged — it still refuses without an explicit ID.

## [0.8.2] - 2026-04-23

### Added
- Statically-linked Linux musl release binary (`clickup-linux-x86_64-musl.tar.gz`) for Alpine, distroless, and minimal-container use cases (#3). Runs on any Linux distro; no libc or TLS runtime dependencies.
- Alpine install section in `docs/install.md` with a Dockerfile snippet, and a Linux Homebrew entry pointing at the existing tap.
- Changelog now mirrored at https://clickup-cli.com/changelog/ via an auto-sync workflow that rebuilds `docs/changelog.md` on every push that touches `CHANGELOG.md`.

## [0.8.1] - 2026-04-23

### Fixed
- Release workflow: run `cargo publish` on a clean tree before downloading build artifacts, and drop `--allow-dirty`. The v0.8.0 release hit crates.io's 10 MB upload cap because the prior order packaged the downloaded platform binaries into the crate tarball. As a result, v0.8.0 made it to the GitHub Release page but never reached crates.io, npm, GitHub Packages, or Homebrew — v0.8.1 is the first fully-published build of the MCP tool filtering feature.

## [0.8.0] - 2026-04-23

### Added
- `clickup mcp serve` now accepts filtering flags so the MCP server can expose a subset of its 143 tools at startup:
  - `--profile <all|read|safe>` (default `all`): `read` exposes only read-class tools; `safe` excludes destructive tools.
  - `--read-only` shortcut for `--profile read`.
  - `--groups` / `--exclude-groups` to include or drop resource groups (e.g. `task,comment,time`).
  - `--tools` / `--exclude-tools` to include or drop individual tools by exact name.
  - Matching environment variables: `CLICKUP_MCP_PROFILE`, `CLICKUP_MCP_READ_ONLY`, `CLICKUP_MCP_GROUPS`, `CLICKUP_MCP_EXCLUDE_GROUPS`, `CLICKUP_MCP_TOOLS`, `CLICKUP_MCP_EXCLUDE_TOOLS`.
- Filters apply to both `tools/list` (shrinks the LLM's context) and `tools/call` (rejects filtered tools with JSON-RPC `-32601`), so filtering is an access-control guarantee, not just a context optimization.
- Startup log line on stderr summarizing the active filter, e.g. `MCP: profile=read, exposing 52/143 tools`.
- Internal tool classifier mapping every MCP tool to a `(class, group)` pair with a CI self-check that fails if a tool can't be classified.

### Fixed
- Release workflow (`.github/workflows/build.yml`): `cargo publish` now runs with `--allow-dirty` (build artifacts in the workspace were making the tree "dirty") and all three publish steps (crates.io, npm, GitHub Packages) now check whether the version already exists before publishing and fail hard on any other error. The previous `|| echo "skipped"` pattern silently swallowed the crates.io failure during the v0.7.0 release.

## [0.7.0] - 2026-04-17

### Changed
- Rewrote MCP tool definitions for 134 of 143 tools to raise Glama Tool Definition Quality Score (TDQS). Pass 1 covered the 23 tools scoring ≤2.5; pass 2 covered the ~111 tools scoring 2.6–3.4. Only the 9 A-tier tools (≥3.5) were left untouched. Every rewritten tool now includes purpose context, usage guidance (with irreversibility warnings and pointers to safer alternatives for destructive ops), behavioural transparency (return value, cascading effects), and richer parameter semantics (how to obtain each ID, valid enum values, omission behaviour, constraints). Average `description` length went from ~30 chars to ~241 chars; target server grade uplift from C (2.8) to A under Glama's 60%-mean + 40%-min formula. Tool count, names, parameter names/types, and required/optional splits were preserved.
- Bumped `reqwest` from 0.12 to 0.13 (feature flag `rustls-tls` renamed to `rustls`; no code changes required).
- Bumped `toml` from 0.8 to 1.0.
- Relaxed `comfy-table` pin from `=7.1.1` to `"7"` (picks up 7.2.2).
- Relaxed `wiremock` pin from `=0.6.0` to `"0.6"` (picks up 0.6.5).
- `cargo update` across all transitive deps (tokio 1.50→1.52, clap 4.6.0→4.6.1, rustls 0.23.37→0.23.38, plus ~40 others).
- Synced `npm/package.json` version to 0.6.7.

### Added
- Jekyll SEO plumbing for clickup-cli.com: `jekyll-seo-tag` + `jekyll-sitemap` plugins, `Gemfile`, `robots.txt`, `docs/assets/og-image.{svg,png}` (1200×630 social card).
- Per-page `description` and explicit `permalink` on `index.html`, `install.md`, `commands.md`, `mcp.md`.
- `theme-color` meta tag in the layout.
- "Made by D3 Vitamin" footer attribution.

### Fixed
- Home page `<title>` no longer renders as "Home — clickup-cli"; now uses a keyword-rich title generated by `jekyll-seo-tag`.
- Nav links now target trailing-slash permalinks (avoids GitHub Pages redirect hops).

## Prior versions

Release notes for 0.6.7 and earlier are auto-generated from commit history on the
[GitHub Releases page](https://github.com/nicholasbester/clickup-cli/releases).

[Unreleased]: https://github.com/nicholasbester/clickup-cli/compare/v0.21.0...HEAD
[0.21.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.20.0...v0.21.0
[0.20.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.15.5...v0.16.0
[0.15.5]: https://github.com/nicholasbester/clickup-cli/compare/v0.15.4...v0.15.5
[0.15.4]: https://github.com/nicholasbester/clickup-cli/compare/v0.15.3...v0.15.4
[0.15.3]: https://github.com/nicholasbester/clickup-cli/compare/v0.15.2...v0.15.3
[0.15.2]: https://github.com/nicholasbester/clickup-cli/compare/v0.15.1...v0.15.2
[0.15.1]: https://github.com/nicholasbester/clickup-cli/compare/v0.15.0...v0.15.1
[0.15.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.12.1...v0.13.0
[0.12.1]: https://github.com/nicholasbester/clickup-cli/compare/v0.12.0...v0.12.1
[0.12.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.9.1...v0.10.0
[0.9.1]: https://github.com/nicholasbester/clickup-cli/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.8.2...v0.9.0
[0.8.2]: https://github.com/nicholasbester/clickup-cli/compare/v0.8.1...v0.8.2
[0.8.1]: https://github.com/nicholasbester/clickup-cli/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/nicholasbester/clickup-cli/compare/v0.6.7...v0.7.0
