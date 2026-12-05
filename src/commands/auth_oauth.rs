//! BYO-app authorization code flow. The authorize URL is fixed. The code
//! exchange goes through `ClickUpClient::oauth_token_exchange`, shared with
//! `auth oauth-token` and MCP `clickup_auth_oauth_token`, so it uses the same
//! API base URL as every other request (overridable only by the
//! `CLICKUP_API_URL` test seam, which already governs authenticated calls).
use crate::auth_token::{AuthToken, TokenKind};
use crate::client::ClickUpClient;
use crate::config::{Config, TokenStorage};
use crate::credentials::{save_token, CredentialStore, SystemKeychain};
use crate::error::CliError;
use crate::Cli;
use clap::Args;
use rand::{rngs::SysRng, TryRng};
use serde::Deserialize;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

const AUTHORIZE_URL: &str = "https://app.clickup.com/api";
const MAX_HEADERS: usize = 8192;

#[derive(Args)]
pub struct LoginArgs {
    /// BYO app client ID (or CLICKUP_OAUTH_CLIENT_ID)
    #[arg(long)]
    pub client_id: Option<String>,
    /// BYO app secret (@path / @- read it from a file / stdin; or set
    /// CLICKUP_OAUTH_CLIENT_SECRET) to keep it out of shell history
    #[arg(long, value_parser = crate::input::resolve_value_arg)]
    pub client_secret: Option<String>,
    /// Print the URL without opening a browser (callback still needs this machine)
    #[arg(long)]
    pub no_browser: bool,
    /// Store the token in the OS keychain; fail rather than fall back to plaintext
    #[arg(long)]
    pub keyring: bool,
    /// Register http://127.0.0.1:PORT/callback in your app. 0 requests an ephemeral port.
    #[arg(long, default_value_t = 53682)]
    pub redirect_port: u16,
    /// Maximum wait for the browser callback, in seconds
    #[arg(long, default_value_t = 180, value_parser = clap::value_parser!(u64).range(1..=600))]
    pub login_timeout: u64,
}

// Login/callback failures are not config problems: exit 1 without the
// "run setup / auth login" hint that ConfigError carries.
fn error(message: impl Into<String>) -> CliError {
    CliError::ClientError {
        message: message.into(),
        status: 0,
    }
}

/// The flag's value, else the first non-empty env var. An explicitly empty
/// flag is a usage error rather than a silent fallback to the environment.
pub(crate) fn app_credential(
    flag: Option<String>,
    flag_name: &str,
    env: &[&str],
) -> Result<Option<String>, CliError> {
    app_credential_from(flag, flag_name, env, &process_env)
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// [`app_credential`] with the environment injected (tests).
fn app_credential_from(
    flag: Option<String>,
    flag_name: &str,
    env: &[&str],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<String>, CliError> {
    if let Some(value) = flag {
        if value.trim().is_empty() {
            return Err(error(format!("{} must not be empty", flag_name)));
        }
        return Ok(Some(value));
    }
    Ok(env
        .iter()
        .filter_map(|name| lookup(name))
        .find(|value| !value.trim().is_empty()))
}

/// Env vars for the OAuth app's client ID / secret, in precedence order.
pub(crate) const CLIENT_ID_ENV: &[&str] = &["CLICKUP_OAUTH_CLIENT_ID", "CLICKUP_CLIENT_ID"];
pub(crate) const CLIENT_SECRET_ENV: &[&str] =
    &["CLICKUP_OAUTH_CLIENT_SECRET", "CLICKUP_CLIENT_SECRET"];

/// The existing config as read by login/setup, before anything is changed.
pub(crate) struct ExistingConfig {
    /// The config to build on (empty when the file is missing or malformed).
    pub config: Config,
    /// Set when the file is not valid TOML (or not UTF-8): it will be backed
    /// up and replaced by `replace_malformed`, once the new credentials have
    /// been validated.
    pub malformed: Option<String>,
}

/// Read the existing config so login/setup can keep its other settings and
/// see a keychain marker, with no side effects. A missing file means
/// "nothing to keep". A malformed file is reported in `malformed` so it can
/// be repaired later. Any other error (permission denied, a directory, a
/// dangling symlink, ...) is returned, so it fails before any network call.
pub(crate) fn read_existing_config(path: &std::path::Path) -> Result<ExistingConfig, CliError> {
    match Config::load_if_exists(path) {
        Ok(config) => Ok(ExistingConfig {
            config: config.unwrap_or_default(),
            malformed: None,
        }),
        Err(CliError::ConfigFile {
            message,
            malformed: true,
            ..
        }) => Ok(ExistingConfig {
            config: Config::default(),
            malformed: Some(message),
        }),
        // Unreadable, a directory, a dangling symlink: not ours to replace.
        Err(e) => Err(e),
    }
}

/// Copy a malformed config to `<path>.bak` and say it will be replaced. Call
/// only after the new credentials were validated, just before saving.
pub(crate) fn replace_malformed(path: &std::path::Path, message: &str) -> Result<(), CliError> {
    let backup = backup_path(path);
    write_backup(path, &backup)?;
    crate::output::warning(
        "config_replaced",
        &format!(
            "warning: {}. A copy was saved to {} and the config will be replaced. Any OS keychain entry it referenced is left in place.",
            message,
            backup.display()
        ),
        serde_json::json!({
            "path": path.display().to_string(),
            "backup": backup.display().to_string(),
        }),
    );
    Ok(())
}

/// `read_existing_config` followed at once by `replace_malformed`.
#[cfg(test)]
pub(crate) fn load_existing_config(path: &std::path::Path) -> Result<Config, CliError> {
    let existing = read_existing_config(path)?;
    if let Some(message) = &existing.malformed {
        replace_malformed(path, message)?;
    }
    Ok(existing.config)
}

fn backup_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    std::path::PathBuf::from(name)
}

/// Copy `path` to `backup` atomically with owner-only permissions (the file
/// may hold a token).
fn write_backup(path: &std::path::Path, backup: &std::path::Path) -> Result<(), CliError> {
    use std::io::Write;
    let bytes = std::fs::read(path)?;
    let parent = backup
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    // NamedTempFile is created 0600 on Unix.
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(backup)
        .map_err(|e| CliError::IoError(e.error))?;
    Ok(())
}

/// Options of the browser login. `auth login` maps its flags here; `setup`
/// (choice 2, or `setup --oauth`) uses the defaults plus `--no-browser`.
#[derive(Clone)]
pub struct LoginOptions {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub no_browser: bool,
    pub keyring: bool,
    pub redirect_port: u16,
    pub login_timeout: u64,
}

pub const DEFAULT_REDIRECT_PORT: u16 = 53682;
pub const DEFAULT_LOGIN_TIMEOUT: u64 = 180;

impl Default for LoginOptions {
    fn default() -> Self {
        Self {
            client_id: None,
            client_secret: None,
            no_browser: false,
            keyring: false,
            redirect_port: DEFAULT_REDIRECT_PORT,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
        }
    }
}

// Hand-written so a stray `{:?}` never prints the client secret.
impl std::fmt::Debug for LoginOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginOptions")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("no_browser", &self.no_browser)
            .field("keyring", &self.keyring)
            .field("redirect_port", &self.redirect_port)
            .field("login_timeout", &self.login_timeout)
            .finish()
    }
}

