use crate::client::ClickUpClient;
use crate::commands::auth_oauth::{run_login, LoginOptions};
use crate::commands::prompt::{Prompter, TerminalPrompter};
use crate::config::Config;
use crate::error::CliError;
use crate::Cli;
use clap::Args;
use std::io::{self, IsTerminal, Write};

#[derive(Args)]
pub struct SetupArgs {
    /// API token (skip interactive prompt)
    #[arg(long)]
    pub token: Option<String>,
    /// Log in with your own OAuth app in the browser (the `auth login` flow
    /// with default options; app credentials from CLICKUP_OAUTH_CLIENT_ID /
    /// CLICKUP_OAUTH_CLIENT_SECRET, the saved client ID, or prompts). Use
    /// `auth login` for --keyring, --redirect-port, --no-browser and more.
    #[arg(long)]
    pub oauth: bool,
    /// With the OAuth login (--oauth or choice 2): print the authorization
    /// URL instead of opening a browser. Cannot be combined with --token.
    #[arg(long)]
    pub no_browser: bool,
}

/// Login options for setup's OAuth path: `auth login` defaults plus
/// `--no-browser`.
pub(crate) fn oauth_login_options(args: &SetupArgs) -> LoginOptions {
    LoginOptions {
        no_browser: args.no_browser,
        ..LoginOptions::default()
    }
}

/// How interactive `setup` authenticates.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SetupMethod {
    PersonalToken,
    OAuth,
}

/// Ask which method to use (terminal only). Empty input picks 1.
pub(crate) fn choose_method(prompter: &mut dyn Prompter) -> Result<SetupMethod, CliError> {
    match prompter
        .ask(
            "Authenticate with: [1] Personal API token (pk_…) [2] OAuth app (browser login) [1]: ",
        )?
        .as_str()
    {
        "" | "1" => Ok(SetupMethod::PersonalToken),
        "2" => Ok(SetupMethod::OAuth),
        _ => Err(CliError::ClientError {
            message: "Invalid choice: enter 1 (personal API token) or 2 (OAuth app)".into(),
            status: 0,
        }),
    }
}

pub async fn execute(args: SetupArgs, cli: &Cli) -> Result<(), CliError> {
    setup_with(args, cli, &mut TerminalPrompter).await
}

pub(crate) async fn setup_with(
    args: SetupArgs,
    cli: &Cli,
    prompter: &mut dyn Prompter,
) -> Result<(), CliError> {
    let given_token = args.token.clone().or_else(|| cli.token.clone());
    if args.no_browser && given_token.is_some() {
        return Err(CliError::ClientError {
            message: "setup --no-browser applies to the OAuth login (--oauth or choice 2) and cannot be combined with --token".into(),
            status: 0,
        });
    }
    if args.oauth {
        if given_token.is_some() {
            return Err(CliError::ClientError {
                message: "setup --oauth cannot be combined with --token: --token sets a personal API token, --oauth logs in with an OAuth app".into(),
                status: 0,
            });
        }
        return run_login(oauth_login_options(&args), cli, prompter).await;
    }
    if cli.token_kind == Some(crate::auth_token::TokenKind::Oauth) {
        return Err(CliError::ClientError {
            message: "setup configures personal tokens; use auth login for OAuth, or CLICKUP_OAUTH_TOKEN for an existing OAuth token".into(),
            status: 0,
        });
    }
    let token = match given_token {
        Some(t) => t,
        None if prompter.interactive() => match choose_method(prompter)? {
            SetupMethod::OAuth => {
                return run_login(oauth_login_options(&args), cli, prompter).await
            }
            SetupMethod::PersonalToken => prompt_token_hidden(prompter)?,
        },
        // Piped / redirected: read the token from stdin as before.
        None => prompt_token()?,
    };

    let path = Config::config_path()?;
    // Change only the token and workspace: every other setting (output,
    // [git], the remembered OAuth client ID) is kept. The old [auth] stays
    // until save_token, so a replaced keychain token can be removed. A
    // malformed config is backed up and replaced (setup is how one gets
    // repaired), but only after the token is validated; an unreadable one is
    // an error, reported before any network call.
    let existing = crate::commands::auth_oauth::read_existing_config(&path)?;
    let mut config = existing.config;

    // Validate token by hitting /v2/user
    let client = ClickUpClient::from_cli(&crate::auth_token::AuthToken::personal(&token), cli)?;
    let preferred = preferred_workspace(cli);
    let workspace_id = validate_and_select_workspace(&client, preferred.as_deref(), None).await?;
    config.defaults.workspace_id = Some(workspace_id.clone());
    if let Some(message) = &existing.malformed {
        crate::commands::auth_oauth::replace_malformed(&path, message)?;
    }
    crate::credentials::save_token(
        &mut config,
        &path,
        crate::auth_token::AuthToken::personal(token),
        crate::config::TokenStorage::File,
        &crate::credentials::SystemKeychain,
    )?;

    crate::output::note(
        "config_saved",
        &format!("Config saved to {}", path.display()),
        serde_json::json!({ "path": path.display().to_string() }),
    );
    project_override_notice(&workspace_id);
    Ok(())
}

