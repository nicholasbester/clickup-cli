use crate::auth_token::{AuthToken, TokenKind};
use crate::client::ClickUpClient;
use crate::config::{Config, TokenStorage};
use crate::credentials::{clear_token, CredentialStore, SystemKeychain};
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum AuthCommands {
    /// Show current user info
    Whoami,
    /// Quick token validation (exit code only)
    Check,
    /// Exchange an OAuth authorization code for an access token
    /// (POST /v2/oauth/token) and print it. Needs no configured API token
    /// and stores nothing (`auth login` runs the whole browser flow and
    /// saves the token). The client secret is never printed; pass it as
    /// @path or @- to keep it out of shell history, or set
    /// CLICKUP_CLIENT_SECRET.
    #[command(name = "oauth-token")]
    OauthToken {
        /// OAuth app client ID (falls back to CLICKUP_OAUTH_CLIENT_ID, then
        /// CLICKUP_CLIENT_ID)
        #[arg(long)]
        client_id: Option<String>,
        /// OAuth app client secret (@path / @- read it from a file / stdin;
        /// falls back to CLICKUP_OAUTH_CLIENT_SECRET, then CLICKUP_CLIENT_SECRET)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        client_secret: Option<String>,
        /// Authorization code from the OAuth redirect URL
        #[arg(long)]
        code: String,
    },
    /// Authorize your own ClickUp OAuth app in a browser and save the token
    Login(super::auth_oauth::LoginArgs),
    /// Remove stored credentials from the nearest project and global config
    Logout,
    /// Validate credentials and report user, kind, source and workspace (no token)
    Status,
}

pub async fn execute(command: AuthCommands, cli: &Cli) -> Result<(), CliError> {
    match command {
        AuthCommands::OauthToken {
            client_id,
            client_secret,
            code,
        } => return oauth_token(client_id, client_secret, &code, cli).await,
        AuthCommands::Login(args) => return super::auth_oauth::login(args, cli).await,
        AuthCommands::Logout => return logout(),
        _ => {}
    }
    let resolved = resolve_credentials(cli.token.as_deref(), cli.token_kind)?;
    let client = ClickUpClient::from_cli(&resolved.token, cli)?;
    let resp = client.get("/v2/user").await?;
    match command {
        AuthCommands::Whoami => {
            let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
            if let Some(user) = resp.get("user") {
                output.print_single(user, &["id", "username", "email"], "id");
            }
        }
        AuthCommands::Status => {
            let workspace = super::workspace::resolve_workspace(cli).ok();
            let value = serde_json::json!({
                "authenticated": true,
                "username": resp.pointer("/user/username").and_then(|v| v.as_str()).unwrap_or("Unknown"),
                "kind": resolved.token.kind.as_str(),
                "source": resolved.source,
                "workspace_id": workspace,
            });
            OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet)
                .print_single(
                    &value,
                    &[
                        "authenticated",
                        "username",
                        "kind",
                        "source",
                        "workspace_id",
                    ],
                    "username",
                );
        }
        _ => {}
    }
    Ok(())
}

/// `auth oauth-token`: exchange a code and print the token (stores nothing).
async fn oauth_token(
    client_id: Option<String>,
    client_secret: Option<String>,
    code: &str,
    cli: &Cli,
) -> Result<(), CliError> {
    use super::auth_oauth::{app_credential, CLIENT_ID_ENV, CLIENT_SECRET_ENV};
    let missing = |what: &str| CliError::ClientError {
        message: format!("Provide {}", what),
        status: 0,
    };
    let client_id = app_credential(client_id, "--client-id", CLIENT_ID_ENV)?.ok_or_else(|| {
        missing("--client-id (or set CLICKUP_OAUTH_CLIENT_ID / CLICKUP_CLIENT_ID)")
    })?;
    let secret =
        app_credential(client_secret, "--client-secret", CLIENT_SECRET_ENV)?.ok_or_else(|| {
            missing("--client-secret (or set CLICKUP_OAUTH_CLIENT_SECRET / CLICKUP_CLIENT_SECRET)")
        })?;
    let client_id = client_id.as_str();
    if code.trim().is_empty() {
        return Err(CliError::ClientError {
            message: "--code must not be empty".into(),
            status: 0,
        });
    }
    // The code exchange is authenticated by the client id/secret, so no
    // API token is needed (or sent).
    let client = ClickUpClient::unauthenticated_from_cli(cli)?;
    let resp = client
        .oauth_token_exchange(client_id, &secret, code)
        .await?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
    output.print_single(&resp, &["access_token"], "access_token");
    Ok(())
}