impl From<LoginArgs> for LoginOptions {
    fn from(args: LoginArgs) -> Self {
        Self {
            client_id: args.client_id,
            client_secret: args.client_secret,
            no_browser: args.no_browser,
            keyring: args.keyring,
            redirect_port: args.redirect_port,
            login_timeout: args.login_timeout,
        }
    }
}

pub async fn login(args: LoginArgs, cli: &Cli) -> Result<(), CliError> {
    run_login(args.into(), cli, &mut super::prompt::TerminalPrompter).await
}

/// `auth login` and `setup` (OAuth) share this refusal: the flow spends a
/// single-use code and saves a token, so it cannot be previewed or run
/// read-only. Checked before prompting, binding the port or opening the browser.
pub(crate) fn refuse_under_safety_modes(cli: &Cli) -> Result<(), CliError> {
    if cli.dry_run || cli.read_only {
        return Err(error(
            "auth login is refused under --dry-run / --read-only (CLICKUP_DRY_RUN / CLICKUP_READ_ONLY), as is setup --oauth: it spends a single-use authorization code and saves a token. Use 'clickup-cli --dry-run auth oauth-token ...' to preview the exchange request.",
        ));
    }
    Ok(())
}

fn byo_app_error(port: u16) -> CliError {
    error(format!("Bring your own ClickUp OAuth app: a Workspace owner/admin must open Settings > Apps > OAuth apps > Create (in a workspace they own or administer) and register http://127.0.0.1:{}/callback (matching --redirect-port). Set CLICKUP_OAUTH_CLIENT_ID and CLICKUP_OAUTH_CLIENT_SECRET (CLICKUP_CLIENT_ID / CLICKUP_CLIENT_SECRET also work), or pass --client-id and --client-secret. No maintainer app or secret is bundled. See https://developer.clickup.com/docs/authentication", port))
}

/// Client ID and secret from flags and env; for the ID, then the saved
/// `[oauth] client_id`. Never prompts. Missing values stay `None`.
pub(crate) fn app_credentials_without_prompt(
    opts: &LoginOptions,
    saved_client_id: Option<String>,
) -> Result<(Option<String>, Option<String>), CliError> {
    app_credentials_from(opts, saved_client_id, &process_env)
}

