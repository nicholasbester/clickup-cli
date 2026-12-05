use crate::error::CliError;
use crate::Cli;
use clap::Subcommand;
use std::path::PathBuf;

/// Known AI agent instruction files, checked in order
const AGENT_FILES: &[&str] = &[
    "CLAUDE.md",
    "agent.md",
    "AGENT.md",
    ".cursorrules",
    ".github/copilot-instructions.md",
    "AGENTS.md",
    "AI.md",
];

#[derive(Subcommand)]
pub enum AgentConfigCommands {
    /// Print compressed CLI reference for AI agent instruction files
    Show,
    /// Inject CLI reference into a file (auto-detects or creates agent instruction file)
    Inject {
        /// Target file (omit to auto-detect: CLAUDE.md, agent.md, .cursorrules, etc.)
        file: Option<PathBuf>,
    },
    /// Initialize project-level ClickUp config (.clickup.toml and/or .mcp.json)
    Init {
        /// API token
        #[arg(long)]
        token: Option<String>,
        /// Workspace ID
        #[arg(long)]
        workspace: Option<String>,
        /// Also create .mcp.json for MCP server integration
        #[arg(long)]
        mcp: bool,
    },
}

const AGENT_REFERENCE: &str = "<!-- clickup-cli:begin -->To interface with ClickUp, use the `clickup-cli` CLI (LLM-agnostic, works with any AI agent; a short alias `clkup` is also installed). Pattern: `clickup-cli <resource> <action> [ID] [flags]`. Global flags: --output table|json|json-compact|csv|tsv (default: CLICKUP_OUTPUT env, then [defaults] output in config, then table; tsv = table columns tab-separated, untruncated, with \\t \\n \\r \\\\ escaped), --fields LIST, -q (IDs only), --no-header, --token TOKEN, --token-kind personal|oauth (kind of --token; default personal), --workspace ID, --timeout SECS (per attempt, min 1; a timed-out read is retried once), --dry-run (also CLICKUP_DRY_RUN=1: each write is printed as one JSON line {method,url,body} and NOT sent; reads still run so lookups resolve; the token is never printed), --read-only (also CLICKUP_READ_ONLY=1: every write is refused before sending with exit 1; reads and the typed audit-log query POST still run, but an api POST is refused even to the audit-log endpoint; also puts mcp serve in the read profile). --dry-run/--read-only cover ClickUp API requests only, not local file writes and keychain changes (setup, auth logout, agent-config init/inject). Pagination: every paginated list command honours --all (auto-walk every page, hard-capped at 100), --limit N (cap total items after walking; also caps every other list command), --page N (v2 page-style: task list/search, view tasks, template list), --cursor X (v3 cursor-style: doc list, attachment entity-list, every chat * list), --start MS + --start-id ID (v2 comment endpoints: comment list, comment replies); --page/--cursor on any other command is an error (exit 1). audit-log query keeps --page-rows / --page-timestamp / --page-direction and now respects --all. Incomplete results are reported on stderr, never in stdout: 'warning: stopped after 100 pages ... Resume with --page N|--cursor X|...' when --all hits the cap, 'warning: pages N-1 and N (or requests N-1 and N) repeated earlier results ... results may be incomplete' when two pages in a row add no new IDs (the walk stops), and 'note: more results exist; next page: --page N|--cursor X' when the server says a single page is not the last ('more results may exist' with --start MS --start-id ID after a full comment page, or --page-timestamp T after a full audit-log page of --page-rows; not printed once --limit is reached). MCP envelopes carry pagination.truncated (limit dropped items, 100-page cap, or repeated pages). Commands: setup [--token T | --oauth [--no-browser]] (interactive setup asks: [1] personal token, typed hidden, or [2] OAuth app; --no-browser prints the login URL for the OAuth path and is a usage error with --token); auth whoami|check|status|logout|login [--no-browser] [--keyring] [--client-id ID --client-secret SECRET] [--redirect-port PORT] [--login-timeout SECS]|oauth-token --client-id ID --client-secret S --code C (prints the token, stores nothing); workspace list|seats|plan; space list [--archived]|get ID|create --name N [--private]|update ID [--name N] [--color H] [--private true|false]|delete ID; folder list --space ID [--parent ID]|get ID|create --space ID --name N [--parent ID]|update ID --name N|delete ID|move ID --parent ID|--space ID [--position N] [--type-map SRC:DST]...; list list --folder ID|--space ID|get ID|create --folder ID|--space ID --name N [--content T] [--due-date DATE]|update ID|delete ID|add-task LIST TASK|remove-task LIST TASK; task list --list ID [--status S] [--assignee ID] [--tag T] [--include-closed] [--subtasks]|search [--space ID] [--status S] [--include-closed] [--subtasks]|get [ID] [--subtasks] [--custom-task-id] [--markdown]|create --list ID --name N [--description T] [--status S] [--priority 1-4] [--assignee ID] [--tag T] [--due-date DATE] [--parent ID]|update [ID] [--name N] [--status S] [--priority N] [--add-assignee ID] [--rem-assignee ID] [--description T] [--due-date DATE] [--parent ID]|delete ID|time-in-status [ID...]|add-tag [ID] TAG|remove-tag [ID] TAG|add-dep [ID] --depends-on ID|remove-dep [ID] (--depends-on ID or --dependency-of ID)|link ID TARGET|unlink ID TARGET|move [ID] --list ID [--status-map SRC:DST]... [--move-custom-fields] [--custom-field ID]...|set-estimate [--id ID] --time MS [--assignee ID|unassigned] (task ID via --id, not positional; without --assignee sets the v2 task-level estimate)|replace-estimates [--id ID] --estimate ASSIGNEE:MS... (replaces every per-user estimate; Business+)|merge TARGET --source ID...|time-list [ID]|time-add [ID] --start MS --end MS [--time MS]|time-update ID INTERVAL --start MS --end MS [--time MS]|time-delete ID INTERVAL; checklist create --name N [--task ID]|update ID [--name N]|delete ID|add-item ID --name N (prints the new item)|update-item ID ITEM [--name N] [--resolved[=true|false]] [--assignee ID] [--parent ITEM]|delete-item ID ITEM; comment list [--task ID]|--list ID|--view ID|create [--task ID]|--list ID|--view ID --text T [--notify-all] [--markdown] [--link-preview inline|card]|update ID --text T [--resolved[=true|false]] [--markdown] [--link-preview inline|card]|delete ID|replies ID|reply ID --text T [--notify-all] [--markdown] [--link-preview inline|card]|subtypes [--type post|ai|syncup|ai_via_brain]; tag list --space ID|create --space ID --name N [--fg-color H] [--bg-color H]|update --space ID --tag N [--name NEW]|delete --space ID --tag N; field list --list ID|--folder ID|--space ID|--workspace-level|set FIELD --value V [TASK]|unset FIELD [TASK]; task-type list; attachment list [--task ID]|upload FILE [--task ID]|entity-list [--task ID]|--custom-field ID|entity-upload FILE [--task ID]|--custom-field ID [--filename N]; time list [--start-date D] [--end-date D] [--task ID]|get ID|current|create --start MS --duration MS [--task ID]|update ID [--start MS --end MS] [--description T] [--billable B]|delete ID|start [--task ID]|stop|tags|add-tags --entry-id ID --tag N [--tag-fg H] [--tag-bg H]|remove-tags --entry-id ID --tag N|rename-tag --name OLD --new-name NEW --tag-bg H --tag-fg H|history ID; goal list|get ID|create --name N --due-date DATE [--description T] [--color H] [--owner ID]...|update ID [--due-date DATE] [--add-owner ID]... [--rem-owner ID]...|delete ID|add-kr ID --name N --type T --steps-start N --steps-end N [--unit U] [--owner ID]... [--task-id ID]... [--list-id ID]...|update-kr ID --steps-current N [--note T]|delete-kr ID; view list --workspace-level|--space ID|--folder ID|--list ID|get ID|create --name N --type T --space ID|--folder ID|--list ID|update ID --name N|delete ID|tasks ID; member list [--task ID]|--list ID; user invite --email E|get ID|update ID|remove ID; chat channel-list|channel-create --name N [--topic T] [--description T] [--visibility PUBLIC|PRIVATE]|channel-create-location --space ID|--folder ID|--list ID [--topic T] [--description T] [--visibility PUBLIC|PRIVATE] [--user ID]...|channel-get ID|channel-update ID [--name N] [--topic T] [--description T] [--visibility PUBLIC|PRIVATE]|channel-delete ID|channel-followers ID|channel-members ID|dm USER...|message-list --channel ID|message-send --channel ID --text T [--type message|post]|message-update ID --text T|message-delete ID|reaction-list MSG|reaction-add MSG --emoji E|reaction-remove MSG EMOJI|reply-list MSG|reply-send MSG --text T [--type message|post]|tagged-users MSG; doc list|create --name N [--visibility PUBLIC|PRIVATE|PERSONAL|HIDDEN] [--parent-type SPACE|FOLDER|LIST|EVERYTHING|WORKSPACE --parent-id ID]|get ID|pages ID [--content] [--max-depth N] (includes subpages, with parent_page_id)|add-page DOC --name N [--content T]|page DOC PAGE|edit-page DOC PAGE --content T [--mode replace|append|prepend]|embed-image DOC PAGE FILE [--via-task ID] [--alt T] [--mode append|prepend]; webhook list|create --endpoint URL --event E [--space ID|--folder ID|--list ID]|update ID --endpoint URL --event E|delete ID; template list [--type task|list|folder]|apply-task TPL --list ID --name N|apply-list TPL --folder ID|--space ID --name N|apply-folder TPL --space ID --name N; guest invite --email E|get ID|update ID|remove ID|share-task TASK GUEST --permission P|unshare-task TASK GUEST|share-list LIST GUEST --permission P|unshare-list LIST GUEST|share-folder FOLDER GUEST --permission P|unshare-folder FOLDER GUEST; group list|create --name N --member ID|update ID [--add-member ID] [--rem-member ID]|delete ID; role list; shared list; audit-log query --applicability auth-and-security|custom-fields|hierarchy-activity|user-activity|agent-settings-activity|other-activity [--event-type T] [--event-status S] [--user-id ID]... [--user-email E]... [--start-time MS] [--end-time MS] [--page-rows N] [--page-timestamp MS] [--page-direction before|after] (Enterprise; verified against the published spec with mocks, not a live workspace); acl update TYPE ID [--private true|false] [--grant-user ID[:LEVEL]]... [--grant-group ID[:LEVEL]]... [--revoke-user ID]... [--revoke-group ID]... [--body JSON] (LEVEL read|comment|edit|create, default read); api METHOD PATH [--body JSON|@file|@-] [--query K=V]... (raw request through the same auth/retry/--read-only/--dry-run; PATH starts with /v2/ or /api/v3/; prints the raw JSON response). Updates: an update given nothing to change (including checklist update-item and acl update) exits 1 (nothing to update) and sends nothing, in the CLI and MCP; space update, goal update and user update fetch the current object and re-send the fields ClickUp requires (space update keeps multiple_assignees, private and features when the read returns them, which ClickUp otherwise resets; user update skips the read when all three fields are given), list update re-sends the current name; a change made between that read and the write is overwritten; space create --private is applied with a follow-up update because ClickUp ignores it on create, and if that fails the error names the new space id (it exists but is public: do not retry the create, run space update ID --private true); webhook create needs at least one non-blank --event; time add-tags takes a missing --tag-fg/--tag-bg from the existing tag (exact, then case-insensitive name match) or uses #FFFFFF/#000000, and sends nothing if the tags cannot be read; field set sends a numeric or boolean --value as the typed string on text-type fields. Priority: 1=Urgent 2=High 3=Normal 4=Low. Dates (--due-date): YYYY-MM-DD = that calendar day in the machine's local timezone (sent as local noon, so ClickUp's date-only snap lands on the right day in any workspace timezone); YYYY-MM-DDTHH:MM[:SS] = local wall-clock time; append Z or ±HH:MM for an exact instant; a bare integer is passed through as Unix ms. Any form with a time sets due_date_time=true. goal create/update --due-date and time list --start-date/--end-date accept the same forms (in time list a bare date means the start/end of that local day). All timestamps Unix ms. Display: table/csv/tsv show local YYYY-MM-DD HH:MM; json-compact and MCP output show RFC 3339 with the local offset (e.g. 2026-03-10T04:00:00+05:30, Z for UTC), so convert back to Unix ms before passing a time to an MCP tool; a bare YYYY-MM-DD appears only when the matching *_time flag is false (without the flag a date-only due date shows its stored time, 04:00 workspace time, and its day matches only when the machine zone equals the workspace zone); --output json keeps the raw value. -q prints numeric IDs too. team_id=workspace_id in API. 
Exit codes: 0=ok 1=client-error 2=auth 3=not-found 4=rate-limited (a 429 is retried once only if the reset is within 60s) 5=server-error-or-timeout (a write already answered 2xx whose body fails or times out exits 1: the change was applied); errors are JSON on stderr under --output json/json-compact, where every stderr line is one JSON object: notes/warnings {\"note\"|\"warning\":CODE,\"message\":...} with extra fields (e.g. rate_limited retry_after_secs; more_results next, the flags for the next page; page_cap next, which already includes --all), then any error {\"error\":true,...} last, usage errors included; keys are unordered; codes are listed in docs/commands.md; only interactive prompts and mcp serve stderr stay plain text. Config: the global config.toml (macOS ~/Library/Application Support/clickup-cli/config.toml, Linux ~/.config/clickup-cli/config.toml, Windows %APPDATA%\\clickup-cli\\config.toml; CLICKUP_CONFIG=PATH overrides) and the nearest ancestor .clickup.toml (project-level), merged key by key with the project file winning (workspace_id, output, [git]); [auth] comes from the project file only when it holds a token or keychain marker, so a token-less .clickup.toml can still set the workspace. setup changes only the token and workspace. A missing config means not configured; one that exists but cannot be read or parsed is an error (status shows it; branch detection refuses rather than assume enabled). 
Setup: `clickup-cli setup --token pk_XXX`. Branch-detect: when a task-scoped command runs without an explicit ID, the CLI resolves the ID from the current git branch (CU-abc123, PROJ-42 custom IDs; workflow prefixes like feat/, fix/ stripped; FEATURE-, BUGFIX-, WIP- etc. and exact tech tokens like UTF-8, HTTP-2, SHA-256, CVE-* excluded in branch names only (heuristic: GPT-4-, NODE-18- etc. can still match, so pass an explicit ID or CLICKUP_TASK_ID); an explicit or CLICKUP_TASK_ID value like BUG-12 is a custom ID). Priority: explicit arg > CLICKUP_TASK_ID env > branch. Explicit CU-abc123 is stripped to abc123. Destructive/ambiguous commands (task delete, task link/unlink, guest share-task/unshare-task) never auto-detect from the branch or CLICKUP_TASK_ID. Disable with CLICKUP_GIT_DETECT=0 or [git] enabled=false in config. OAuth: bring your own ClickUp app (CLICKUP_OAUTH_CLIENT_ID/CLICKUP_OAUTH_CLIENT_SECRET), register http://127.0.0.1:53682/callback, then auth login (refused under --dry-run/--read-only, as is setup --oauth; on a terminal it prompts for a missing client ID and, hidden, the secret; non-interactive runs fail with guidance instead). After a successful login the client ID (never the secret) is saved as [oauth] client_id in the config; client ID precedence: --client-id > CLICKUP_OAUTH_CLIENT_ID > CLICKUP_CLIENT_ID > saved [oauth] client_id > prompt; auth logout keeps [oauth] (delete that section to forget it); this redirect is verified to work with ClickUp. Token order: --token (personal unless --token-kind oauth) > CLICKUP_TOKEN (personal) > CLICKUP_OAUTH_TOKEN (OAuth) > config. Personal tokens are sent bare in Authorization; OAuth tokens as Bearer, including uploads and MCP. Config auth defaults to kind=personal, storage=file; kind=oauth selects OAuth, storage=keychain is opt-in. auth status validates identity/kind/source/workspace; auth logout clears local stored credentials, not server-side grants. task get --markdown adds include_markdown_description=true so the raw markdown_description (inline link URLs intact) is returned. comment create/reply/update --markdown converts markdown to ClickUp rich comment formatting (bold/italic/code/links/lists/code blocks; headings render bold, blockquotes indent, tables/strikethrough degrade to plain text); a link with a user: scheme ([@Name](user:123)) becomes a native @mention that notifies that user id. Comment @mentions without markdown: write `@Display Name` (ClickUp username, spaces OK), `<@user_id>`, or `@user_id` in comment create/reply/update (CLI and MCP); workspace members are resolved into `type: tag` ops. Plain `@Name` left unresolved in comment_text is NOT a mention and notifies nobody. If the member lookup (GET /v2/team) fails, the comment still posts but prints a warning on stderr (MCP: a `warning` field in the tool result) that @Name/@id/<@id> text mentions were not resolved; [@Name](user:id) links are unaffected. `--assignee` assigns the comment thread, it is not an @mention. Free-form text flags (--description, --text, --content across task/comment/doc/list/chat/goal/time) accept @path (read value from a file), @- (read from stdin), or @@text (literal leading @); useful for multiline content on shells like PowerShell that split unquoted multiline args. A value beginning with a literal @ must be escaped as @@ (e.g. @@everyone) to avoid being read as a file path. MCP server: `clickup-cli mcp serve [--profile all|read|safe] [--read-only] [--dry-run] [--groups LIST] [--tools LIST]` (also via `CLICKUP_MCP_PROFILE`, `CLICKUP_MCP_READ_ONLY`, `CLICKUP_MCP_DRY_RUN`, `CLICKUP_MCP_GROUPS`, `CLICKUP_MCP_TOOLS`); `--dry-run` makes write tools return the request plan instead of sending; `clickup_api` is the raw-request tool (classed destructive: hidden by the read and safe profiles; --exclude-groups/--exclude-tools only drop it when the api group or clickup_api is listed); the safe profile also hides tools that overwrite wholesale, change access, send data off-host, upload local files or mint credentials (109 of 156 tools); MCP comment_list/comment_create take exactly one of task_id, list_id or view_id, and field_list exactly one of list_id, folder_id, space_id or workspace_level; tool arguments are type-checked against each tool's input schema before anything is sent (an integer argument also takes 2.0 or a digit-only string; string-ID arrays also take integers, sent as strings); under the safe profile, space_update private, chat channel visibility PUBLIC or create-location user_ids, and doc_create visibility other than PRIVATE/PERSONAL are refused; an id-less tools/call is a notification and is never run.<!-- clickup-cli:end -->";

/// What `merge_mcp_config` did with the `clickup-cli` server entry.
#[derive(Debug, PartialEq)]
enum McpEntryOutcome {
    /// No entry existed; the default one was added.
    Added,
    /// An entry existed; only its `command` was updated, everything else
    /// (args such as `--profile read`, env, ...) was kept.
    KeptExisting,
    /// An entry existed but does not run clickup-cli directly (a docker,
    /// npx or shell wrapper, or a remote `url` server); it was left exactly
    /// as it was and the file is not rewritten.
    LeftUnchanged,
    /// An entry existed but was not a JSON object; it was replaced.
    Replaced,
}

/// True when an existing `clickup-cli` entry runs the binary directly:
/// its `command` basename (minus any `.exe`) is `clickup-cli` or `clkup`
/// and its `args` contain `mcp` immediately followed by `serve` (global
/// flags such as `--read-only` may come first). Only such an entry gets its
/// `command` repointed; wrappers and remote servers are left alone.
fn is_native_clickup_entry(entry: &serde_json::Map<String, serde_json::Value>) -> bool {
    let Some(command) = entry.get("command").and_then(|c| c.as_str()) else {
        return false;
    };
    let base = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let lower = base.to_ascii_lowercase();
    let base = lower.strip_suffix(".exe").unwrap_or(&lower);
    if base != "clickup-cli" && base != "clkup" {
        return false;
    }
    entry
        .get("args")
        .and_then(|a| a.as_array())
        .is_some_and(|args| {
            args.windows(2)
                .any(|w| w[0].as_str() == Some("mcp") && w[1].as_str() == Some("serve"))
        })
}

/// Add the clickup-cli server entry to the contents of an existing
/// `.mcp.json` (or to a new one when `existing` is `None` or blank).
///
/// A file that is not valid JSON, is not a JSON object, or whose
/// `mcpServers` is not an object is refused rather than replaced, so the
/// user's other MCP servers are never dropped (#177). An existing
/// `clickup-cli` entry keeps its args, env and other keys; only `command`
/// is pointed at the current executable, so a `--profile read` server
/// never silently gains write access. The error message says why and that
/// the file was left unchanged.
fn merge_mcp_config(
    existing: Option<&str>,
    command: &str,
) -> Result<(serde_json::Value, McpEntryOutcome), String> {
    let mut config = match existing.map(|t| t.strip_prefix('\u{feff}').unwrap_or(t)) {
        Some(text) if !text.trim().is_empty() => serde_json::from_str::<serde_json::Value>(text)
            .map_err(|e| {
                format!(
                    ".mcp.json is not valid JSON ({e}). It was left unchanged and nothing \
                     was written. Fix it (comments and trailing commas are not allowed) \
                     or move it aside, then rerun `agent-config init --mcp`."
                )
            })?,
        _ => serde_json::json!({}),
    };
    let obj = config.as_object_mut().ok_or_else(|| {
        ".mcp.json must contain a JSON object at the top level. It was left unchanged \
         and nothing was written."
            .to_string()
    })?;
    let servers = obj
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            "\"mcpServers\" in .mcp.json must be a JSON object. It was left unchanged \
             and nothing was written."
                .to_string()
        })?;
    let outcome = match servers.get_mut("clickup-cli") {
        Some(serde_json::Value::Object(entry)) if is_native_clickup_entry(entry) => {
            entry.insert("command".to_string(), serde_json::json!(command));
            McpEntryOutcome::KeptExisting
        }
        Some(serde_json::Value::Object(_)) => McpEntryOutcome::LeftUnchanged,
        other => {
            let outcome = if other.is_some() {
                McpEntryOutcome::Replaced
            } else {
                McpEntryOutcome::Added
            };
            servers.insert(
                "clickup-cli".to_string(),
                serde_json::json!({"command": command, "args": ["mcp", "serve"]}),
            );
            outcome
        }
    };
    Ok((config, outcome))
}

