---
layout: default
title: Authentication
description: Personal tokens and bring-your-own-app OAuth for clickup-cli.
permalink: /authentication/
---

# Authentication

Personal-token setup remains available:

```bash
clickup-cli setup --token pk_your_token
```

## Bring your own OAuth app

A ClickUp Workspace owner or admin creates the app: avatar > **Settings > Apps**, then under **OAuth apps** click **Create**. Register exactly `http://127.0.0.1:53682/callback` as the redirect URL (ClickUp accepts this loopback URL; verified live), then supply that app's client ID and secret.

If the **OAuth apps** section has no **Create** button, you are not an owner or admin of the workspace you are viewing. Switch to a workspace you own, or create a free one. An app's client ID and secret work in every workspace, so you can still authorize it against your team's workspace at login. The CLI does not bundle a maintainer secret or use a hosted exchange proxy. Prefer secret injection through your shell's secret manager rather than typing a secret into shell history.

```bash
# Supply these through your environment; values below are placeholders.
export CLICKUP_OAUTH_CLIENT_ID='your-app-id'
export CLICKUP_OAUTH_CLIENT_SECRET='your-app-secret'
# CLICKUP_CLIENT_ID / CLICKUP_CLIENT_SECRET are accepted too (the OAUTH_ names win).
clickup-cli auth login
clickup-cli auth login --no-browser
clickup-cli auth login --keyring
clickup-cli auth status
clickup-cli auth logout
```

On a terminal (stdin and stderr both TTYs), `auth login` and `setup --oauth` prompt for whatever is missing, after the `--dry-run` / `--read-only` refusal and before binding the port: one line of guidance (register an app in Settings > Apps with the redirect URL), then `ClickUp OAuth app client ID: ` (echoed) and `Client secret: ` (not echoed, never logged or saved). Echo is switched off before the secret prompt is printed, so a secret typed or pasted the moment the prompt appears is not shown. The client ID prompt does echo: if you paste the ID and the secret together there, the secret is shown on screen. Paste them separately, or supply the secret through `CLICKUP_OAUTH_CLIENT_SECRET` or `auth login --client-secret @path` / `@-`. If the terminal cannot read hidden input (for example Git Bash/mintty on Windows, which is not a Windows console and so is treated as non-interactive), login stops with exit 1 and names these alternatives; personal-token `setup` points to `setup --token` or `CLICKUP_TOKEN`. An empty answer is a usage error (exit 1) naming the environment variables. Without a terminal there is no prompt: login fails at once with the bring-your-own-app error above, so scripts never hang.

Interactive `setup` asks `Authenticate with: [1] Personal API token (pk_…) [2] OAuth app (browser login)`; choice 2, like `setup --oauth`, runs this login with default options. `setup --no-browser` prints the authorization URL instead of opening a browser on that path (a usage error with `--token`). `setup` takes no app-credential flags; use `auth login` for `--client-id`, `--client-secret`, `--keyring`, `--redirect-port` and `--login-timeout`.

### Remembered client ID

After a successful login the app's client ID is saved as `[oauth] client_id` in the same config file as the token, so the next login needs only the secret. The client secret is never written to any file. The client ID is resolved in this order: `--client-id`, `CLICKUP_OAUTH_CLIENT_ID`, `CLICKUP_CLIENT_ID`, the saved `[oauth] client_id`, then the prompt. `auth status` is unchanged; `status` shows the saved client ID when there is one. The client ID is not a credential, so `auth logout` and personal-token `setup` keep it; to forget it, delete the `[oauth]` section from the config:

```toml
[oauth]
client_id = "your-app-id"
```

`--client-id` and `--client-secret` are also supported, but command-line secrets can appear in process listings and shell history; `--client-secret @path` (read from a file) or `--client-secret @-` (stdin) avoids that, as for `auth oauth-token`. `@-` uses up stdin, so on an account with several workspaces also pass `--workspace ID` (or set `CLICKUP_WORKSPACE`): otherwise the workspace prompt finds stdin closed and login stops with "No workspace selected" after the code has been spent. The client secret and authorization codes are never saved in config (only the client ID, as above). Login validates the user, fetches authorized workspaces, and prompts for a default if several exist. Pass `--workspace ID` to select one without prompting. Credentials are saved only after these steps succeed.