fn app_credentials_from(
    opts: &LoginOptions,
    saved_client_id: Option<String>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(Option<String>, Option<String>), CliError> {
    let client_id =
        app_credential_from(opts.client_id.clone(), "--client-id", CLIENT_ID_ENV, lookup)?
            .or(saved_client_id);
    let secret = app_credential_from(
        opts.client_secret.clone(),
        "--client-secret",
        CLIENT_SECRET_ENV,
        lookup,
    )?;
    Ok((client_id, secret))
}

/// Ask for whatever is still missing (terminal only): the client ID with
/// echo, the secret without. One line of guidance first. Empty answers are
/// usage errors that name the env vars.
pub(crate) fn prompt_missing_app_credentials(
    client_id: Option<String>,
    secret: Option<String>,
    port: u16,
    prompter: &mut dyn super::prompt::Prompter,
) -> Result<(String, String), CliError> {
    if let (Some(id), Some(secret)) = (&client_id, &secret) {
        return Ok((id.clone(), secret.clone()));
    }
    let redirect = if port == 0 {
        "the http://127.0.0.1:PORT/callback URL printed below".to_string()
    } else {
        format!("http://127.0.0.1:{}/callback", port)
    };
    prompter.note(&format!(
        "Register an OAuth app in ClickUp (Settings > Apps > OAuth apps; Workspace owner/admin) with redirect URL {}, then enter its credentials.",
        redirect
    ));
    let client_id = match client_id {
        Some(id) => id,
        None => {
            let id = prompter.ask("ClickUp OAuth app client ID: ")?;
            if id.is_empty() {
                return Err(error(
                    "No client ID entered. Enter one, pass --client-id, or set CLICKUP_OAUTH_CLIENT_ID (or CLICKUP_CLIENT_ID)",
                ));
            }
            id
        }
    };
    let secret = match secret {
        Some(secret) => secret,
        None => {
            let secret = prompter.ask_hidden("Client secret: ").map_err(|e| {
                super::prompt::hidden_input_failed(
                    e,
                    "set CLICKUP_OAUTH_CLIENT_SECRET, or use auth login --client-secret @path / @-",
                )
            })?;
            if secret.is_empty() {
                return Err(error(
                    "No client secret entered. Enter one, pass --client-secret (@path / @- also work), or set CLICKUP_OAUTH_CLIENT_SECRET (or CLICKUP_CLIENT_SECRET)",
                ));
            }
            secret
        }
    };
    Ok((client_id, secret))
}

/// The one browser-login flow behind `auth login` and `setup` (OAuth).
pub(crate) async fn run_login(
    args: LoginOptions,
    cli: &Cli,
    prompter: &mut dyn super::prompt::Prompter,
) -> Result<(), CliError> {
    let path = Config::config_path()?;
    // Peek at the saved client ID before the safety refusal; the full read
    // (read_existing_config) runs after it.
    let saved_client_id = Config::load_from(&path)
        .ok()
        .and_then(|config| config.oauth.saved_client_id());
    let (client_id, secret) = app_credentials_without_prompt(&args, saved_client_id)?;
    let complete = client_id.is_some() && secret.is_some();
    if !complete && !prompter.interactive() {
        return Err(byo_app_error(args.redirect_port));
    }
    if cli.timeout == 0 {
        return Err(error("OAuth HTTP --timeout must be greater than zero"));
    }
    refuse_under_safety_modes(cli)?;
    let (client_id, secret) =
        prompt_missing_app_credentials(client_id, secret, args.redirect_port, prompter)?;
    let existing = read_existing_config(&path)?;
    let mut config = existing.config;
    // Probe explicitly selected keychain before requesting consent. No lookup for file users.
    if args.keyring {
        SystemKeychain.get()?;
    }
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, args.redirect_port)).await
        .map_err(|_| error("Could not bind OAuth loopback port. Stop the other listener or select another --redirect-port and register that exact redirect URL in ClickUp."))?;
    let redirect = format!(
        "http://127.0.0.1:{}/callback",
        listener.local_addr()?.port()
    );
    let state = generate_state()?;
    let url = authorization_url(&client_id, &redirect, &state)?;
    crate::output::note(
        "authorize_url",
        &format!("Authorize this app in your browser:\n{url}"),
        serde_json::json!({ "url": url.as_str() }),
    );
    crate::output::note(
        "waiting_for_callback",
        &format!(
            "Waiting up to {} second{} on {redirect}",
            args.login_timeout,
            if args.login_timeout == 1 { "" } else { "s" }
        ),
        serde_json::json!({ "timeout_secs": args.login_timeout, "redirect_uri": redirect }),
    );
    if !args.no_browser && open::that_detached(url.as_str()).is_err() {
        crate::output::warning(
            "browser_open_failed",
            "Could not open browser. Copy the URL above into a browser on this machine.",
            serde_json::Value::Null,
        );
    }
    let code = receive_callback(listener, &state, Duration::from_secs(args.login_timeout)).await?;
    let token = exchange_token(
        &ClickUpClient::unauthenticated_from_cli(cli)?,
        &client_id,
        &secret,
        &code,
    )
    .await?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    // --workspace, then CLICKUP_WORKSPACE, must be authorized; the saved
    // default is reused only if it still is. Prompt only otherwise.
    let preferred = crate::commands::setup::preferred_workspace(cli);
    let fallback = config.defaults.workspace_id.clone();
    // Remember the app's client ID (never the secret) so a later login only
    // needs the secret.
    config.oauth.client_id = Some(client_id.clone());
    finish_login(
        &client,
        preferred.as_deref(),
        fallback.as_deref(),
        &mut config,
        existing.malformed.as_deref(),
        &path,
        token,
        if args.keyring {
            TokenStorage::Keychain
        } else {
            TokenStorage::File
        },
        &SystemKeychain,
    )
    .await?;
    crate::output::note(
        "oauth_saved",
        &format!(
            "OAuth credentials saved to {}{}",
            path.display(),
            if args.keyring {
                " (token in OS keychain)"
            } else {
                " (plaintext token; keep this file private)"
            }
        ),
        serde_json::json!({
            "path": path.display().to_string(),
            "storage": if args.keyring { "keychain" } else { "file" },
        }),
    );
    crate::output::note(
        "override_hint",
        "Flag/environment tokens and ancestor .clickup.toml credentials may override this login. Use clickup-cli auth status to check the effective identity.",
        serde_json::Value::Null,
    );
    crate::commands::setup::project_override_notice(
        config.defaults.workspace_id.as_deref().unwrap_or_default(),
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn finish_login(
    client: &ClickUpClient,
    preferred: Option<&str>,
    fallback: Option<&str>,
    config: &mut Config,
    malformed: Option<&str>,
    path: &std::path::Path,
    token: AuthToken,
    storage: TokenStorage,
    store: &dyn CredentialStore,
) -> Result<(), CliError> {
    config.defaults.workspace_id =
        Some(super::setup::validate_and_select_workspace(client, preferred, fallback).await?);
    // Validated: only now back up and replace a malformed config.
    if let Some(message) = malformed {
        replace_malformed(path, message)?;
    }
    save_token(config, path, token, storage, store)
}

fn generate_state() -> Result<String, CliError> {
    generate_state_with(|bytes| SysRng.try_fill_bytes(bytes))
}

// Keep entropy failure testable without replacing the production OS source.
fn generate_state_with<E>(
    fill: impl FnOnce(&mut [u8; 32]) -> Result<(), E>,
) -> Result<String, CliError> {
    let mut bytes = [0u8; 32];
    fill(&mut bytes).map_err(|_| error("Operating system random source unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn authorization_url(client_id: &str, redirect: &str, state: &str) -> Result<Url, CliError> {
    let mut url = Url::parse(AUTHORIZE_URL).map_err(|_| error("Invalid authorization endpoint"))?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", client_id),
        ("redirect_uri", redirect),
        ("state", state),
    ]);
    Ok(url)
}

/// Per-connection limits: a slow or idle socket cannot hold the login.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
/// Connections handled at once; further ones are closed until a slot frees.
const MAX_CONNECTIONS: usize = 32;
/// Back-off after a failed accept (e.g. EMFILE) so the loop cannot spin.
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);