/// A validated `.mcp.json` update, computed before anything is written.
struct McpPlan {
    /// The file to replace: `.mcp.json`, or its symlink target, so a
    /// symlink keeps pointing at the same file.
    target: PathBuf,
    /// Permissions of the existing target, kept on the replacement.
    permissions: Option<std::fs::Permissions>,
    contents: String,
    outcome: Option<McpEntryOutcome>,
}

fn mcp_refusal(message: String) -> CliError {
    CliError::ClientError { message, status: 0 }
}

/// Read, validate and merge `.mcp.json` without writing anything (#177).
fn plan_mcp_json(command: &str) -> Result<McpPlan, CliError> {
    let link = PathBuf::from(".mcp.json");
    let is_symlink = std::fs::symlink_metadata(&link)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    let (target, existing) = match std::fs::metadata(&link) {
        Ok(_) => {
            let target = if is_symlink {
                std::fs::canonicalize(&link).map_err(|e| {
                    mcp_refusal(format!(
                        ".mcp.json could not be resolved ({e}). It was left unchanged and \
                         nothing was written."
                    ))
                })?
            } else {
                link.clone()
            };
            let bytes = std::fs::read(&target).map_err(|e| {
                mcp_refusal(format!(
                    ".mcp.json could not be read ({e}). It was left unchanged and nothing \
                     was written."
                ))
            })?;
            let text = String::from_utf8(bytes).map_err(|_| {
                mcp_refusal(
                    ".mcp.json is not valid UTF-8. It was left unchanged and nothing was \
                     written."
                        .to_string(),
                )
            })?;
            (target, Some(text))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && is_symlink => {
            return Err(mcp_refusal(
                ".mcp.json is a dangling symlink; fix or remove it. Nothing was written."
                    .to_string(),
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (link.clone(), None),
        Err(e) => {
            return Err(mcp_refusal(format!(
                ".mcp.json could not be read ({e}). It was left unchanged and nothing was \
                 written."
            )));
        }
    };
    let (merged, outcome) = merge_mcp_config(existing.as_deref(), command).map_err(mcp_refusal)?;
    let permissions = match &existing {
        Some(_) if outcome != McpEntryOutcome::LeftUnchanged => {
            // Respect a read-only file: the rename below would otherwise
            // replace it regardless of its own permissions.
            std::fs::OpenOptions::new()
                .write(true)
                .open(&target)
                .map_err(|e| {
                    mcp_refusal(format!(
                        ".mcp.json is not writable ({e}). It was left unchanged and nothing \
                         was written."
                    ))
                })?;
            std::fs::metadata(&target).ok().map(|m| m.permissions())
        }
        _ => None,
    };
    let formatted = serde_json::to_string_pretty(&merged).unwrap_or_else(|_| merged.to_string());
    Ok(McpPlan {
        target,
        permissions,
        contents: format!("{formatted}\n"),
        outcome: existing.map(|_| outcome),
    })
}

/// Write the planned `.mcp.json` as a temp file next to the target, then
/// rename it into place, so a failed write never leaves a truncated file.
/// The temp file is created exclusively (and 0600 on unix) so it can never
/// follow or clobber something already at that name.
fn write_mcp_json(plan: &McpPlan) -> Result<(), CliError> {
    use std::io::Write;
    let file_name = plan
        .target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".mcp.json".to_string());
    let mut created: Option<PathBuf> = None;
    let result = (|| -> std::io::Result<()> {
        let mut last_err = None;
        let mut file = None;
        for attempt in 0..5 {
            let tmp = plan.target.with_file_name(format!(
                ".{}.clickup-tmp-{}-{}",
                file_name,
                std::process::id(),
                attempt
            ));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                // Replacing a file: 0600 until the original's permissions
                // are copied over. A new file: 0666 so the umask applies,
                // as for any normally created file.
                opts.mode(if plan.permissions.is_some() {
                    0o600
                } else {
                    0o666
                });
            }
            match opts.open(&tmp) {
                Ok(f) => {
                    file = Some(f);
                    created = Some(tmp);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last_err = Some(e),
                Err(e) => return Err(e),
            }
        }
        let (Some(mut file), Some(tmp)) = (file, created.clone()) else {
            return Err(last_err.unwrap_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, "temp file exists")
            }));
        };
        file.write_all(plan.contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if let Some(p) = &plan.permissions {
            std::fs::set_permissions(&tmp, p.clone())?;
        }
        std::fs::rename(&tmp, &plan.target)
    })();
    if let Err(e) = result {
        if let Some(tmp) = &created {
            let _ = std::fs::remove_file(tmp);
        }
        return Err(mcp_refusal(format!(
            ".mcp.json could not be written ({e}). It was left unchanged and .clickup.toml \
             was not created."
        )));
    }
    Ok(())
}

/// Find an existing agent instruction file in the current directory, or default to CLAUDE.md
fn detect_agent_file() -> PathBuf {
    for name in AGENT_FILES {
        let path = PathBuf::from(name);
        if path.exists() {
            return path;
        }
    }
    // No existing file found — default to CLAUDE.md
    PathBuf::from("CLAUDE.md")
}

pub async fn execute(command: AgentConfigCommands, cli: &Cli) -> Result<(), CliError> {
    match command {
        AgentConfigCommands::Show => {
            println!("{}", AGENT_REFERENCE);
            Ok(())
        }
        AgentConfigCommands::Inject { file } => {
            let file = file.unwrap_or_else(detect_agent_file);
            let begin_marker = "<!-- clickup-cli:begin -->";
            let end_marker = "<!-- clickup-cli:end -->";

            let existing = if file.exists() {
                std::fs::read_to_string(&file)?
            } else {
                String::new()
            };

            let new_content = if existing.contains(begin_marker) && existing.contains(end_marker) {
                let before = existing.split(begin_marker).next().unwrap_or("");
                let after = existing.split(end_marker).nth(1).unwrap_or("");
                format!("{}{}{}", before, AGENT_REFERENCE, after)
            } else if existing.is_empty() {
                format!("# Project\n\n{}\n", AGENT_REFERENCE)
            } else {
                format!("{}\n\n{}\n", existing.trim_end(), AGENT_REFERENCE)
            };

            if let Some(parent) = file.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            std::fs::write(&file, new_content)?;
            crate::output::note(
                "reference_injected",
                &format!("CLI reference injected into {}", file.display()),
                serde_json::json!({ "path": file.display().to_string() }),
            );
            Ok(())
        }
        AgentConfigCommands::Init {
            token,
            workspace,
            mcp,
        } => {
            // Init's --token shares clap's id with the global --token, so
            // either spelling arrives here. Validate it before any file is
            // written.
            if let Some(t) = &token {
                if t.is_empty() || !t.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(CliError::ClientError {
                        message: "Token must be non-empty and contain no whitespace or \
                                  control characters"
                            .into(),
                        status: 0,
                    });
                }
            }

            // Validate and write .mcp.json first, so a .mcp.json that has to be
            // refused, or cannot be written, leaves .clickup.toml uncreated (#177).
            if mcp {
                let clickup_bin = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.to_str().map(String::from))
                    .unwrap_or_else(|| "clickup-cli".to_string());
                let plan = plan_mcp_json(&clickup_bin)?;
                // A wrapper or remote entry is left alone and nothing else
                // changes, so the file is not rewritten at all.
                if plan.outcome != Some(McpEntryOutcome::LeftUnchanged) {
                    write_mcp_json(&plan)?;
                }
                let (code, text) = match plan.outcome {
                    Some(McpEntryOutcome::LeftUnchanged) => (
                        "mcp_config_unchanged",
                        "MCP config not changed: .mcp.json (existing clickup-cli entry left \
                         unchanged (not recognised as `clickup-cli mcp serve`; edit it by hand \
                         if needed))",
                    ),
                    None => ("mcp_config_created", "MCP config created: .mcp.json"),
                    Some(McpEntryOutcome::Added) => (
                        "mcp_config_updated",
                        "MCP config updated: .mcp.json (clickup-cli server added)",
                    ),
                    Some(McpEntryOutcome::KeptExisting) => (
                        "mcp_config_updated",
                        "MCP config updated: .mcp.json (existing clickup-cli entry kept, \
                         command updated)",
                    ),
                    Some(McpEntryOutcome::Replaced) => (
                        "mcp_config_updated",
                        "MCP config updated: .mcp.json (clickup-cli entry was not an object; \
                         replaced)",
                    ),
                };
                crate::output::note(code, text, serde_json::json!({ "path": ".mcp.json" }));
                crate::output::note(
                    "mcp_tools",
                    "The MCP server provides 156 tools with token-efficient compact responses.",
                    serde_json::Value::Null,
                );
            }

            // Create .clickup.toml
            let config_path = PathBuf::from(".clickup.toml");
            if config_path.exists() {
                crate::output::note(
                    "project_config_exists",
                    &format!("Project config already exists: {}", config_path.display()),
                    serde_json::json!({ "path": config_path.display().to_string() }),
                );
            } else {
                // Go through the serializer rather than string formatting so a
                // token containing quotes or backslashes cannot break (or inject
                // into) the TOML, and through write_private for an atomic 0600
                // write.
                let mut config = crate::config::Config::default();
                if let Some(t) = &token {
                    config.auth.token = t.clone();
                    config.auth.kind = cli.token_kind.unwrap_or_default();
                }
                config.defaults.workspace_id = workspace.clone();
                let mut contents = config.to_toml()?;
                // Leave fixed-text placeholders for keys that were not given, so
                // the file shows which settings belong where.
                if config.auth.token.is_empty() {
                    contents = contents.replacen("[auth]\n", "[auth]\n# token = \"pk_...\"\n", 1);
                }
                if config.defaults.workspace_id.is_none() {
                    contents = contents.replacen(
                        "[defaults]\n",
                        "[defaults]\n# workspace_id = \"...\"\n",
                        1,
                    );
                }
                crate::config::write_private(&config_path, &contents)?;
                crate::output::note(
                    "project_config_created",
                    "Project config created: .clickup.toml",
                    serde_json::json!({ "path": ".clickup.toml" }),
                );
                crate::output::note(
                    "gitignore_hint",
                    "Add .clickup.toml to .gitignore if it contains a token.",
                    serde_json::Value::Null,
                );
            }

            Ok(())
        }
    }
}