/// After `setup` or `auth login` saves the global config, say so when the
/// nearest project `.clickup.toml` overrides the saved token or workspace in
/// this directory.
pub(crate) fn project_override_notice(saved_workspace: &str) {
    let Some(project) = Config::project_path() else {
        return;
    };
    match Config::load_if_exists(&project) {
        Ok(Some(config)) => {
            if config.has_credentials() {
                crate::output::note(
                    "project_override",
                    &format!(
                        "note: {} has its own token, which overrides the one just saved when run from here",
                        project.display()
                    ),
                    serde_json::json!({
                        "path": project.display().to_string(),
                        "setting": "token",
                    }),
                );
            }
            if let Some(ws) = config
                .defaults
                .workspace_id
                .filter(|ws| !ws.trim().is_empty() && ws != saved_workspace)
            {
                crate::output::note(
                    "project_override",
                    &format!(
                        "note: {} sets workspace_id = {}, which overrides the saved workspace {} when run from here",
                        project.display(),
                        ws,
                        saved_workspace
                    ),
                    serde_json::json!({
                        "path": project.display().to_string(),
                        "setting": "workspace_id",
                        "workspace_id": ws,
                    }),
                );
            }
        }
        Ok(None) => {}
        Err(e) => crate::output::warning(
            "project_config_unreadable",
            &format!("warning: {} (it applies when run from here)", e),
            serde_json::json!({ "path": project.display().to_string() }),
        ),
    }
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
    crate::output::note(
        "authenticated",
        &format!("Validating... ✓ Authenticated as {}", username),
        serde_json::json!({ "username": username }),
    );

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
            crate::output::note(
                "workspace_selected",
                &format!("Keeping the configured default workspace {}.", id),
                serde_json::json!({ "workspace_id": id, "reason": "configured_default" }),
            );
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
            crate::output::note(
                "workspace_selected",
                &format!(
                    "\nOnly one workspace found — setting as default.\n  {} (ID: {})",
                    name, id
                ),
                serde_json::json!({ "workspace_id": id, "name": name, "reason": "only_workspace" }),
            );
            id.to_string()
        }
        _ => {
            let mut text = String::from("\nFetching workspaces...");
            let mut choices = Vec::new();
            for (i, ws) in teams.iter().enumerate() {
                let id = ws.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let name = ws.get("name").and_then(|v| v.as_str()).unwrap_or("Unknown");
                text.push_str(&format!("\n  [{}] {} (ID: {})", i + 1, name, id));
                choices.push(serde_json::json!({ "id": id, "name": name }));
            }
            crate::output::note(
                "workspace_choices",
                &text,
                serde_json::json!({ "workspaces": choices }),
            );
            // Without a terminal no prompt is printed (it would run into an
            // error line, #195): one piped line still picks the workspace.
            let choice = if io::stdin().is_terminal() {
                prompt_choice(teams.len())?
            } else {
                read_piped_choice(teams.len(), &mut io::stdin().lock())?
            };
            let ws = &teams[choice - 1];
            ws.get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        }
    };

    Ok(workspace_id)
}

/// Terminal prompt for the personal token, without echo.
fn prompt_token_hidden(prompter: &mut dyn Prompter) -> Result<String, CliError> {
    let token = prompter
        .ask_hidden("API Token (Settings > Apps; or use clickup-cli auth login for OAuth): ")
        .map_err(|e| {
            crate::commands::prompt::hidden_input_failed(e, "use setup --token or CLICKUP_TOKEN")
        })?;
    if token.is_empty() {
        return Err(CliError::ConfigError("No token provided".into()));
    }
    Ok(token)
}