/// Wait for the browser redirect until `timeout`. Every connection is
/// handled on its own task with its own 5 s / 8 KiB limits, so a stray
/// request (wrong path or state, a favicon fetch, an OPTIONS preflight) or
/// an idle pre-connected socket gets a 400 or is dropped, and the listener
/// keeps waiting. Only a request carrying the expected `state` ends the wait,
/// with its code or with its `error=` result.
async fn receive_callback(
    listener: TcpListener,
    state: &str,
    timeout: Duration,
) -> Result<String, CliError> {
    let port = listener.local_addr()?.port();
    let (done, mut outcome) = tokio::sync::mpsc::channel::<Result<String, CliError>>(1);
    let mut connections = tokio::task::JoinSet::new();
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        // Reap finished connection tasks so the set only holds live ones.
        while connections.try_join_next().is_some() {}
        tokio::select! {
            _ = &mut deadline => {
                return Err(error("OAuth login timed out; no credentials saved. Run clickup-cli auth login to retry."));
            }
            Some(result) = outcome.recv() => return result,
            accepted = listener.accept() => {
                let (mut stream, peer) = match accepted {
                    Ok(accepted) => accepted,
                    Err(_) => {
                        // Persistent errors (EMFILE) would otherwise spin.
                        tokio::time::sleep(ACCEPT_ERROR_BACKOFF).await;
                        continue;
                    }
                };
                while connections.try_join_next().is_some() {}
                if !peer.ip().is_loopback() || connections.len() >= MAX_CONNECTIONS {
                    // Dropping the stream closes it; the browser can retry.
                    continue;
                }
                let state = state.to_string();
                let done = done.clone();
                connections.spawn(async move {
                    let parsed = tokio::time::timeout(
                        CONNECTION_TIMEOUT,
                        read_callback(&mut stream, &state, port),
                    )
                    .await;
                    // Timed out or unreadable: drop the socket and keep listening.
                    let Ok(parsed) = parsed else { return };
                    let (status, body) = match &parsed {
                        Ok(Ok(_)) => ("200 OK", "Authorization received. Return to the terminal to finish login. You may close this tab."),
                        Ok(Err(_)) => ("400 Bad Request", "Authorization failed. Return to the terminal for details."),
                        Err(_) => ("400 Bad Request", "Not an OAuth callback for this login."),
                    };
                    let reply = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'\r\nReferrer-Policy: no-referrer\r\n\r\n{body}", body.len());
                    // A browser disconnect must not turn a verified code into an unbounded wait.
                    let _ = tokio::time::timeout(Duration::from_secs(1), stream.write_all(reply.as_bytes())).await;
                    if let Ok(result) = parsed {
                        let _ = done.send(result).await;
                    }
                });
            }
        }
    }
}

/// Read one request. `Err` rejects this connection only; `Ok` is the login's
/// outcome (the request carried the expected state).
async fn read_callback(
    stream: &mut TcpStream,
    state: &str,
    port: u16,
) -> Result<Result<String, CliError>, CliError> {
    let mut data = Vec::with_capacity(MAX_HEADERS);
    loop {
        let mut chunk = [0u8; 1024];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(error("Incomplete OAuth callback"));
        }
        if data.len() + n > MAX_HEADERS {
            return Err(error("OAuth callback headers too large"));
        }
        data.extend_from_slice(&chunk[..n]);
        if data.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    classify_callback(&data, state, port)
}

/// Constant-time comparison, so response timing does not reveal how much of
/// a guessed state matched.
fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `classify_callback` flattened to one result: the code, or why this
/// request did not yield one (used by the parser tests).
#[cfg(test)]
fn parse_callback(data: &[u8], state: &str, port: u16) -> Result<String, CliError> {
    classify_callback(data, state, port)?
}

/// Outer `Err`: not this login's callback (reject and keep listening).
/// Inner result: the login's outcome (expected state present).
fn classify_callback(
    data: &[u8],
    state: &str,
    port: u16,
) -> Result<Result<String, CliError>, CliError> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut request = httparse::Request::new(&mut headers);
    let parsed = request
        .parse(data)
        .map_err(|_| error("Malformed OAuth callback HTTP request"))?;
    if parsed != httparse::Status::Complete(data.len())
        || request.method != Some("GET")
        || request.version != Some(1)
    {
        return Err(error("OAuth callback requires HTTP/1.1 GET"));
    }
    let hosts: Vec<_> = request
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("host"))
        .collect();
    if hosts.len() != 1 || hosts[0].value != format!("127.0.0.1:{port}").as_bytes() {
        return Err(error("Invalid OAuth callback host"));
    }
    if request.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("transfer-encoding")
            || (h.name.eq_ignore_ascii_case("content-length") && h.value != b"0")
    }) {
        return Err(error("OAuth callback must not contain a request body"));
    }
    let target = request.path.ok_or_else(|| error("Missing callback path"))?;
    if !target.starts_with("/callback?") || target.contains('#') {
        return Err(error("Unexpected OAuth callback path"));
    }
    let query = &target["/callback?".len()..];
    let bytes = query.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'%'
            && (i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit())
        {
            return Err(error("Invalid callback query encoding"));
        }
    }
    let mut values = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(bytes) {
        if values
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Err(error("Duplicate OAuth callback parameter"));
        }
    }
    if !values
        .get("state")
        .is_some_and(|value| same_secret(value, state))
    {
        return Err(error("OAuth state mismatch; no credentials saved"));
    }
    // From here the request is this login's redirect: its result is final.
    if values.contains_key("error") {
        return Ok(Err(error(
            "OAuth authorization was denied or failed; no credentials saved",
        )));
    }
    let Some(code) = values.remove("code") else {
        return Ok(Err(error("OAuth callback has no authorization code")));
    };
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_graphic()) {
        return Ok(Err(error("Invalid OAuth authorization code")));
    }
    Ok(Ok(code))
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    // Public docs do not guarantee token_type is present. Accept absent or Bearer only.
    token_type: Option<String>,
}

