<p align="center">
  <img src="docs/assets/clickup-cli-logo.svg" alt="clickup-cli" width="80" />
</p>

<h1 align="center">clickup-cli</h1>

<p align="center">
  A CLI for the <a href="https://clickup.com/api/">ClickUp API</a>, optimized for AI agents and human users.<br/>
  Covers all ~130 endpoints across 28 resource groups and 5 utility commands.
</p>

<p align="center">
  <a href="https://crates.io/crates/clickup-cli"><img src="https://img.shields.io/crates/v/clickup-cli" alt="crates.io" /></a>
  <a href="https://www.npmjs.com/package/@nick.bester/clickup-cli"><img src="https://img.shields.io/npm/v/@nick.bester/clickup-cli" alt="npm" /></a>
  <a href="https://github.com/nicholasbester/clickup-cli/releases"><img src="https://img.shields.io/github/v/release/nicholasbester/clickup-cli" alt="GitHub release" /></a>
  <a href="https://github.com/nicholasbester/clickup-cli/actions"><img src="https://img.shields.io/github/actions/workflow/status/nicholasbester/clickup-cli/ci.yml" alt="CI" /></a>
  <a href="https://codecov.io/gh/nicholasbester/clickup-cli"><img src="https://img.shields.io/codecov/c/github/nicholasbester/clickup-cli" alt="Coverage" /></a>
  <a href="https://glama.ai/mcp/servers/nicholasbester/clickup-cli"><img src="https://glama.ai/mcp/servers/nicholasbester/clickup-cli/badges/score.svg" alt="Glama MCP" /></a>
  <a href="https://clickup-cli.com/">Documentation</a>
</p>

## Why?

ClickUp's API responses are massive. A single task list query returns deeply nested JSON — statuses, assignees, priorities, custom fields, checklists, dependencies — easily **12,000+ tokens** for just 5 tasks. For AI agents (Claude Code, Cursor, Copilot, etc.) operating within context windows, this is a serious problem: a few API calls can consume most of an agent's available context.

clickup-cli solves this with **token-efficient output by default**:

```
Full API JSON for 5 tasks:  ~12,000 tokens (450 lines)
clickup-cli table output:      ~150 tokens (7 lines)
Reduction:                          ~98%
```

The CLI flattens nested objects, selects only essential fields, and renders compact tables. Agents get the information they need without drowning in JSON. When you need the full response, `--output json` is always available.

Beyond token efficiency, the `clickup-cli` CLI (or `clkup` for short) gives AI agents a simple, predictable interface to ClickUp: `clickup-cli <resource> <action> [ID] [flags]`. No SDK, no auth boilerplate, no JSON parsing — just shell commands with structured output.

## Install

### npm (any platform with Node.js)

```bash
npm install -g @nick.bester/clickup-cli
```

### Homebrew (macOS or Linux)

```bash
brew tap nicholasbester/clickup-cli
brew trust --formula nicholasbester/clickup-cli/clickup-cli
brew install clickup-cli
```

