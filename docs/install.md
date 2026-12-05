---
layout: default
title: Installation
description: Install clickup-cli via npm, Homebrew, Cargo, Docker, or prebuilt binaries. Works on macOS, Linux, and Windows.
permalink: /install/
---

# Installation

## Migration from 0.10.x

The `clickup` binary was **removed in 0.11.0**. Installs now ship two binaries instead:

- `clickup-cli` — canonical name (use this in MCP configs, scripts, and CI)
- `clkup` — short alias with identical behaviour, useful for daily typing

If you're upgrading, run `s/clickup /clickup-cli /` in your MCP configs (`.mcp.json`, `claude_desktop_config.json`) and any shell aliases. Or swap to the shorter `clkup` if you prefer.

## npm (any platform with Node.js)

```bash
npm install -g @nick.bester/clickup-cli
```

The postinstall step downloads the release archive for your platform and checks it against SHA-256 hashes shipped inside the npm package (recorded from the release when the package was published) before extracting it; a mismatch aborts the install. On x86_64 musl systems (Alpine) it picks the musl build automatically. There is no arm64 musl build: on arm64 Alpine it installs the glibc build, which needs `apk add gcompat`.

## Homebrew (macOS or Linux)

```bash
brew tap nicholasbester/clickup-cli
brew trust --formula nicholasbester/clickup-cli/clickup-cli
brew install clickup-cli
```