`auth login` is refused up front under `--dry-run` or `--read-only` (and `CLICKUP_DRY_RUN` / `CLICKUP_READ_ONLY`), before it binds the port or opens the browser: the flow ends by spending a single-use authorization code and saving a token, so there is nothing to preview or run read-only.

Login reads the existing config to keep your other settings. A config that is not valid TOML is copied to `<config>.bak` (owner-only), reported and replaced rather than blocking login (the same applies to `setup`); any OS keychain entry it referenced is left in place. Other read errors, such as permission denied, stop login with an error. The default workspace is `--workspace`, then `CLICKUP_WORKSPACE`, then the saved default if this token can still access it; otherwise login prompts when there are several.

The callback listener waits until `--login-timeout` for the request carrying this login's `state`. Other requests (a wrong state, another path, an OPTIONS preflight, an oversized or idle connection, each limited to 5 seconds and 8 KiB) get a 400 or are dropped, and the listener keeps waiting. A redirect with the right state and `error=` ends the login.

If the API base URL (`CLICKUP_API_URL`) points to a scheme, host or port other than `https://api.clickup.com`, `auth login` and `auth oauth-token` print a warning naming that origin, since it will receive the client secret. A failed exchange reports ClickUp's HTTP status and exits like other API errors (2 for 401/403, 4 for 429, 5 for 5xx, else 1); the hint is to authorize again, because a code is single-use. An explicitly empty `--client-id` or `--client-secret` is an error rather than a fallback to the environment.

If you already hold an authorization code (for example from your own redirect handler), `clickup-cli auth oauth-token --client-id ID --client-secret S --code C` exchanges it and prints the access token without saving anything. It is the same exchange `auth login` and the MCP `clickup_auth_oauth_token` tool use: one `POST /v2/oauth/token` with a JSON body and no `Authorization` header, never retried (a code is single-use), never following redirects (a redirect could resend the secret elsewhere), with a 64 KiB response cap and errors that report only the HTTP status (a provider error body could echo the secret or code). `--read-only` refuses it; `--dry-run` prints the request with `client_secret` and `code` redacted and sends nothing.

The browser must reach the loopback listener on the machine running the CLI. `--no-browser` prints the URL; it is not device authorization or polling. For SSH, arrange a loopback tunnel yourself or authorize on the same machine. `--redirect-port PORT` changes the redirect URL: register the exact emitted URL, including port and `/callback`. Port `0` is experimental and selects a random port; provider acceptance of arbitrary ports is unverified. A busy port fails with instructions instead of silently changing your registered URL. `--login-timeout` bounds the callback wait (180 seconds by default, maximum 600); `--timeout` bounds token exchange and API calls.

**Live verification (2026-12-03):** a real round trip against ClickUp succeeded. ClickUp accepted `http://127.0.0.1:53682/callback` as the app's redirect URL, the consent page redirected back to the loopback listener, the code exchange returned a usable `access_token`, and `auth status`, `workspace list` and `space list` then worked with that token sent as `Authorization: Bearer …`. ClickUp also accepted the same OAuth token sent bare, so the Bearer prefix follows the documented form rather than being strictly required today. Not yet verified live: other `--redirect-port` values, `--keyring` storage on Windows and Linux, and `--no-browser`. ClickUp warns that non-SSL redirects may become unsupported. See the current [authentication guide](https://developer.clickup.com/docs/authentication) and [token endpoint](https://developer.clickup.com/reference/getaccesstoken). The latter accepts JSON or form bodies; this implementation sends JSON and accepts a nonempty `access_token`, with absent or Bearer `token_type`. It does not implement refresh or expiry assumptions beyond that documented flow.

## Token kind and precedence

Both the CLI and MCP resolve credentials in this order:

1. `--token TOKEN` (personal by default; pair with `--token-kind oauth` for OAuth).
2. Nonempty `CLICKUP_TOKEN` (personal).
3. Nonempty `CLICKUP_OAUTH_TOKEN` (OAuth).
4. The nearest ancestor `.clickup.toml` with credentials, otherwise global config. A token-less `.clickup.toml` still supplies its workspace, output and `[git]` settings on top of the global config.

