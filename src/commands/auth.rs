use crate::client::ClickUpClient;
use crate::config::Config;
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
    /// (POST /v2/oauth/token). Needs no configured API token. The client
    /// secret is never printed; pass it as @path or @- to keep it out of
    /// shell history, or set CLICKUP_CLIENT_SECRET.
    #[command(name = "oauth-token")]
    OauthToken {
        /// OAuth app client ID
        #[arg(long)]
        client_id: String,
        /// OAuth app client secret (@path / @- read it from a file / stdin;
        /// falls back to the CLICKUP_CLIENT_SECRET env var)
        #[arg(long, value_parser = crate::input::resolve_value_arg)]
        client_secret: Option<String>,
        /// Authorization code from the OAuth redirect URL
        #[arg(long)]
        code: String,
    },
}

/// Body for POST /v2/oauth/token. All three fields are required by the spec.
pub(crate) fn oauth_token_body(
    client_id: &str,
    client_secret: &str,
    code: &str,
) -> serde_json::Value {
    serde_json::json!({
        "client_id": client_id,
        "client_secret": client_secret,
        "code": code,
    })
}

pub async fn execute(command: AuthCommands, cli: &Cli) -> Result<(), CliError> {
    if let AuthCommands::OauthToken {
        client_id,
        client_secret,
        code,
    } = &command
    {
        let secret = match client_secret {
            Some(s) => s.clone(),
            None => std::env::var("CLICKUP_CLIENT_SECRET")
                .ok()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| CliError::ClientError {
                    message: "Provide --client-secret (or set CLICKUP_CLIENT_SECRET)".into(),
                    status: 0,
                })?,
        };
        if client_id.trim().is_empty() || secret.trim().is_empty() || code.trim().is_empty() {
            return Err(CliError::ClientError {
                message: "--client-id, --client-secret and --code must not be empty".into(),
                status: 0,
            });
        }
        // The code exchange is authenticated by the client id/secret, so no
        // API token is needed (or sent).
        let client = ClickUpClient::new("", cli.timeout)?;
        let resp = client
            .post(
                "/v2/oauth/token",
                &oauth_token_body(client_id, &secret, code),
            )
            .await?;
        let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
        output.print_single(&resp, &["access_token"], "access_token");
        return Ok(());
    }

    let token = resolve_token(cli)?;
    let client = ClickUpClient::new(&token, cli.timeout)?;

    match command {
        AuthCommands::Whoami => {
            let resp = client.get("/v2/user").await?;
            let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
            if let Some(user) = resp.get("user") {
                output.print_single(user, &["id", "username", "email"], "id");
            }
            Ok(())
        }
        AuthCommands::Check => {
            // Just hit the endpoint — success = exit 0, failure = error propagates
            client.get("/v2/user").await?;
            Ok(())
        }
        AuthCommands::OauthToken { .. } => unreachable!("handled above"),
    }
}

pub fn resolve_token(cli: &Cli) -> Result<String, CliError> {
    // 1. --token flag (highest priority)
    if let Some(token) = &cli.token {
        return Ok(token.clone());
    }
    // 2. CLICKUP_TOKEN env var
    if let Ok(token) = std::env::var("CLICKUP_TOKEN") {
        if !token.is_empty() {
            return Ok(token);
        }
    }
    // 3. Config file
    let config = Config::load()?;
    if config.auth.token.is_empty() {
        return Err(CliError::ConfigError("Not configured".into()));
    }
    Ok(config.auth.token)
}
