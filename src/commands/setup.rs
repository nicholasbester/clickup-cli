use crate::client::ClickUpClient;
use crate::config::{AuthConfig, Config, DefaultsConfig};
use crate::error::CliError;
use crate::Cli;
use clap::Args;
use std::io::{self, Write};

#[derive(Args)]
pub struct SetupArgs {
    /// API token (skip interactive prompt)
    #[arg(long)]
    pub token: Option<String>,
}

pub async fn execute(args: SetupArgs, cli: &Cli) -> Result<(), CliError> {
    if cli.token_kind == Some(crate::auth_token::TokenKind::Oauth) {
        return Err(CliError::ClientError {
            message: "setup configures personal tokens; use auth login for OAuth, or CLICKUP_OAUTH_TOKEN for an existing OAuth token".into(),
            status: 0,
        });
    }
    let token = match args.token.or_else(|| cli.token.clone()) {
        Some(t) => t,
        None => prompt_token()?,
    };

    // Validate token by hitting /v2/user
    let client = ClickUpClient::from_cli(&crate::auth_token::AuthToken::personal(&token), cli)?;
    let preferred = preferred_workspace(cli);
    let workspace_id = validate_and_select_workspace(&client, preferred.as_deref(), None).await?;

    let mut config = Config {
        auth: AuthConfig {
            token: token.clone(),
            ..Default::default()
        },
        defaults: DefaultsConfig {
            workspace_id: Some(workspace_id),
            output: None,
        },
        git: Default::default(),
    };
    let path = Config::config_path()?;
    // Retain the previous storage marker long enough to remove a replaced
    // keychain token. An unreadable config has no usable marker: replace it
    // (setup is how a malformed config gets repaired).
    if path.exists() {
        config.auth = crate::commands::auth_oauth::load_existing_config(&path)?.auth;
    }
    crate::credentials::save_token(
        &mut config,
        &path,
        crate::auth_token::AuthToken::personal(token),
        crate::config::TokenStorage::File,
        &crate::credentials::SystemKeychain,
    )?;

    eprintln!("Config saved to {}", path.display());
    Ok(())
}

/// `--workspace`, then a non-empty `CLICKUP_WORKSPACE`: the workspace the
/// user already chose, so `setup`/`auth login` skip the picker. It must still
/// be one the token can access.
pub(crate) fn preferred_workspace(cli: &Cli) -> Option<String> {
    cli.workspace.clone().or_else(|| {
        std::env::var("CLICKUP_WORKSPACE")
            .ok()
            .filter(|s| !s.trim().is_empty())
    })
}

pub(crate) async fn validate_and_select_workspace(
    client: &ClickUpClient,
    preferred: Option<&str>,
    fallback: Option<&str>,
) -> Result<String, CliError> {
    let user_resp = client.get("/v2/user").await?;
    let username = user_resp
        .get("user")
        .and_then(|u| u.get("username"))
        .and_then(|u| u.as_str())
        .unwrap_or("Unknown");
    eprintln!("Validating... ✓ Authenticated as {}", username);

    // Fetch workspaces
    let teams_resp = client.get("/v2/team").await?;
    let teams = teams_resp
        .get("teams")
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();

    if let Some(id) = preferred {
        if teams
            .iter()
            .any(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
        {
            return Ok(id.to_string());
        }
        return Err(CliError::ClientError {
            // `preferred` only ever comes from preferred_workspace(); name its
            // sources so a stale exported CLICKUP_WORKSPACE is easy to spot.
            message: format!(
                "Workspace {} (from --workspace or CLICKUP_WORKSPACE) is not authorized for this token",
                id
            ),
            status: 0,
        });
    }
    // A previously saved default is reused only while it is still authorized.
    if let Some(id) = fallback {
        if teams
            .iter()
            .any(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
        {
            eprintln!("Keeping the configured default workspace {}.", id);
            return Ok(id.to_string());
        }
    }
    let workspace_id = match teams.len() {
        0 => {
            return Err(CliError::ClientError {
                message: "No workspaces found for this token".into(),
                status: 0,
            });
        }
        1 => {
            let ws = &teams[0];
            let id = ws.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let name = ws.get("name").and_then(|v| v.as_str()).unwrap_or("Unknown");
            eprintln!("\nOnly one workspace found — setting as default.");
            eprintln!("  {} (ID: {})", name, id);
            id.to_string()
        }
        _ => {
            eprintln!("\nFetching workspaces...");
            for (i, ws) in teams.iter().enumerate() {
                let id = ws.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let name = ws.get("name").and_then(|v| v.as_str()).unwrap_or("Unknown");
                eprintln!("  [{}] {} (ID: {})", i + 1, name, id);
            }
            let choice = prompt_choice(teams.len())?;
            let ws = &teams[choice - 1];
            ws.get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        }
    };

    Ok(workspace_id)
}

fn prompt_token() -> Result<String, CliError> {
    eprint!("API Token (Settings > Apps; or use clickup-cli auth login for OAuth): ");
    io::stderr().flush()?;
    let mut token = String::new();
    io::stdin().read_line(&mut token)?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err(CliError::ConfigError("No token provided".into()));
    }
    Ok(token)
}

fn prompt_choice(max: usize) -> Result<usize, CliError> {
    eprint!("\nSelect workspace [1-{}]: ", max);
    io::stderr().flush()?;
    read_choice(max, &mut io::stdin().lock())
}

/// Read a 1-based workspace choice. A closed stdin (EOF, e.g. after
/// `--client-secret @-` consumed it) is a clear error, not "Invalid selection".
fn read_choice(max: usize, input: &mut impl io::BufRead) -> Result<usize, CliError> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Err(CliError::ClientError {
            message: "No workspace selected: stdin is closed. Pass --workspace ID or set CLICKUP_WORKSPACE".into(),
            status: 0,
        });
    }
    let choice: usize = line
        .trim()
        .parse()
        .map_err(|_| CliError::ConfigError("Invalid selection".into()))?;
    if choice < 1 || choice > max {
        return Err(CliError::ConfigError(format!(
            "Selection must be between 1 and {}",
            max
        )));
    }
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::read_choice;

    #[test]
    fn closed_stdin_names_the_non_interactive_options() {
        let err = read_choice(2, &mut std::io::Cursor::new("")).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.hint().is_none());
        assert_eq!(
            err.to_string(),
            "No workspace selected: stdin is closed. Pass --workspace ID or set CLICKUP_WORKSPACE"
        );
        assert_eq!(read_choice(2, &mut std::io::Cursor::new("2\n")).unwrap(), 2);
        assert!(read_choice(2, &mut std::io::Cursor::new("\n"))
            .unwrap_err()
            .to_string()
            .contains("Invalid selection"));
    }
}