The nearest project config's auth section uses its `storage` selector: `file` (default) reads the file token, while `keychain` reads only the keychain record. A missing or locked selected keychain fails; there is no fallback to another token. Token kind is explicit, never inferred from a token prefix. Old configurations default to personal/file.

Personal tokens send `Authorization: <token>`; OAuth sends `Authorization: Bearer <token>`, including attachments. Supply only the raw token, without `Bearer `. This follows ClickUp's [authentication contract](https://developer.clickup.com/docs/authentication).

```toml
[auth]
token = "your-raw-oauth-access-token"
kind = "oauth"
storage = "file"

[defaults]
workspace_id = "12345"
```

Login writes global config and preserves unrelated settings. An existing project token or flag/environment token may still override it. `CLICKUP_CONFIG=/absolute/path/config.toml` selects one explicit file for reads and writes and disables ancestor/global discovery, useful for isolated environments. Otherwise the global location comes from the OS config directory (`~/Library/Application Support/clickup-cli/config.toml` on macOS, `$XDG_CONFIG_HOME/clickup-cli/config.toml` or `~/.config/clickup-cli/config.toml` on Linux, and `%APPDATA%\clickup-cli\config.toml` (the roaming AppData directory) on Windows).

`auth status` calls ClickUp and reports the effective identity, token kind, source and configured workspace. It never prints a token. `status` is an offline configuration summary: it shows a masked token (prefix and suffix only) for flag, environment and file tokens, says a keychain token is in the OS keychain without reading it, and does not claim the token is valid. A revoked OAuth token returns an authentication error with re-login guidance.

## Storage and logout

`--dry-run` and `--read-only` cover ClickUp API requests only. Local file writes and keychain changes still happen: `setup`, `auth logout` (including deleting a keychain entry) and `agent-config init` / `inject`. `auth login` is the exception: it is refused under either flag.

File storage is plaintext by default. Writes use atomic replacement and private file permissions (0600 on Unix); Windows inherits the destination directory's ACL, so use a private user directory. Keep credential files out of source control and backups you share. A symlinked config (for example from a dotfile manager) stays a symlink: its target file is replaced, not the link.

`--keyring` selects the OS keychain (`clickup-cli` service, `default` account). The keychain record includes the token and kind; the file contains only kind/storage metadata. There is one shared keychain account per OS user, not a multi-profile vault. Replacing it affects other configs pointing to that account. Locked/unavailable keychains fail without writing plaintext. Switching that config back to file storage removes its keychain credential.

The `keyring` Cargo feature is compiled by default, but no keychain connection is made unless selected in config or with `--keyring`. Backends are macOS Keychain, Windows Credential Manager, and Linux Secret Service via pure Rust D-Bus/crypto (no libsecret or OpenSSL build dependency). Linux keychain storage still needs a running, unlocked Secret Service. Headless builds can use `cargo build --no-default-features`; `--keyring` then gives an actionable error. Cargo defaults cannot vary by platform, so compilation is default-on everywhere, with storage opt-in everywhere. Native OS/WSL browser and keychain acceptance require separate platform testing.

`auth logout` clears auth fields in the nearest project and global configs (or only `CLICKUP_CONFIG` when set), and deletes a keychain credential when one of those configs selects it. Defaults and git settings remain. It does not search unrelated projects, unset environment variables, remove shell history, or revoke server-side access. Revoke app access in ClickUp Settings > Apps separately. If keychain deletion fails, the storage marker is retained so you can unlock the store and retry; the error names the file, and removing `storage = "keychain"` from it gives up on the keychain entry instead. Switching a keychain config to file storage (`setup`, or `auth login` without `--keyring`) only warns if the old keychain entry cannot be removed. `auth logout` skips config files that hold no credentials and leaves them unchanged. It keeps `[oauth] client_id` (not a credential); delete that section to remove it. Config save failures after a keychain deletion are reported; retry logout to clear the remaining marker.

MCP inherits these credentials for the server process. Per-request/multi-tenant credentials, a maintainer-hosted app, token refresh, and automatic server-side revocation are outside this implementation.