/// The token from stdin when it is not interactive (piped or redirected).
/// The prompt is printed only when stdin is a terminal, so a missing token
/// on a closed stdin is reported on its own line (#195).
fn prompt_token() -> Result<String, CliError> {
    if io::stdin().is_terminal() {
        eprint!("API Token (Settings > Apps; or use clickup-cli auth login for OAuth): ");
        io::stderr().flush()?;
    }
    let mut token = String::new();
    io::stdin().read_line(&mut token)?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err(CliError::ConfigError("No token provided".into()));
    }
    Ok(token)
}

fn prompt_choice(max: usize) -> Result<usize, CliError> {
    let ask = || -> io::Result<()> {
        eprint!("\nSelect workspace [1-{}]: ", max);
        io::stderr().flush()
    };
    ask()?;
    read_choice(max, &mut io::stdin().lock(), &mut || ask())
}

/// The error when no workspace can be chosen without a terminal.
fn no_workspace_selected() -> CliError {
    CliError::ClientError {
        message:
            "No workspace selected: stdin is closed. Pass --workspace ID or set CLICKUP_WORKSPACE"
                .into(),
        status: 0,
    }
}

/// Blank lines tolerated at the workspace picker before giving up (a stray
/// Enter can be left in the queue, e.g. after pasting a hidden secret).
const BLANK_LINE_ATTEMPTS: usize = 3;

/// Read a 1-based workspace choice. A closed stdin (EOF, e.g. after
/// `--client-secret @-` consumed it) is a clear error, not "Invalid selection".
/// A blank line asks again (`reprompt`), up to [`BLANK_LINE_ATTEMPTS`]
/// lines in all; non-blank invalid input fails at once, as before.
fn read_choice(
    max: usize,
    input: &mut impl io::BufRead,
    reprompt: &mut dyn FnMut() -> io::Result<()>,
) -> Result<usize, CliError> {
    let mut line = String::new();
    for attempt in 1..=BLANK_LINE_ATTEMPTS {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Err(no_workspace_selected());
        }
        if !line.trim().is_empty() {
            break;
        }
        if attempt < BLANK_LINE_ATTEMPTS {
            reprompt()?;
        }
    }
    parse_choice(&line, max)
}

/// A workspace choice from a non-terminal stdin, read without a prompt.
/// Like [`read_choice`], up to [`BLANK_LINE_ATTEMPTS`] lines are read and
/// leading blank lines are skipped; EOF is the closed-stdin error, and only
/// blank lines mean no choice was given.
fn read_piped_choice(max: usize, input: &mut impl io::BufRead) -> Result<usize, CliError> {
    let mut line = String::new();
    for _ in 0..BLANK_LINE_ATTEMPTS {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Err(no_workspace_selected());
        }
        if !line.trim().is_empty() {
            return parse_choice(&line, max);
        }
    }
    Err(CliError::ClientError {
        message: "No workspace selected: no choice was given. Pass --workspace ID or set CLICKUP_WORKSPACE".into(),
        status: 0,
    })
}

