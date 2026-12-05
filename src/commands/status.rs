use crate::commands::auth::{locate_effective_credentials, summarize_credentials};
use crate::config::Config;
use crate::error::CliError;
use crate::Cli;

pub async fn execute(cli: &Cli) -> Result<(), CliError> {
    println!("clickup-cli v{}\n", env!("CARGO_PKG_VERSION"));
    // A missing config means "not configured". A config that exists but
    // cannot be read or parsed is reported here, and status carries on.
    let config_error = Config::load_layers().err();
    let active = Config::active_path().ok();
    if let Some(path) = &active {
        println!("Config:    {}", path.display());
    }
    // A project file without credentials still applies its workspace,
    // output and [git] settings on top of the global config.
    if let Some(project) = Config::project_path().filter(|p| Some(p) != active.as_ref()) {
        println!("Project:   {}", project.display());
    }
    if let Some(err) = &config_error {
        println!("Error:     {}", err);
        if let Some(hint) = err.hint() {
            println!("Hint:      {}", hint);
        }
    }
    // Offline: never calls ClickUp and never reads the OS keychain.
    match locate_effective_credentials(cli.token.as_deref(), cli.token_kind) {
        Ok(located) => {
            let summary = summarize_credentials(&located);
            if summary.token.starts_with("(") {
                println!("Token:     {}", summary.token);
            } else {
                println!("Token:     {} (not validated)", summary.token);
            }
            println!("Auth:      {}", summary.kind.as_str());
            println!("Source:    {}", summary.source);
        }
        Err(_) if config_error.is_some() => {
            println!("Token:     (unknown: config unreadable, see Error)");
        }
        Err(err) => {
            println!("Token:     (not configured)");
            println!("Auth:      {}", err);
            println!("Run 'clickup-cli setup' (personal token) or 'clickup-cli auth login' (OAuth) to configure.");
        }
    }
    // The OAuth app remembered by `auth login` (client ID only; not secret).
    // Shown only when one is saved.
    if let Some(client_id) = Config::config_path()
        .ok()
        .and_then(|path| Config::load_if_exists(&path).ok().flatten())
        .and_then(|config| config.oauth.saved_client_id())
    {
        println!("OAuth app: {} (saved client ID)", client_id);
    }
    match super::workspace::resolve_workspace(cli) {
        Ok(ws) => println!("Workspace: {}", ws),
        Err(_) if config_error.is_some() => {
            println!("Workspace: (unknown: config unreadable, see Error)")
        }
        Err(_) => println!("Workspace: (not configured)"),
    }
    println!("Use 'clickup-cli auth status' to validate the effective credentials.");
    Ok(())
}