Homebrew 6.0 and later require explicit trust for non-official taps by default. The formula-specific step above trusts only the ClickUp CLI formula, rather than every current and future formula, cask, and external command in the tap. See [Homebrew's Tap Trust documentation](https://docs.brew.sh/Tap-Trust).

Upgrade: `brew upgrade clickup-cli`

Works on Linux too — the tap ships native x86_64 and arm64 Linux binaries.

## macOS / Linux (pre-built binary)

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

### Alpine / musl Linux

For Alpine-based containers (LibreChat, distroless-ish images, minimal Docker layers) use the statically-linked musl build. It has no libc or TLS runtime dependencies and runs on any Linux distribution, not just Alpine.

```sh
curl -L https://github.com/nicholasbester/clickup-cli/releases/latest/download/clickup-linux-x86_64-musl.tar.gz | tar xz
mv clickup-cli clkup /usr/local/bin/
clickup-cli --version       # Should show: clickup-cli {{ site.version }}
```

Every release also publishes `SHA256SUMS` for its archives. To verify a download before installing it, keep the archive on disk instead of piping it to `tar`:

```sh
base=https://github.com/nicholasbester/clickup-cli/releases/latest/download
asset=clickup-linux-x86_64-musl.tar.gz
curl -fLO "$base/$asset"
curl -fLO "$base/SHA256SUMS"
grep " $asset\$" SHA256SUMS | sha256sum -c -      # macOS: shasum -a 256 -c -
tar xzf "$asset"
```

Releases before `SHA256SUMS` was introduced don't have the file.

`SHA256SUMS` comes from the same release as the archive, so it catches a corrupted or truncated download, not a release whose assets were replaced. The npm package is stronger: its hashes are shipped inside the package itself.

Or inside a Dockerfile:

```dockerfile
FROM alpine:3.20
RUN apk add --no-cache curl tar \
    && curl -L https://github.com/nicholasbester/clickup-cli/releases/latest/download/clickup-linux-x86_64-musl.tar.gz \
       | tar xz -C /usr/local/bin/
```

## Arch Linux (AUR)

```bash
yay -S clickup-cli-bin
# or
paru -S clickup-cli-bin
```

`clickup-cli-bin` wraps the prebuilt x86_64 / aarch64 Linux binaries — no Rust toolchain required. Maintained in-sync with every release via GitHub Actions.

## Windows

Download `clickup-windows-x86_64.zip` from the [latest release](https://github.com/nicholasbester/clickup-cli/releases/latest), extract, and add `clickup-cli.exe` (and optionally `clkup.exe`) to your PATH.

## From crates.io

Requires [Rust](https://rustup.rs/) 1.88+:

```bash
cargo install clickup-cli
```

## From source

```bash
git clone https://github.com/nicholasbester/clickup-cli.git
cd clickup-cli
cargo install --path .
```

## Two binaries

Every install method (npm, Homebrew, Cargo, AUR, prebuilt tarballs, Docker) ships **two binaries** with identical behaviour:

- `clickup-cli` — canonical name (use this in scripts, CI, and MCP configs)
- `clkup` — short alias, handy for daily interactive typing

Pick whichever you prefer; both accept the same flags and subcommands. The rest of these docs use `clickup-cli` for clarity, but `clkup` is fully interchangeable.

## Setup

Get a personal API token from ClickUp: **Settings > Apps > API Token**

```bash
# Interactive: choose [1] personal API token (typed without echo) or [2] OAuth app
clickup-cli setup

# Non-interactive (for CI/scripts/agents)
clickup-cli setup --token pk_your_token_here

# OAuth with your own ClickUp app (browser login; see authentication.md)
clickup-cli setup --oauth
```

Config is saved to the global config file: `~/Library/Application Support/clickup-cli/config.toml` (macOS), `~/.config/clickup-cli/config.toml` (Linux, or `$XDG_CONFIG_HOME/clickup-cli/config.toml`), `%APPDATA%\clickup-cli\config.toml` (Windows). Set `CLICKUP_CONFIG=/path/config.toml` to use another file.

## Verify

```bash
clickup-cli --version       # Should show: clickup-cli {{ site.version }}
clickup-cli auth whoami
clickup-cli status          # Offline: config, masked token, auth kind/source, workspace
```

## Shell Completions

```bash
# Bash
clickup-cli completions bash > ~/.bash_completion.d/clickup-cli

# Zsh (add ~/.zfunc to fpath in .zshrc first)
clickup-cli completions zsh > ~/.zfunc/_clickup-cli

# Fish
clickup-cli completions fish > ~/.config/fish/completions/clickup-cli.fish

# PowerShell
clickup-cli completions powershell > clickup-cli.ps1
```

For BYO OAuth, use `clickup-cli auth login`. Read [authentication](../authentication/) for exact redirect registration, optional keychain storage, `--no-default-features` builds, and what has been verified live.

## Project-Level Config

For per-project settings (different workspace, different token), create a `.clickup.toml` in the project root:

```bash
clickup-cli agent-config init --token pk_xxx --workspace 12345
```

This creates:
```toml
[auth]
token = "pk_xxx"

[defaults]
workspace_id = "12345"
```

Project config (`.clickup.toml`) takes priority over global config key by key: the files are merged, so a project file with only `[defaults] workspace_id` (safe to commit) uses the global token with the project workspace, and a project file with only a token keeps the global workspace. `[auth]` comes from the project file only when it holds a token or keychain marker. Add it to `.gitignore` if it contains a token.

A missing config file means "not configured". A config file that exists but cannot be read or parsed is reported with its path and the reason (`status` shows it on an `Error:` line), never silently treated as empty. Because the files are merged, an invalid global config also breaks a directory whose `.clickup.toml` holds its own token.

## Environment Variables

For CI/CD and scripting:

| Variable | Description |
|----------|-------------|
| `CLICKUP_TOKEN` | Personal API token (takes precedence over OAuth env) |
| `CLICKUP_OAUTH_TOKEN` | Raw OAuth access token |
| `CLICKUP_OAUTH_CLIENT_ID` / `CLICKUP_OAUTH_CLIENT_SECRET` | BYO app credentials for `auth login` and `auth oauth-token` (`CLICKUP_CLIENT_ID` / `CLICKUP_CLIENT_SECRET` are accepted too) |
| `CLICKUP_CONFIG` | Explicit config file; disables project/global discovery |
| `CLICKUP_WORKSPACE` | Default workspace ID |

## Resolution Order (highest priority wins)

1. `--flag` CLI argument
2. Environment variable (`CLICKUP_TOKEN`, then `CLICKUP_OAUTH_TOKEN`; `CLICKUP_WORKSPACE` for workspace)
3. Project config (`.clickup.toml`), per key
4. Global config (`~/Library/Application Support/clickup-cli/config.toml` (macOS), `~/.config/clickup-cli/config.toml` (Linux, or `$XDG_CONFIG_HOME/clickup-cli/config.toml`), `%APPDATA%\clickup-cli\config.toml` (Windows))

## AI Agent Setup

The CLI is LLM-agnostic. Inject the command reference into whichever agent instruction file your project uses:

```bash
clickup-cli agent-config inject              # Auto-detects existing file
clickup-cli agent-config inject CLAUDE.md    # Claude Code
clickup-cli agent-config inject agent.md     # Generic
clickup-cli agent-config inject .cursorrules # Cursor
```

Auto-detection checks: `CLAUDE.md`, `agent.md`, `AGENT.md`, `.cursorrules`, `.github/copilot-instructions.md`

[← Home](.)  ·  [Command Reference →](commands)  ·  [MCP Server →](mcp)
