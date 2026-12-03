use crate::commands::auth::{locate_effective_credentials, summarize_credentials};
use crate::config::Config;
use crate::error::CliError;
use crate::Cli;

pub async fn execute(cli: &Cli) -> Result<(), CliError> {
    println!("clickup-cli v{}\n", env!("CARGO_PKG_VERSION"));
    if let Ok(path) = Config::active_path() {
        println!("Config:    {}", path.display());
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
        Err(err) => {
            println!("Token:     (not configured)");
            println!("Auth:      {}", err);
            println!("Run 'clickup-cli setup' (personal token) or 'clickup-cli auth login' (OAuth) to configure.");
        }
    }
    match super::workspace::resolve_workspace(cli) {
        Ok(ws) => println!("Workspace: {}", ws),
        Err(_) => println!("Workspace: (not configured)"),
    }
    println!("Use 'clickup-cli auth status' to validate the effective credentials.");
    Ok(())
}
