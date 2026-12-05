use clap::Parser;
use clickup_cli::{commands, Cli, Commands};

/// Stack size for the thread that parses arguments and drives the runtime.
///
/// The clap command tree (~130 subcommands) and the dispatch future in `run`
/// need well over 1 MiB of stack in debug builds. That is Windows' default
/// main-thread stack, so every invocation (even `--version`) aborted with a
/// stack overflow there. 8 MiB matches the Linux/macOS main-thread default.
const MAIN_STACK_SIZE: usize = 8 * 1024 * 1024;

fn main() {
    let handle = std::thread::Builder::new()
        .name("main".into())
        .stack_size(MAIN_STACK_SIZE)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime")
                .block_on(async_main())
        })
        .expect("failed to spawn main thread");
    // `async_main` always ends in `process::exit`; reaching here means the
    // thread panicked, so propagate the panic.
    if let Err(panic) = handle.join() {
        std::panic::resume_unwind(panic);
    }
}

async fn async_main() {
    // Cli::parse() would exit(2) on usage errors — clap's default — but the
    // documented exit-code contract reserves 2 for auth errors (401/403) and
    // maps bad input to 1 (issue #109). Map usage errors to 1 ourselves;
    // --help/--version (use_stderr() == false) keep printing to stdout with
    // exit 0, rendered by clap exactly as parse() would.
    let mut cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            if !e.use_stderr() {
                let _ = e.print();
                std::process::exit(0);
            }
            // A usage error under a JSON mode (from a pre-scan of argv for
            // --output, else CLICKUP_OUTPUT) is the usual one-line JSON
            // error, so stderr stays parseable (#195).
            let mode = clickup_cli::prescan_output_mode(std::env::args_os().skip(1));
            if clickup_cli::output::is_json_mode(&mode) {
                let (message, hint) = usage_error_parts(&e);
                clickup_cli::error::CliError::Usage { message, hint }.print(&mode);
            } else {
                let _ = e.print();
            }
            std::process::exit(1);
        }
    };
    if let Err(e) = cli.resolve_globals() {
        // The output mode itself is what failed to resolve (an unknown
        // --output value): report it in the mode CLICKUP_OUTPUT or the
        // config would give.
        let mode = clickup_cli::output_mode_without_flag();
        e.print(&mode);
        std::process::exit(e.exit_code());
    }
    // Box the dispatch future (as large as the biggest command future) so it
    // lives on the heap rather than the block_on caller's stack.
    let exit_code = Box::pin(run(cli)).await;
    std::process::exit(exit_code);
}

/// The JSON `message` and `hint` of a usage error: clap's first paragraph
/// (without `error: `) and the tip, usage and help paragraphs after it. A group
/// run without its subcommand (`task`) makes clap print the group's help
/// instead of an error line, so the message then says a subcommand is
/// required and the whole help is the hint.
fn usage_error_parts(e: &clap::Error) -> (String, String) {
    let text = e.to_string();
    let text = text.trim();
    if e.kind() == clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
        let command = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("Usage: "))
            .map(|usage| {
                usage
                    .split_whitespace()
                    .take_while(|w| !w.starts_with('[') && !w.starts_with('<'))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_else(|| "clickup-cli".to_string());
        return (
            format!(
                "'{}' requires a subcommand but one was not provided",
                command
            ),
            text.to_string(),
        );
    }
    let text = text.strip_prefix("error: ").unwrap_or(text);
    // The first paragraph (up to a blank line) is the message, so an
    // indented list of missing arguments stays with it.
    let (message, hint) = text.split_once("\n\n").unwrap_or((text, ""));
    (message.trim().to_string(), hint.trim().to_string())
}

async fn run(mut cli: Cli) -> i32 {
    use std::mem;
    // `mcp serve` keeps plain-text stderr whatever the output mode: stdout
    // carries the protocol, and stderr is its log (#195).
    let output = if matches!(cli.command, Commands::Mcp { .. }) {
        "table".to_string()
    } else {
        cli.output.clone()
    };
    clickup_cli::output::set_list_limit(cli.limit);
    clickup_cli::output::set_stderr_mode(&output);
    if let Err(e) = commands::pagination::check_pagination_flags(&cli, &cli.command) {
        e.print(&output);
        return e.exit_code();
    }
    // Replace command with a dummy so we can borrow cli while owning command.
    // We use a placeholder Commands::Setup variant temporarily.
    let command = mem::replace(
        &mut cli.command,
        Commands::Setup(commands::setup::SetupArgs {
            token: None,
            oauth: false,
            no_browser: false,
        }),
    );
    let result = match command {
        Commands::Setup(args) => commands::setup::execute(args, &cli).await,
        Commands::Auth { command } => commands::auth::execute(command, &cli).await,
        Commands::Workspace { command } => commands::workspace::execute(command, &cli).await,
        Commands::Space { command } => commands::space::execute(command, &cli).await,
        Commands::Folder { command } => commands::folder::execute(command, &cli).await,
        Commands::List { command } => commands::list::execute(command, &cli).await,
        Commands::Task { command } => commands::task::execute(command, &cli).await,
        Commands::Checklist { command } => commands::checklist::execute(command, &cli).await,
        Commands::Comment { command } => commands::comment::execute(command, &cli).await,
        Commands::Tag { command } => commands::tag::execute(command, &cli).await,
        Commands::Field { command } => commands::field::execute(command, &cli).await,
        Commands::TaskType { command } => commands::task_type::execute(command, &cli).await,
        Commands::Attachment { command } => commands::attachment::execute(command, &cli).await,
        Commands::Time { command } => commands::time::execute(command, &cli).await,
        Commands::Goal { command } => commands::goal::execute(command, &cli).await,
        Commands::View { command } => commands::view::execute(command, &cli).await,
        Commands::Member { command } => commands::member::execute(command, &cli).await,
        Commands::User { command } => commands::user::execute(command, &cli).await,
        Commands::Chat { command } => commands::chat::execute(command, &cli).await,
        Commands::Doc { command } => commands::doc::execute(command, &cli).await,
        Commands::Webhook { command } => commands::webhook::execute(command, &cli).await,
        Commands::Template { command } => commands::template::execute(command, &cli).await,
        Commands::Guest { command } => commands::guest::execute(command, &cli).await,
        Commands::Group { command } => commands::group::execute(command, &cli).await,
        Commands::Role { command } => commands::role::execute(command, &cli).await,
        Commands::Shared { command } => commands::shared::execute(command, &cli).await,
        Commands::AuditLog { command } => commands::audit_log::execute(command, &cli).await,
        Commands::Acl { command } => commands::acl::execute(command, &cli).await,
        Commands::Api(args) => commands::api::execute(args, &cli).await,
        Commands::AgentConfig { command } => commands::agent_config::execute(command, &cli).await,
        Commands::Mcp { command } => commands::mcp_cmd::execute(command, &cli).await,
        Commands::Status => commands::status::execute(&cli).await,
        Commands::Completions { shell } => commands::completions::execute(shell),
    };
    let planned = clickup_cli::output::dry_run_writes();
    if planned > 0 {
        clickup_cli::output::note(
            "dry_run",
            &format!(
                "Dry run: {} write request(s) printed above were not sent (reads still ran).",
                planned
            ),
            serde_json::json!({ "writes": planned }),
        );
    }
    match result {
        Ok(()) => 0,
        Err(e) => {
            e.print(&output);
            e.exit_code()
        }
    }
}