pub struct ResolvedCredentials {
    pub token: AuthToken,
    pub source: &'static str,
}

pub fn resolve_token(cli: &Cli) -> Result<AuthToken, CliError> {
    Ok(resolve_credentials(cli.token.as_deref(), cli.token_kind)?.token)
}

pub fn resolve_credentials(
    flag: Option<&str>,
    kind: Option<TokenKind>,
) -> Result<ResolvedCredentials, CliError> {
    resolve_with(
        flag,
        kind,
        env_token("CLICKUP_TOKEN"),
        env_token("CLICKUP_OAUTH_TOKEN"),
        Config::load,
        &SystemKeychain,
    )
}

fn env_token(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

// Explicit inputs keep precedence tests isolated from process environment and native keychains.
pub fn resolve_with(
    flag: Option<&str>,
    kind: Option<TokenKind>,
    personal: Option<String>,
    oauth: Option<String>,
    config: impl FnOnce() -> Result<Config, CliError>,
    store: &dyn CredentialStore,
) -> Result<ResolvedCredentials, CliError> {
    let (token, source) = match locate_credentials(flag, kind, personal, oauth, config)? {
        LocatedCredentials::Token(token, source) => (token, source),
        LocatedCredentials::Config(config) => {
            let source = config_source(&config);
            (config.auth.load_token(store)?, source)
        }
    };
    token.validate()?;
    Ok(ResolvedCredentials { token, source })
}

/// Where the effective credentials come from, without reading the keychain.
pub enum LocatedCredentials {
    /// A token from --token or the environment, with its source name.
    Token(AuthToken, &'static str),
    /// The active config file (its token may live in the keychain).
    Config(Config),
}

fn config_source(config: &Config) -> &'static str {
    if config.auth.storage == TokenStorage::Keychain {
        "keychain"
    } else {
        "file"
    }
}

/// Apply the token precedence (flag > CLICKUP_TOKEN > CLICKUP_OAUTH_TOKEN >
/// config) without touching the keychain; `status` uses it to stay offline.
pub fn locate_credentials(
    flag: Option<&str>,
    kind: Option<TokenKind>,
    personal: Option<String>,
    oauth: Option<String>,
    config: impl FnOnce() -> Result<Config, CliError>,
) -> Result<LocatedCredentials, CliError> {
    Ok(if let Some(value) = flag {
        LocatedCredentials::Token(
            AuthToken {
                kind: kind.unwrap_or_default(),
                token: value.into(),
            },
            "flag",
        )
    } else if let Some(value) = personal.filter(|s| !s.is_empty()) {
        LocatedCredentials::Token(AuthToken::personal(value), "CLICKUP_TOKEN")
    } else if let Some(value) = oauth.filter(|s| !s.is_empty()) {
        LocatedCredentials::Token(
            AuthToken {
                kind: TokenKind::Oauth,
                token: value,
            },
            "CLICKUP_OAUTH_TOKEN",
        )
    } else {
        LocatedCredentials::Config(config()?)
    })
}

/// `locate_credentials` with the process environment and config discovery.
pub fn locate_effective_credentials(
    flag: Option<&str>,
    kind: Option<TokenKind>,
) -> Result<LocatedCredentials, CliError> {
    locate_credentials(
        flag,
        kind,
        env_token("CLICKUP_TOKEN"),
        env_token("CLICKUP_OAUTH_TOKEN"),
        Config::load,
    )
}

/// What `status` reports for the effective credentials (never the keychain
/// value, never the full token).
pub struct CredentialSummary {
    /// Masked token, or a note such as "(in OS keychain; not read)".
    pub token: String,
    pub kind: TokenKind,
    pub source: &'static str,
}

/// Show only a short prefix and suffix; short values are fully hidden.
pub fn mask_token(token: &str) -> String {
    if token.is_empty() {
        return "(not set)".into();
    }
    let chars: Vec<char> = token.chars().collect();
    if chars.len() < 16 {
        return "****".into();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{}...{}", head, tail)
}

pub fn summarize_credentials(located: &LocatedCredentials) -> CredentialSummary {
    match located {
        LocatedCredentials::Token(token, source) => CredentialSummary {
            token: mask_token(&token.token),
            kind: token.kind,
            source,
        },
        LocatedCredentials::Config(config) => CredentialSummary {
            token: if config.auth.storage == TokenStorage::Keychain {
                "(in OS keychain; not read)".into()
            } else {
                mask_token(&config.auth.token)
            },
            kind: config.auth.kind,
            source: config_source(config),
        },
    }
}

fn has_stored_credentials(config: &Config) -> bool {
    !config.auth.token.is_empty()
        || config.auth.storage == TokenStorage::Keychain
        || !config.auth.kind.is_personal()
}

fn logout() -> Result<(), CliError> {
    let mut paths = vec![Config::config_path()?];
    if std::env::var_os("CLICKUP_CONFIG").is_none() {
        if let Some(path) = std::env::current_dir()
            .ok()
            .and_then(|p| Config::find_project_config(&p))
        {
            if !paths.contains(&path) {
                paths.insert(0, path);
            }
        }
    }
    // Best effort per file: one unusable file (a dangling project link, an
    // unreadable config, a locked keychain) must not keep the others'
    // credentials in place. Failures are reported and make the exit non-zero.
    let mut removed = 0;
    let mut failed = Vec::new();
    for path in paths {
        match logout_one(&path) {
            Ok(true) => {
                crate::output::note(
                    "credentials_removed",
                    &format!("Removed credentials from {}", path.display()),
                    serde_json::json!({ "path": path.display().to_string() }),
                );
                removed += 1;
            }
            Ok(false) => {}
            Err(error) => {
                // Only a config-file error has file-specific advice; the
                // generic ConfigError hint (run setup) is wrong here, e.g.
                // for a keychain failure.
                let hint = match &error {
                    CliError::ConfigFile { hint, .. } => Some(hint.clone()),
                    _ => None,
                };
                let detail = error.to_string();
                let mut text = format!("error: {}", detail);
                if let Some(hint) = &hint {
                    text.push_str(&format!("\n  hint: {}", hint));
                }
                // JSON: the bare error text as `message`, the hint as its
                // own field (never an `error` key: that marks the final
                // error object).
                crate::output::warning_with_message(
                    "logout_failed",
                    &text,
                    &detail,
                    serde_json::json!({
                        "path": path.display().to_string(),
                        "detail": detail,
                        "hint": hint,
                    }),
                );
                failed.push(path.display().to_string());
            }
        }
    }
    if removed > 0 {
        crate::output::note(
            "logged_out",
            "Logged out of stored credentials. Environment/flag tokens are unchanged. Revoke OAuth app access in ClickUp Settings > Apps if needed.",
            serde_json::Value::Null,
        );
    } else if failed.is_empty() {
        crate::output::note(
            "no_stored_credentials",
            "No stored credentials found. Environment/flag tokens are unchanged.",
            serde_json::Value::Null,
        );
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(CliError::ConfigFile {
        message: format!("Could not clear credentials from {}", failed.join(", ")),
        hint: "Resolve the error(s) above, then run 'clickup-cli auth logout' again".into(),
        malformed: false,
    })
}

/// Clear the credentials stored in one config file. `Ok(false)` when the file
/// is missing or holds none (it is then left byte-for-byte untouched, e.g. a
/// defaults-only project `.clickup.toml`); a dangling link or unreadable file
/// is an error, as everywhere else.
fn logout_one(path: &std::path::Path) -> Result<bool, CliError> {
    let Some(mut config) = Config::load_if_exists(path)? else {
        return Ok(false);
    };
    if !has_stored_credentials(&config) {
        return Ok(false);
    }
    clear_token(&mut config, path, &SystemKeychain)?;
    Ok(true)
}