Homebrew 6.0 and later require explicit trust for non-official taps by default. The formula-specific step above trusts only the ClickUp CLI formula, rather than every current and future formula, cask, and external command in the tap. See [Homebrew's Tap Trust documentation](https://docs.brew.sh/Tap-Trust).

To upgrade to the latest version:
```bash
brew upgrade clickup-cli
```

Works on Linux too — the tap ships native x86_64 and arm64 Linux binaries.

### macOS / Linux (pre-built binary)

Download the latest release for your platform:

```bash
# macOS Apple Silicon (M1/M2/M3/M4)
curl -L https://github.com/nicholasbester/clickup-cli/releases/latest/download/clickup-macos-arm64.tar.gz | tar xz
sudo mv clickup-cli clkup /usr/local/bin/

# macOS Intel
curl -L https://github.com/nicholasbester/clickup-cli/releases/latest/download/clickup-macos-x86_64.tar.gz | tar xz
sudo mv clickup-cli clkup /usr/local/bin/

# Linux x86_64
curl -L https://github.com/nicholasbester/clickup-cli/releases/latest/download/clickup-linux-x86_64.tar.gz | tar xz
sudo mv clickup-cli clkup /usr/local/bin/

# Linux ARM64
curl -L https://github.com/nicholasbester/clickup-cli/releases/latest/download/clickup-linux-arm64.tar.gz | tar xz
sudo mv clickup-cli clkup /usr/local/bin/
```

**Alpine / musl Linux:**

```sh
curl -L https://github.com/nicholasbester/clickup-cli/releases/latest/download/clickup-linux-x86_64-musl.tar.gz | tar xz
mv clickup-cli clkup /usr/local/bin/
```

### Arch Linux (AUR)

```bash
yay -S clickup-cli-bin
# or
paru -S clickup-cli-bin
```

`clickup-cli-bin` wraps the prebuilt Linux binaries — no Rust toolchain required. Auto-updated on every release.

### Windows

Download `clickup-windows-x86_64.zip` from the [latest release](https://github.com/nicholasbester/clickup-cli/releases/latest), extract it, and add `clickup-cli.exe` (and optionally `clkup.exe`) to your PATH.

### From crates.io (any platform)

Requires [Rust](https://rustup.rs/) 1.88+:

```bash
cargo install clickup-cli
```

### Docker

```bash
docker build -t clickup-cli .
docker run -i --rm -e CLICKUP_TOKEN=pk_xxx -e CLICKUP_WORKSPACE=12345 clickup-cli mcp serve
```

### From source

```bash
git clone https://github.com/nicholasbester/clickup-cli.git
cd clickup-cli
cargo install --path .
```

### Two binaries

Every install method ships **two** binaries with identical behaviour:

- `clickup-cli` — canonical name (use this in scripts, CI, MCP configs)
- `clkup` — short alias, handy for daily interactive typing

Pick whichever you prefer; both accept the same flags and subcommands.

### Verify installation

```bash
clickup-cli --version
# or
clkup --version
```

## Quick Start

```bash
# Configure your API token (interactive: choose a personal token or an OAuth app)
clickup-cli setup

# Or non-interactive
clickup-cli setup --token pk_your_token_here

# Or log in with your own OAuth app in the browser (--no-browser prints the URL)
clickup-cli setup --oauth

# Verify
clickup-cli auth whoami
```

## Usage Examples

```bash
# Hierarchy navigation
clickup-cli workspace list
clickup-cli space list
clickup-cli folder list --space 12345
clickup-cli list list --folder 67890

# Task management
clickup-cli task list --list 12345
clickup-cli task create --list 12345 --name "My Task" --priority 3
clickup-cli task get abc123
clickup-cli task update abc123 --status "in progress"
clickup-cli task search --status "in progress" --assignee 44106202

# Comments and collaboration
clickup-cli comment list --task abc123
clickup-cli comment create --task abc123 --text "Looking good!"
clickup-cli comment reply COMMENT_ID --text "Thanks!"

# Time tracking
clickup-cli time start --task abc123 --description "Working on feature"
clickup-cli time stop
clickup-cli time list --start-date 2026-03-01 --end-date 2026-03-31

# Goals and views
clickup-cli goal list
clickup-cli view list --space 12345
clickup-cli view tasks VIEW_ID

# Tags and custom fields
clickup-cli tag list --space 12345
clickup-cli field list --list 12345
clickup-cli field set FIELD_ID --value "some value" TASK_ID

# Chat (v3)
clickup-cli chat channel-list
clickup-cli chat message-send --channel CHAN_ID --text "Hello team"

# Docs (v3)
clickup-cli doc list
clickup-cli doc get DOC_ID

# Output modes
clickup-cli task list --list 12345 --output json        # Full JSON
clickup-cli task list --list 12345 --output json-compact # Default fields as JSON
clickup-cli task list --list 12345 --output csv          # CSV
clickup-cli task list --list 12345 -q                    # IDs only
clickup-cli task list --list 12345 --fields id,name,status  # Custom fields

# Auto-detect task ID from git branch (on a branch like feat/CU-abc123-foo)
clickup-cli task get                                     # Resolves to abc123 from the branch
clickup-cli task update --status "in progress"
clickup-cli comment create --text "Looking good!"
clickup-cli field set FIELD_ID --value "some value"
```

### Auto-detect task ID from git branch

When a git-tracked branch follows a common naming convention, `clickup-cli` resolves the task ID automatically:

- ClickUp default IDs — `feat/CU-abc123-foo` → `abc123`
- Custom task IDs — `PROJ-42-add-login` → `PROJ-42` (auto-injects `custom_task_ids=true&team_id=<ws>`)

Prefixes stripped case-insensitively: `feature/`, `feat/`, `fix/`, `hotfix/`, `bugfix/`, `release/`, `chore/`, `docs/`, `refactor/`, `test/`, `ci/`, `perf/`, `build/`, `style/`. Custom-ID matches whose prefix is `FEATURE`, `FEAT`, `BUGFIX`, `BUG`, `FIX`, `HOTFIX`, `RELEASE`, `CHORE`, `DOCS`, `DOC`, `REFACTOR`, `TEST`, `CI`, `PERF`, `BUILD`, `STYLE`, `WIP`, or `TMP` are rejected, as are a small set of exact technical tokens: `UTF-7/8/16/32`, `UCS-2/4`, `HTTP-1/2/3`, `HTTPS-1/2/3`, `SHA-1/2/3/224/256/384/512`, `MD-4/5`, `CRC-8/16/32/64`, `AES-128/192/256`, `RSA-1024/2048/3072/4096`, `X86-32/64`, `IPV-4/6`, `ISO-8601/8859/9001/27001`, `ES-5/6` and every year from `ES-2015` to `ES-2099`, `TLS-1`, `SSL-2/3`, and any `CVE-…`. Only those exact pairs are skipped, so a real `ES-42` or `MD-7` still resolves. This is a heuristic: other tech-looking branches (`GPT-4-…`, `NODE-18-…`) can still resolve to a bogus ID; pass the ID explicitly or set `CLICKUP_TASK_ID` in that case. When a match is skipped and nothing else resolves, the error names the skipped token. These exclusions apply to branch names only: an explicit ID or `CLICKUP_TASK_ID` such as `BUG-12` is sent as a custom ID.

Resolution order (highest priority first): explicit CLI arg → `CLICKUP_TASK_ID` env var → git branch. Explicit `CU-abc123` is transparently stripped to `abc123`. Destructive or ambiguous commands (`task delete`, `task link`, `task unlink`, `guest share-task`, `guest unshare-task`) never auto-detect: they ignore both the branch and `CLICKUP_TASK_ID`, so pass the ID explicitly. `guest share-task`/`unshare-task` strip `CU-` and send custom IDs with `custom_task_ids=true&team_id=<ws>`.

Disable for one invocation with `CLICKUP_GIT_DETECT=0`, or permanently in config:

```toml
[git]
enabled = false    # disable branch detection
verbose = false    # suppress the "resolved task X from branch Y" breadcrumb
```

## Command Groups

| Group | Commands |
|-------|----------|
| `setup` | Configure token (or `--oauth` browser login) and workspace |
| `auth` | whoami, check, login, logout, status, oauth-token |
| `workspace` | list, seats, plan |
| `space` | list, get, create, update, delete |
| `folder` | list, get, create, update, delete, move |
| `list` | list, get, create, update, delete, add-task, remove-task |
| `task` | list, search, get, create, update, delete, time-in-status, add-tag, remove-tag, add-dep, remove-dep, link, unlink, move, set-estimate, replace-estimates, merge, time-list, time-add, time-update, time-delete |
| `checklist` | create, update, delete, add-item, update-item, delete-item |
| `comment` | list, create, update, delete, replies, reply, subtypes |
| `tag` | list, create, update, delete |
| `field` | list, set, unset |
| `task-type` | list |
| `attachment` | list, upload, entity-list, entity-upload |
| `time` | list, get, current, create, update, delete, start, stop, tags, add-tags, remove-tags, rename-tag, history |
| `goal` | list, get, create, update, delete, add-kr, update-kr, delete-kr |
| `view` | list, get, create, update, delete, tasks |
| `member` | list |
| `user` | invite, get, update, remove |
| `chat` | channel-list, channel-create, channel-create-location, channel-get, channel-update, channel-delete, dm, message-list, message-send, message-update, message-delete, reaction-list, reaction-add, reaction-remove, reply-list, reply-send, and more |
| `doc` | list, create, get, pages, add-page, page, edit-page |
| `webhook` | list, create, update, delete |
| `template` | list (task, list or folder templates), apply-task, apply-list, apply-folder |
| `guest` | invite, get, update, remove, share-task, unshare-task, share-list, unshare-list, share-folder, unshare-folder |
| `group` | list, create, update, delete |
| `role` | list |
| `shared` | list |
| `audit-log` | query (Enterprise; verified against ClickUp's published spec with mocks, not a live workspace) |
| `acl` | update |
| **Utilities** | |
| `status` | Offline summary: config path, masked token (keychain token not read), auth kind and source, workspace |
| `completions` | Generate shell completions (bash, zsh, fish, powershell) |
| `agent-config` | show, inject — CLI reference for AI agent configs |
| `api` | Raw request: `api METHOD PATH [--body JSON\|@file\|@-] [--query K=V]...` |
| `mcp` | serve — MCP server for native LLM tool integration |

## AI Agent Integration

Two ways to connect AI agents to ClickUp:

### Recommended: CLI Mode (shell commands)

The CLI approach is **the most token-efficient way** to give an agent ClickUp access. Injecting the command reference costs ~1,000 tokens once, and every command returns compact table output (~150 tokens for 5 tasks). There are no tool schemas consuming context. Works with any LLM/agent framework.

```bash
clickup-cli agent-config inject            # Auto-detects: CLAUDE.md, agent.md, .cursorrules, etc.
clickup-cli agent-config inject AGENT.md   # Or specify any file explicitly
clickup-cli agent-config show              # Preview the block
```

Auto-detection checks for existing files in order: `CLAUDE.md`, `agent.md`, `AGENT.md`, `.cursorrules`, `.github/copilot-instructions.md`. Falls back to creating `CLAUDE.md` if none exist.

The agent then runs CLI commands directly — the full ClickUp API in ~1,000 tokens of instructions.

### Alternative: MCP Server (native tool calls)

For Claude Desktop, Cursor, and other MCP-capable tools that prefer native tool integration. Note: MCP tool schemas consume more tokens in the agent's context than the CLI reference approach.

Generate the MCP config automatically:

```bash
clickup-cli agent-config init --mcp
```

An existing `.mcp.json` keeps its other servers and their values. An existing `clickup-cli` entry that runs the binary directly (its `command` is a `clickup-cli` or `clkup` path and its `args` contain `mcp serve`, possibly after global flags such as `--read-only`) keeps its `args` (such as `--profile read`), `env` and other keys; only `command` is updated to the current binary. Any other `clickup-cli` entry (a `docker`, `npx` or shell wrapper, or a remote `url` server) is left untouched, the file is not rewritten, and `init --mcp` says the entry was not recognised as `clickup-cli mcp serve` so you can edit it by hand if needed. A new `.mcp.json` is created with your umask's default permissions. Otherwise the file is rewritten with sorted keys and standard JSON formatting and replaced by renaming a temp file over it (a symlinked `.mcp.json` is updated at its target). Because of the rename, a `.mcp.json` in a directory you cannot write to is refused, and a hard-linked `.mcp.json` is detached from its other links. `init --mcp` exits 1 without writing anything, not even `.clickup.toml`, if the file cannot be read, is not valid UTF-8 or JSON (for example JSONC with comments or trailing commas), its top level or `mcpServers` is not an object, it is read-only, or it is a dangling symlink. A leading UTF-8 BOM is accepted.

Or add `.mcp.json` to your project root manually:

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

This exposes 156 tools covering 100% of the ClickUp API as native tool calls with token-efficient compact responses. See the [MCP documentation](https://clickup-cli.com/mcp) for full setup.

### Limiting MCP tools

By default `clickup-cli mcp serve` exposes all 156 tools. You can restrict this at startup to shrink the LLM's context and enforce access control. Flags and matching env vars:

| Flag | Env var | Purpose |
| --- | --- | --- |
| `--profile <name>` | `CLICKUP_MCP_PROFILE` | Preset: `all` (default), `read`, `safe` (109 tools: no destructive tools, none that overwrite wholesale, grant access, send data off-host, upload local files or mint credentials, and no access-widening arguments; moving work between containers stays allowed) |
| `--read-only` | `CLICKUP_MCP_READ_ONLY=1` (or `CLICKUP_READ_ONLY=1`) | Alias for `--profile read`; also refuses writes at the HTTP client layer. Because `CLICKUP_READ_ONLY=1` implies it, combining that env var with `--profile all`/`safe` is a startup error |
| `--dry-run` | `CLICKUP_MCP_DRY_RUN=1` | Write tools return the request plan instead of sending it |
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

Filtered tools are rejected at `tools/call` as well as hidden from `tools/list`, so a misbehaving agent can't smuggle a destructive call past the filter. Tool arguments are type-checked against each tool's input schema before anything is sent, and an id-less `tools/call` (a JSON-RPC notification) is never executed. The full `safe` list and the protocol details are in the [MCP documentation](https://clickup-cli.com/mcp).

The raw-request tool `clickup_api` can send any method (a `DELETE`, or a `POST .../merge`), so it is classed destructive: the `read` and `safe` profiles hide it entirely. A narrower `--exclude-tools`/`--exclude-groups` list does not constrain what it can reach; exclude `clickup_api` (or the `api` group) too.

## Configuration

### Config Files

| Level | File | Use case |
|-------|------|----------|
| **Project** | `.clickup.toml` (nearest ancestor) | Per-project token/workspace/output/`[git]` (team repos, CI) |
| **Global** | `~/Library/Application Support/clickup-cli/config.toml` (macOS), `~/.config/clickup-cli/config.toml` (Linux, or `$XDG_CONFIG_HOME/clickup-cli/config.toml`), `%APPDATA%\clickup-cli\config.toml` (Windows) | Personal default |

Create a project-level config:
```bash
clickup-cli agent-config init --token pk_xxx --workspace 12345
```

This creates `.clickup.toml` in the current directory. Add it to `.gitignore` if it contains a token. Project config takes priority over global config key by key: the two files are merged, so a commit-safe project file with only `[defaults] workspace_id` (or `output`, or `[git] enabled = false`) still uses the token from the global config. The `[auth]` section is taken whole from the project file only when it holds a token or keychain marker. `setup` changes only the token and workspace in the global config and keeps everything else; it prints a note when the current directory's `.clickup.toml` overrides the token or workspace it just saved. `[oauth] client_id` is read from the global config only.

A missing config file means "not configured". A config that exists but cannot be read or parsed (permissions, invalid TOML, a directory) is reported with its path and the reason, never silently ignored: `status` shows an `Error:` line, the default output falls back to `table` with a warning, branch detection refuses rather than assume it is enabled (only when the branch names a task), and `mcp serve` warns on stderr and starts with no default workspace. Because the files are merged, an invalid global config also breaks a directory whose `.clickup.toml` holds its own token; fix or remove the file the error names.

### OAuth (bring your own app)

`clickup-cli auth login` supports a BYO ClickUp app using `CLICKUP_OAUTH_CLIENT_ID` and `CLICKUP_OAUTH_CLIENT_SECRET` (`CLICKUP_CLIENT_ID` / `CLICKUP_CLIENT_SECRET` also work; or `--client-id` / `--client-secret`). Register the exact redirect `http://127.0.0.1:53682/callback`; `--redirect-port` changes the port. Use `--no-browser` to print the URL, `--keyring` for opt-in OS storage, `auth status` for the effective identity/kind/source/workspace, and `auth logout` to remove stored credentials. On a terminal, a missing client ID or secret is prompted for (the secret without echo), and `setup --oauth` (or choice 2 in interactive `setup`) runs the same login. After a successful login the client ID, never the secret, is remembered as `[oauth] client_id` in the config, so the next login only needs the secret. No maintainer secret or proxy is shipped.

**Verified live against ClickUp:** the `http://127.0.0.1:53682/callback` redirect is accepted and the exchanged token works. See [authentication and storage](docs/authentication.md) for registration, headless/SSH limitations, keyring build features, logout scope and what has been verified live.

### Token Resolution (highest priority wins)

1. `--token` CLI flag (personal by default; `--token-kind oauth` selects OAuth)
2. `CLICKUP_TOKEN` environment variable (personal)
3. `CLICKUP_OAUTH_TOKEN` environment variable (OAuth)
4. Nearest ancestor `.clickup.toml` with credentials
5. Global config: `~/Library/Application Support/clickup-cli/config.toml` (macOS), `~/.config/clickup-cli/config.toml` (Linux, or `$XDG_CONFIG_HOME/clickup-cli/config.toml`), `%APPDATA%\clickup-cli\config.toml` (Windows)

`[auth] kind = "oauth"` selects OAuth; omitted kind defaults to personal. File storage is default; `storage = "keychain"` explicitly selects the OS keychain and fails if unavailable. Personal tokens send `Authorization: <token>`; OAuth tokens send `Authorization: Bearer <token>`, including uploads and MCP. `CLICKUP_CONFIG` selects a single config path and disables discovery, useful for isolated environments.

### Workspace Resolution

1. `--workspace` CLI flag
2. `CLICKUP_WORKSPACE` environment variable
3. `[defaults] workspace_id` in the nearest `.clickup.toml` (project-level, with or without a token)
4. `[defaults] workspace_id` in the global config (see [Config Files](#config-files) for its path on each OS)

### Check Current Config

```bash
clickup-cli status
```

```
clickup-cli vX.Y.Z

Config:    ~/.config/clickup-cli/config.toml
Token:     pk_abc...wxyz
Workspace: 1234567
```

`Config:` shows the real path for your OS: `~/Library/Application Support/clickup-cli/config.toml` on macOS, `~/.config/clickup-cli/config.toml` on Linux, `%APPDATA%\clickup-cli\config.toml` on Windows.

`Config:` is the file whose credentials are in effect. `Project:` names the nearest `.clickup.toml` when it is not that file: it holds no token, but its workspace, output and `[git]` settings still apply over the global config. A config that exists but cannot be read or parsed is shown on an `Error:` line with a `Hint:` (`setup` is suggested only for a malformed global config; otherwise fix or remove the named file). The token and workspace that would have come from the config then read `(unknown: config unreadable, see Error)` instead of `(not configured)`; a token from `--token` or the environment is still shown masked, and `--workspace` / `CLICKUP_WORKSPACE` still shows.

## Shell Completions

```bash
# Bash
clickup-cli completions bash > ~/.bash_completion.d/clickup-cli

# Zsh
clickup-cli completions zsh > ~/.zfunc/_clickup-cli

# Fish
clickup-cli completions fish > ~/.config/fish/completions/clickup-cli.fish

# PowerShell
clickup-cli completions powershell > clickup-cli.ps1
```

## Output Modes

| Flag | Description |
|------|-------------|
| _(default)_ | Aligned table with essential fields |
| `--output json` | Full API response |
| `--output json-compact` | Default fields as JSON |
| `--output csv` | CSV format |
| `--output tsv` | Tab-separated table columns, untruncated, with `\t` `\n` `\r` `\\` escaped |
| `-q` / `--quiet` | IDs only, one per line (string or numeric) |

Timestamps show in your local timezone: `YYYY-MM-DD HH:MM` in table, csv and tsv, and RFC 3339 with the offset (`2026-03-10T04:00:00+05:30`) in json-compact and MCP output, so agents can convert them back to Unix ms. A bare date appears only when ClickUp marks the value date-only (`<field>_time: false`). `--output json` keeps ClickUp's raw Unix-millisecond value.

Set a default with `CLICKUP_OUTPUT=tsv` or `[defaults] output = "tsv"` in `.clickup.toml` / the global config (`--output` wins over the env var, which wins over config).

## Safety Flags for Agents

| Flag | Description |
|------|-------------|
| `--dry-run` / `CLICKUP_DRY_RUN=1` | Print each write as a JSON line `{method,url,body}` and send nothing; reads still run. Like `--read-only`, it covers ClickUp API requests only, not local file writes and keychain changes (`setup`, `auth logout`, `agent-config init` / `inject`) |
| `--read-only` / `CLICKUP_READ_ONLY=1` | Refuse every write before it is sent (exit 1); reads and the typed `audit-log query` still run (a raw `api POST` is refused even to the audit-log endpoint) |
| `api METHOD PATH [--body JSON] [--query K=V]` | Raw request through the same auth/retry/safety layer |

## Exit Codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | Client error (bad input) — includes CLI usage/parse errors |
| 2 | Auth/permission error (401, 403) |
| 3 | Not found (404) |
| 4 | Rate limited (429) |
| 5 | Server error (5xx) or request timeout (except a write already answered with a 2xx: exit 1, change applied) |

Retries: a GET (and the read-only `audit-log query` POST) is retried up to 3 times with 1/2/4-second backoff after a 5xx or a transport error (refused or dropped connection, or a response body cut off mid-read); a timeout is retried only once, because `--timeout` applies to each attempt. A write is never replayed after a 5xx or once the request may have reached ClickUp; it is retried only when the connection could not be opened (nothing was sent). A 429 is retried once for every method, uploads included, after waiting for `X-RateLimit-Reset` plus one second (1 second without the header); if the reset is more than 60 seconds away (a few seconds of clock-skew slack allowed) the command fails at once with exit 4 and a `Retry after N seconds` hint. A request timeout exits 5; the error status line shows the real 5xx code. Exception: a write ClickUp already answered with a 2xx whose response body then fails or times out exits 1 and says the change was applied (do not repeat it). Under `--output json` or `json-compact`, every stderr line is one JSON object (JSON Lines): retry, pagination and other notes are `{"note": CODE, "message": ...}` or `{"warning": CODE, "message": ...}` with extra fields (for example `{"note":"rate_limited","message":"Rate limited. Waiting 1 second...","status":429,"retry_after_secs":1}` or `{"note":"more_results","message":"...","next":"--page 3"}`), and an error comes last as one line with `error: true`, `message`, `exit_code`, `hint` and, when known, `status`. Table, csv and tsv keep the plain-text lines.

## Related projects

Other community tools in the ClickUp ecosystem — picking the right one depends on your use case:

**CLIs**

- [`triptechtravel/clickup-cli`](https://github.com/triptechtravel/clickup-cli) — Go CLI focused on developer workflows. Auto-detects task IDs from git branch names (`CU-abc123`), tight GitHub PR integration.
- [`dang3r/clickupy`](https://github.com/dang3r/clickupy) — Python CLI + library. Has a FUSE mount mode if you want to browse ClickUp like a filesystem.
- [`code-gorilla-au/clickup-cli`](https://pkg.go.dev/github.com/code-gorilla-au/clickup-cli) — another Go CLI.
- [`techlove/gitclick`](https://github.com/techlove/gitclick) — narrow-scope ClickUp ↔ GitHub PR sync.

**MCP servers**

- [ClickUp's official MCP](https://developer.clickup.com/docs/connect-an-ai-assistant-to-clickups-mcp-server) — hosted, OAuth, curated tool set.
- [`taazkareem/clickup-mcp-server`](https://github.com/taazkareem/clickup-mcp-server), [`hauptsacheNet/clickup-mcp`](https://github.com/hauptsacheNet/clickup-mcp), [`Nazruden/clickup-mcp-server`](https://github.com/Nazruden/clickup-mcp-server) — community-maintained Node/TypeScript MCP servers.

**Where this project fits**

Rust binary, zero runtime dependency, ~130 REST endpoints + 156 MCP tools (100% API coverage), statically linked musl build for Alpine / distroless containers, and token-efficient output tuned for LLM agents. Use this when you want one binary that covers both the CLI and MCP roles without a Node/Python toolchain.

## Star History

<a href="https://www.star-history.com/?repos=nicholasbester%2Fclickup-cli&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=nicholasbester/clickup-cli&type=date&theme=dark&legend=top-left" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=nicholasbester/clickup-cli&type=date&legend=top-left" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=nicholasbester/clickup-cli&type=date&legend=top-left" />
 </picture>
</a>

## License

[Apache-2.0](LICENSE)