/// Exchange the code (via the shared client path) and validate the response
/// into an OAuth token. Errors never include the response body.
async fn exchange_token(
    client: &ClickUpClient,
    client_id: &str,
    secret: &str,
    code: &str,
) -> Result<AuthToken, CliError> {
    let resp = client.oauth_token_exchange(client_id, secret, code).await?;
    let response: TokenResponse = serde_json::from_value(resp)
        .map_err(|_| error("Invalid OAuth token response (expected access_token)"))?;
    if response
        .token_type
        .is_some_and(|t| !t.eq_ignore_ascii_case("bearer"))
    {
        return Err(error("Unsupported OAuth token_type"));
    }
    let token = AuthToken {
        kind: TokenKind::Oauth,
        token: response.access_token,
    };
    token.validate()?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn exchange_client(server: &MockServer, timeout_secs: u64) -> ClickUpClient {
        ClickUpClient::unauthenticated(timeout_secs)
            .unwrap()
            .with_base_url(&server.uri())
    }

    fn request(target: &str) -> Vec<u8> {
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n").into_bytes()
    }

    #[test]
    fn state_has_256_bits_and_authorization_parameters_are_encoded() {
        fn assert_crypto<R: rand::TryCryptoRng>() {}
        assert_crypto::<SysRng>();
        let first = generate_state().unwrap();
        assert_eq!(first.len(), 64);
        assert!(first
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_ne!(first, generate_state().unwrap());
        let url = authorization_url("id&evil=x", "http://127.0.0.1:1234/callback", &first).unwrap();
        let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(params.len(), 3);
        assert_eq!(params["client_id"], "id&evil=x");
        assert_eq!(params["state"], first);
    }

    #[test]
    fn state_encodes_all_32_entropy_bytes_in_lowercase_with_leading_zeroes() {
        let state = generate_state_with(|bytes| {
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = i as u8;
            }
            Ok::<(), ()>(())
        })
        .unwrap();
        assert_eq!(
            state,
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
        );
    }

    #[test]
    fn entropy_failure_propagates_without_using_partial_bytes_or_fallback() {
        let mut calls = 0;
        let result = generate_state_with(|bytes| {
            calls += 1;
            bytes[..16].fill(0xab);
            Err("injected entropy failure")
        });
        assert_eq!(calls, 1);
        assert!(matches!(result, Err(CliError::ClientError { message, .. })
            if message == "Operating system random source unavailable"));
    }

    #[test]
    fn callback_validates_state_method_path_host_and_unambiguous_parameters() {
        assert_eq!(
            parse_callback(
                &request("/callback?code=one%2Btwo&state=expected"),
                "expected",
                1234
            )
            .unwrap(),
            "one+two"
        );
        for target in [
            "/callback?code=secret&state=wrong",
            "/callback?code=secret",
            "/callback?state=expected",
            "/callback?code=&state=expected",
            "/callback?code=one&code=two&state=expected",
            "/callback?code=secret&state=expected&state=expected",
            "/callback?error=access_denied&state=expected",
            "/callback?code=secret&error=denied&state=expected",
            "/callback?code=%ZZ&state=expected",
            "/callback?code=%0A&state=expected",
            "/callback?code=secret&state=expected#fragment",
            "/favicon.ico?code=secret&state=expected",
            "http://127.0.0.1:1234/callback?code=secret&state=expected",
        ] {
            let err = parse_callback(&request(target), "expected", 1234).unwrap_err();
            assert!(!err.to_string().contains("secret"));
        }
        let valid = String::from_utf8(request("/callback?code=ok&state=expected")).unwrap();
        for bad in [
            valid.replace("GET ", "POST "),
            valid.replace("127.0.0.1:1234", "evil.test"),
            valid.replace("Host:", "X-Host:"),
            valid.replace("\r\n\r\n", "\r\nHost: 127.0.0.1:1234\r\n\r\n"),
            valid.replace("\r\n\r\n", "\r\nTransfer-Encoding: chunked\r\n\r\n"),
            valid.replace("\r\n\r\n", "\r\nContent-Length: 42\r\n\r\n"),
        ] {
            assert!(parse_callback(bad.as_bytes(), "expected", 1234).is_err());
        }
    }

    fn spawn_listener(
        state: &'static str,
        timeout: Duration,
    ) -> (
        std::net::SocketAddr,
        tokio::task::JoinHandle<Result<String, CliError>>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let listener = TcpListener::from_std(listener).unwrap();
        (
            addr,
            tokio::spawn(async move { receive_callback(listener, state, timeout).await }),
        )
    }

    #[tokio::test]
    async fn listener_finishes_on_the_valid_callback_then_closes_and_times_out_otherwise() {
        let (addr, task) = spawn_listener("state", Duration::from_secs(5));
        let response = reqwest::get(format!("http://{addr}/callback?code=fixture&state=state"))
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(task.await.unwrap().unwrap(), "fixture");
        assert!(TcpStream::connect(addr).await.is_err());
        let (_, task) = spawn_listener("state", Duration::from_millis(20));
        assert!(task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("timed out"));
    }

    #[tokio::test]
    async fn stray_requests_get_400_and_the_listener_keeps_waiting() {
        let (addr, task) = spawn_listener("expected", Duration::from_secs(5));
        let http = reqwest::Client::new();
        for target in [
            "/callback?code=fixture&state=wrong",
            "/favicon.ico",
            "/callback?code=a&code=b&state=expected",
        ] {
            let response = http
                .get(format!("http://{addr}{target}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 400, "{target}");
            assert!(!response.text().await.unwrap().contains("fixture"));
        }
        let preflight = http
            .request(reqwest::Method::OPTIONS, format!("http://{addr}/callback"))
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), 400);
        // An oversize request is rejected without ending the login.
        let mut big = TcpStream::connect(addr).await.unwrap();
        let _ = big.write_all(&vec![b'x'; MAX_HEADERS + 1]).await;
        assert!(!task.is_finished());
        let response = http
            .get(format!("http://{addr}/callback?code=real&state=expected"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(task.await.unwrap().unwrap(), "real");
    }

    #[tokio::test]
    async fn idle_preconnected_socket_does_not_block_the_real_callback() {
        let (addr, task) = spawn_listener("expected", Duration::from_secs(5));
        // A browser speculative preconnect: open, then send nothing.
        let _idle = TcpStream::connect(addr).await.unwrap();
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            reqwest::get(format!("http://{addr}/callback?code=real&state=expected")),
        )
        .await
        .expect("idle socket blocked the callback")
        .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(task.await.unwrap().unwrap(), "real");
    }

    #[tokio::test]
    async fn error_with_valid_state_ends_the_login_without_a_code() {
        let (addr, task) = spawn_listener("expected", Duration::from_secs(5));
        let response = reqwest::get(format!(
            "http://{addr}/callback?error=access_denied&state=expected"
        ))
        .await
        .unwrap();
        assert_eq!(response.status(), 400);
        assert!(task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("denied"));
    }

    #[tokio::test]
    async fn excess_connections_are_closed_and_slots_are_reused() {
        let (addr, task) = spawn_listener("expected", Duration::from_secs(10));
        let mut idle = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            idle.push(TcpStream::connect(addr).await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Over the cap: closed at once rather than queued behind idle sockets.
        let mut extra = TcpStream::connect(addr).await.unwrap();
        let mut buf = [0u8; 1];
        let read = tokio::time::timeout(Duration::from_secs(2), extra.read(&mut buf))
            .await
            .expect("an excess connection must be closed promptly");
        assert_eq!(read.unwrap_or(0), 0);
        // Once the idle sockets go away their slots are reaped and reused.
        drop(idle);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let response = reqwest::get(format!("http://{addr}/callback?code=real&state=expected"))
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(task.await.unwrap().unwrap(), "real");
    }

    #[test]
    fn malformed_config_is_backed_up_privately_before_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "token = 'pk_x' this is [not toml").unwrap();
        let config = load_existing_config(&path).unwrap();
        assert!(config.auth.token.is_empty());
        let backup = dir.path().join("config.toml.bak");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "token = 'pk_x' this is [not toml"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // A missing file is simply empty, with no backup.
        let missing = dir.path().join("none.toml");
        assert!(load_existing_config(&missing)
            .unwrap()
            .auth
            .token
            .is_empty());
        assert!(!dir.path().join("none.toml.bak").exists());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_config_is_an_error_not_a_replacement() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[auth]\ntoken = 'pk_keep'\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            return; // running as root: permissions are not enforced
        }
        let message = load_existing_config(&path).unwrap_err().to_string();
        assert!(message.starts_with("Cannot read config "), "{message}");
        assert!(message.contains(&path.display().to_string()), "{message}");
        assert!(!dir.path().join("config.toml.bak").exists());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("pk_keep"));
    }

    #[test]
    fn explicitly_empty_app_credentials_are_usage_errors() {
        let err = app_credential(Some(" ".into()), "--client-id", &[]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("--client-id must not be empty"));
        assert_eq!(
            app_credential(Some("id".into()), "--client-id", &[]).unwrap(),
            Some("id".into())
        );
        assert_eq!(app_credential(None, "--client-id", &[]).unwrap(), None);
    }

    #[test]
    fn state_comparison_is_exact() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("abc", "ab"));
        assert!(!same_secret("", "a"));
    }

    #[tokio::test]
    async fn rejected_callback_never_returns_a_code() {
        let (addr, task) = spawn_listener("expected", Duration::from_millis(500));
        let response = reqwest::get(format!("http://{addr}/callback?code=fixture&state=wrong"))
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
        assert!(!response.text().await.unwrap().contains("fixture"));
        // The wrong-state code is never returned; the login times out.
        assert!(task
            .await
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("timed out"));
    }

    #[tokio::test]
    async fn exchange_is_json_without_authorization_and_accepts_optional_bearer_type() {
        for extra in [
            serde_json::json!({}),
            serde_json::json!({"token_type":"Bearer"}),
        ] {
            let server = MockServer::start().await;
            let mut body = serde_json::json!({"access_token":"fixture"});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            Mock::given(method("POST"))
                .and(path("/v2/oauth/token"))
                .and(header("content-type", "application/json"))
                .and(body_json(serde_json::json!({
                    "client_id": "id&",
                    "client_secret": "secret+",
                    "code": "code=",
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            let token = exchange_token(&exchange_client(&server, 2), "id&", "secret+", "code=")
                .await
                .unwrap();
            assert_eq!(token.kind, TokenKind::Oauth);
            assert_eq!(token.token, "fixture");
            let requests = server.received_requests().await.unwrap();
            assert!(requests[0].headers.get("authorization").is_none());
        }
    }

    #[tokio::test]
    async fn exchange_rejects_errors_redirects_bad_schema_and_large_bodies_without_retry_or_leaks()
    {
        let responses = vec![
            ResponseTemplate::new(400).set_body_string("echo-client-secret-and-code"),
            ResponseTemplate::new(500).set_body_string("echo-client-secret-and-code"),
            ResponseTemplate::new(302).insert_header("location", "http://127.0.0.1:1/leak"),
            ResponseTemplate::new(200).set_body_string("echo-client-secret-and-code"),
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"token_type":"Bearer"})),
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token":""})),
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"access_token":"fixture","token_type":"MAC"})),
            ResponseTemplate::new(200).set_body_string("x".repeat(65536 + 1)),
            ResponseTemplate::new(307).insert_header("location", "http://127.0.0.1:1/leak"),
            ResponseTemplate::new(429).set_body_string("echo-client-secret-and-code"),
        ];
        for response in responses {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(response)
                .expect(1)
                .mount(&server)
                .await;
            let error = exchange_token(&exchange_client(&server, 2), "id", "client-secret", "code")
                .await
                .unwrap_err();
            assert!(!error.to_string().contains("client-secret"));
            assert!(!error.to_string().contains("echo"));
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
            .expect(1)
            .mount(&server)
            .await;
        assert!(
            exchange_token(&exchange_client(&server, 1), "id", "secret", "code")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn fixture_flow_callback_exchange_validate_workspace_and_persist() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2/oauth/token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"access_token":"fixture-oauth"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v2/user"))
            .and(header("authorization", "Bearer fixture-oauth"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"user":{"username":"fixture"}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v2/team"))
            .and(header("authorization", "Bearer fixture-oauth"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"teams":[{"id":"123","name":"Fixture"}]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = generate_state().unwrap();
        let callback_state = state.clone();
        let task = tokio::spawn(async move {
            receive_callback(listener, &callback_state, Duration::from_secs(2)).await
        });
        reqwest::get(format!(
            "http://{addr}/callback?code=fixture-code&state={state}"
        ))
        .await
        .unwrap();
        let code = task.await.unwrap().unwrap();
        let token = exchange_token(&exchange_client(&server, 2), "id", "secret", &code)
            .await
            .unwrap();
        let client = ClickUpClient::new(&token, 2)
            .unwrap()
            .with_base_url(&server.uri());
        let mut config = Config::default();
        struct NoKeychain;
        impl CredentialStore for NoKeychain {
            fn get(&self) -> Result<Option<String>, CliError> {
                panic!("file flow touched keychain")
            }
            fn set(&self, _: &str) -> Result<(), CliError> {
                panic!("file flow touched keychain")
            }
            fn delete(&self) -> Result<(), CliError> {
                panic!("file flow touched keychain")
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        finish_login(
            &client,
            None,
            None,
            &mut config,
            None,
            &path,
            token,
            TokenStorage::File,
            &NoKeychain,
        )
        .await
        .unwrap();
        let saved = Config::load_from(&path).unwrap();
        assert_eq!(saved.auth.kind, TokenKind::Oauth);
        assert_eq!(saved.auth.token, "fixture-oauth");
        assert_eq!(saved.defaults.workspace_id.as_deref(), Some("123"));
    }
    #[tokio::test]
    async fn failed_user_or_workspace_validation_preserves_existing_credentials() {
        for mode in ["revoked", "empty", "unauthorized-workspace"] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v2/user"))
                .respond_with(if mode == "revoked" {
                    ResponseTemplate::new(401)
                } else {
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"user":{"username":"Fixture"}}))
                })
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/v2/team"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(if mode == "empty" {
                        serde_json::json!({"teams":[]})
                    } else {
                        serde_json::json!({"teams":[{"id":"123"}]})
                    }),
                )
                .mount(&server)
                .await;
            let token = AuthToken {
                kind: TokenKind::Oauth,
                token: "new-fixture".into(),
            };
            let client = ClickUpClient::new(&token, 2)
                .unwrap()
                .with_base_url(&server.uri());
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            let mut config = Config::default();
            config.auth.token = "previous-fixture".into();
            config.save_to(&path).unwrap();
            let before = std::fs::read(&path).unwrap();
            struct NoStore;
            impl CredentialStore for NoStore {
                fn get(&self) -> Result<Option<String>, CliError> {
                    panic!("failed validation touched keychain")
                }
                fn set(&self, _: &str) -> Result<(), CliError> {
                    panic!("failed validation touched keychain")
                }
                fn delete(&self) -> Result<(), CliError> {
                    panic!("failed validation touched keychain")
                }
            }
            let preferred = if mode == "unauthorized-workspace" {
                Some("999")
            } else {
                None
            };
            assert!(finish_login(
                &client,
                preferred,
                None,
                &mut config,
                Some("pretend the config was malformed"),
                &path,
                token,
                TokenStorage::File,
                &NoStore
            )
            .await
            .is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before);
            // A pending malformed-config repair waits for validation.
            assert!(!dir.path().join("config.toml.bak").exists());
        }
    }

    #[tokio::test]
    async fn saved_default_workspace_is_kept_only_while_authorized() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/user"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"user":{"username":"fixture"}})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v2/team"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"teams":[{"id":"111","name":"A"},{"id":"222","name":"B"}]}),
            ))
            .mount(&server)
            .await;
        let token = AuthToken {
            kind: TokenKind::Oauth,
            token: "fixture".into(),
        };
        let client = ClickUpClient::new(&token, 2)
            .unwrap()
            .with_base_url(&server.uri());
        // Two workspaces would prompt; an authorized saved default avoids that.
        let pick = |preferred, fallback| {
            super::super::setup::validate_and_select_workspace(&client, preferred, fallback)
        };
        assert_eq!(pick(None, Some("222")).await.unwrap(), "222");
        // An explicit choice wins over the saved default.
        assert_eq!(pick(Some("111"), Some("222")).await.unwrap(), "111");
        // An explicit but unauthorized choice is an error, not a prompt.
        assert!(pick(Some("999"), Some("222")).await.is_err());
    }

    // ── Prompting for app credentials / remembered client ID ────────────

    use crate::commands::prompt::testing::FakePrompter;

    #[test]
    fn complete_credentials_are_not_prompted_for() {
        let mut prompter = FakePrompter::new(true, &[]);
        let (id, secret) = prompt_missing_app_credentials(
            Some("id".into()),
            Some("secret".into()),
            DEFAULT_REDIRECT_PORT,
            &mut prompter,
        )
        .unwrap();
        assert_eq!((id.as_str(), secret.as_str()), ("id", "secret"));
        assert!(prompter.asked.is_empty() && prompter.notes.is_empty());
    }

    #[test]
    fn missing_credentials_are_prompted_id_echoed_secret_hidden() {
        let mut prompter = FakePrompter::new(true, &["typed-id", "typed-secret"]);
        let (id, secret) =
            prompt_missing_app_credentials(None, None, 53682, &mut prompter).unwrap();
        assert_eq!((id.as_str(), secret.as_str()), ("typed-id", "typed-secret"));
        assert_eq!(
            prompter.asked,
            vec![
                ("ClickUp OAuth app client ID: ".to_string(), false),
                ("Client secret: ".to_string(), true),
            ]
        );
        assert_eq!(prompter.notes.len(), 1);
        assert!(prompter.notes[0].contains("http://127.0.0.1:53682/callback"));
        assert!(prompter.notes[0].contains("Settings > Apps"));
        // Only the secret is missing (e.g. the client ID was saved).
        let mut prompter = FakePrompter::new(true, &["s"]);
        prompt_missing_app_credentials(Some("saved".into()), None, 53682, &mut prompter).unwrap();
        assert_eq!(prompter.asked, vec![("Client secret: ".to_string(), true)]);
    }

    #[test]
    fn empty_prompt_answers_are_usage_errors_naming_the_env_vars() {
        let mut prompter = FakePrompter::new(true, &[""]);
        let err = prompt_missing_app_credentials(None, None, 53682, &mut prompter).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("CLICKUP_OAUTH_CLIENT_ID"), "{err}");
        let mut prompter = FakePrompter::new(true, &["id", ""]);
        let err = prompt_missing_app_credentials(None, None, 53682, &mut prompter).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(
            err.to_string().contains("CLICKUP_OAUTH_CLIENT_SECRET"),
            "{err}"
        );
        assert!(err.hint().is_none());
    }

    #[test]
    fn client_id_precedence_is_flag_then_env_then_saved() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                vars.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        let saved = || Some("saved-id".to_string());
        let opts = LoginOptions {
            client_secret: Some("secret".into()),
            ..Default::default()
        };
        let id = |opts: &LoginOptions, lookup: &dyn Fn(&str) -> Option<String>| {
            app_credentials_from(opts, saved(), lookup).unwrap().0
        };
        // Nothing else set: the saved ID is used.
        assert_eq!(id(&opts, &env(&[])).as_deref(), Some("saved-id"));
        // A blank env value does not shadow the saved ID.
        assert_eq!(
            id(&opts, &env(&[("CLICKUP_OAUTH_CLIENT_ID", "  ")])).as_deref(),
            Some("saved-id")
        );
        assert_eq!(
            id(&opts, &env(&[("CLICKUP_CLIENT_ID", "short-env")])).as_deref(),
            Some("short-env")
        );
        let both = env(&[
            ("CLICKUP_OAUTH_CLIENT_ID", "oauth-env"),
            ("CLICKUP_CLIENT_ID", "short-env"),
        ]);
        assert_eq!(id(&opts, &both).as_deref(), Some("oauth-env"));
        let flagged = LoginOptions {
            client_id: Some("flag-id".into()),
            ..opts.clone()
        };
        assert_eq!(id(&flagged, &both).as_deref(), Some("flag-id"));
        // The secret is never taken from the saved config.
        let no_secret = LoginOptions::default();
        assert_eq!(
            app_credentials_from(&no_secret, saved(), &env(&[])).unwrap(),
            (Some("saved-id".into()), None)
        );
    }

    #[test]
    fn login_options_debug_redacts_the_secret() {
        let opts = LoginOptions {
            client_id: Some("visible-id".into()),
            client_secret: Some("very-secret-value".into()),
            ..Default::default()
        };
        let shown = format!("{:?}", opts);
        assert!(!shown.contains("very-secret-value"), "{shown}");
        assert!(shown.contains("[REDACTED]"), "{shown}");
        assert!(shown.contains("visible-id"), "{shown}");
    }

    #[test]
    fn unreadable_hidden_secret_names_the_alternatives() {
        let mut prompter = FakePrompter::new(true, &["id"]);
        prompter.hidden_fails = true;
        let err = prompt_missing_app_credentials(None, None, 53682, &mut prompter).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        let text = err.to_string();
        assert!(
            text.starts_with("Cannot read hidden input in this terminal; set CLICKUP_OAUTH_CLIENT_SECRET, or use auth login --client-secret @path / @-"),
            "{text}"
        );
    }
}