/// A 1-based choice between 1 and `max`.
fn parse_choice(line: &str, max: usize) -> Result<usize, CliError> {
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
    use super::{
        choose_method, oauth_login_options, prompt_token_hidden, read_choice, read_piped_choice,
        SetupArgs, SetupMethod,
    };
    use crate::commands::prompt::testing::FakePrompter;

    #[test]
    fn method_choice_defaults_to_personal_token() {
        for (answer, expected) in [
            ("", SetupMethod::PersonalToken),
            ("1", SetupMethod::PersonalToken),
            ("2", SetupMethod::OAuth),
        ] {
            let mut prompter = FakePrompter::new(true, &[answer]);
            assert_eq!(choose_method(&mut prompter).unwrap(), expected);
            assert!(prompter.asked[0].0.contains("[1] Personal API token"));
            assert!(!prompter.asked[0].1, "the choice is echoed");
        }
        let mut prompter = FakePrompter::new(true, &["3"]);
        let err = choose_method(&mut prompter).unwrap_err();
        assert_eq!(err.exit_code(), 1);
    }

    #[test]
    fn setup_passes_no_browser_to_the_oauth_login() {
        let args = |no_browser| SetupArgs {
            token: None,
            oauth: true,
            no_browser,
        };
        assert!(oauth_login_options(&args(true)).no_browser);
        let defaults = oauth_login_options(&args(false));
        assert!(!defaults.no_browser);
        assert_eq!(defaults.redirect_port, 53682);
    }

    #[test]
    fn unreadable_hidden_token_points_to_setup_token() {
        let mut prompter = FakePrompter::new(true, &[]);
        prompter.hidden_fails = true;
        let err = prompt_token_hidden(&mut prompter).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(
            err.to_string().starts_with(
                "Cannot read hidden input in this terminal; use setup --token or CLICKUP_TOKEN"
            ),
            "{err}"
        );
    }

    #[test]
    fn personal_token_prompt_is_hidden() {
        let mut prompter = FakePrompter::new(true, &["pk_typed"]);
        assert_eq!(prompt_token_hidden(&mut prompter).unwrap(), "pk_typed");
        assert!(prompter.asked[0].1, "the token prompt must not echo");
        let mut prompter = FakePrompter::new(true, &[""]);
        assert!(prompt_token_hidden(&mut prompter)
            .unwrap_err()
            .to_string()
            .contains("No token provided"));
    }

    fn choice(input: &str) -> (Result<usize, crate::error::CliError>, usize) {
        let mut reprompts = 0;
        let result = read_choice(2, &mut std::io::Cursor::new(input.to_string()), &mut || {
            reprompts += 1;
            Ok(())
        });
        (result, reprompts)
    }

    #[test]
    fn blank_lines_at_the_workspace_picker_ask_again() {
        let (result, reprompts) = choice("\n2\n");
        assert_eq!(result.unwrap(), 2);
        assert_eq!(reprompts, 1);
        let (result, reprompts) = choice("\n  \n1\n");
        assert_eq!(result.unwrap(), 1);
        assert_eq!(reprompts, 2);
        // Three blank lines: give up with the usual error.
        let (result, reprompts) = choice("\n\n\n2\n");
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Invalid selection"));
        assert_eq!(reprompts, 2);
        // EOF after a blank line keeps the closed-stdin error.
        let (result, _) = choice("\n");
        assert!(result.unwrap_err().to_string().contains("stdin is closed"));
        // Non-blank invalid input still fails at once, without re-asking.
        let (result, reprompts) = choice("x\n2\n");
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Invalid selection"));
        assert_eq!(reprompts, 0);
        let (result, reprompts) = choice("3\n");
        assert!(result.unwrap_err().to_string().contains("between 1 and 2"));
        assert_eq!(reprompts, 0);
    }

    #[test]
    fn piped_choice_reads_one_line_without_reprompting() {
        let piped =
            |input: &str| read_piped_choice(2, &mut std::io::Cursor::new(input.to_string()));
        assert_eq!(piped("2\n").unwrap(), 2);
        // Leading blank lines are skipped, up to the attempt limit.
        assert_eq!(piped("\n2\n").unwrap(), 2);
        assert_eq!(piped("  \n\n2\n").unwrap(), 2);
        // EOF (also after blank lines) is the closed-stdin error.
        for closed in ["", "\n", "\n\n"] {
            assert_eq!(
                piped(closed).unwrap_err().to_string(),
                "No workspace selected: stdin is closed. Pass --workspace ID or set CLICKUP_WORKSPACE"
            );
        }
        // Only blank lines: no choice was given (stdin is not closed).
        assert_eq!(
            piped("\n\n\n2\n").unwrap_err().to_string(),
            "No workspace selected: no choice was given. Pass --workspace ID or set CLICKUP_WORKSPACE"
        );
        assert!(piped("9\n")
            .unwrap_err()
            .to_string()
            .contains("between 1 and 2"));
        assert!(piped("x\n")
            .unwrap_err()
            .to_string()
            .contains("Invalid selection"));
    }

    #[test]
    fn closed_stdin_names_the_non_interactive_options() {
        let err = choice("").0.unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.hint().is_none());
        assert_eq!(
            err.to_string(),
            "No workspace selected: stdin is closed. Pass --workspace ID or set CLICKUP_WORKSPACE"
        );
        assert_eq!(choice("2\n").0.unwrap(), 2);
    }
}
