use crate::client::ClickUpClient;
use crate::commands::auth::resolve_token;
use crate::commands::workspace::resolve_workspace;
use crate::error::CliError;
use crate::output::OutputConfig;
use crate::Cli;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum UserCommands {
    /// Invite a user to the workspace
    Invite {
        /// Email address
        #[arg(long)]
        email: String,
        /// Grant admin role
        #[arg(long)]
        admin: bool,
        /// Custom role ID
        #[arg(long)]
        custom_role_id: Option<u64>,
    },
    /// Get a workspace member by user ID
    Get {
        /// User ID
        id: String,
    },
    /// Update a workspace member
    Update {
        /// User ID
        id: String,
        /// New username
        #[arg(long)]
        username: Option<String>,
        /// Set admin role
        #[arg(long)]
        admin: Option<bool>,
        /// Custom role ID
        #[arg(long)]
        custom_role_id: Option<u64>,
    },
    /// Remove a user from the workspace
    Remove {
        /// User ID
        id: String,
    },
}

const USER_FIELDS: &[&str] = &["id", "username", "email", "role"];

/// Build a complete Edit User body. ClickUp's spec requires username,
/// admin and custom_role_id, so the member is fetched and the values not
/// being changed are sent back (#176): `admin` from the member's role
/// (1 owner / 2 admin), `custom_role_id` from its custom role when it has
/// one, except when the requested `admin` differs from the current state
/// (a custom role is tied to the old role, so it is then only sent when
/// given explicitly; passing the current `admin` value keeps it). A null username
/// (a pending invite) is left out. With all three fields given there is
/// nothing to fetch. Refuses rather than guess when the read has no
/// username field at all, or no role while `admin` isn't being set.
pub(crate) async fn full_user_update_body(
    client: &ClickUpClient,
    ws_id: &str,
    user_id: &str,
    changes: serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Value, CliError> {
    if ["username", "admin", "custom_role_id"]
        .iter()
        .all(|k| changes.contains_key(*k))
    {
        return Ok(serde_json::Value::Object(changes));
    }
    let resp = client
        .get(&format!("/v2/team/{}/user/{}", ws_id, user_id))
        .await?;
    let member = resp.get("member").cloned().unwrap_or(resp);
    let user = member.get("user").cloned().unwrap_or(member);
    let unreadable = || CliError::ClientError {
        message: format!(
            "could not read the current settings of user {}; refusing to send a partial update \
             (pass --username, --admin and --custom-role-id together to set them all)",
            user_id
        ),
        status: 0,
    };
    let mut body = serde_json::Map::new();
    match user.get("username") {
        Some(serde_json::Value::String(u)) if !u.is_empty() => {
            body.insert("username".into(), serde_json::json!(u));
        }
        // A pending invite has no username yet: leave it out.
        Some(serde_json::Value::Null) | Some(serde_json::Value::String(_)) => {}
        _ if changes.contains_key("username") => {}
        _ => return Err(unreadable()),
    }
    let current_admin = user
        .get("role")
        .and_then(|v| v.as_i64())
        .map(|role| role == 1 || role == 2);
    match current_admin {
        Some(admin) => {
            body.insert("admin".into(), serde_json::json!(admin));
        }
        None if changes.contains_key("admin") => {}
        None => return Err(unreadable()),
    }
    // The admin state is really changing only when the requested value
    // differs from the current one (an unknown current state counts as a
    // change); re-asserting the same value keeps the custom role.
    let admin_changes = changes
        .get("admin")
        .is_some_and(|a| current_admin.is_none_or(|cur| a.as_bool() != Some(cur)));
    let carried_role = user
        .get("custom_role")
        .and_then(|c| c.get("id"))
        .and_then(|v| v.as_i64());
    if let (Some(r), false) = (carried_role, admin_changes) {
        body.insert("custom_role_id".into(), serde_json::json!(r));
    }
    body.extend(changes);
    Ok(serde_json::Value::Object(body))
}

pub async fn execute(command: UserCommands, cli: &Cli) -> Result<(), CliError> {
    let token = resolve_token(cli)?;
    let client = ClickUpClient::from_cli(&token, cli)?;
    let output = OutputConfig::from_cli(&cli.output, &cli.fields, cli.no_header, cli.quiet);
    let ws_id = resolve_workspace(cli)?;

    match command {
        UserCommands::Invite {
            email,
            admin,
            custom_role_id,
        } => {
            let mut body = serde_json::json!({
                "email": email,
                "admin": admin,
            });
            if let Some(r) = custom_role_id {
                body["custom_role_id"] = serde_json::Value::Number(r.into());
            }
            let resp = client
                .post(&format!("/v2/team/{}/user", ws_id), &body)
                .await?;
            let member = resp.get("member").cloned().unwrap_or(resp);
            let user = member.get("user").cloned().unwrap_or(member);
            output.print_single(&user, USER_FIELDS, "id");
            Ok(())
        }
        UserCommands::Get { id } => {
            let resp = client
                .get(&format!("/v2/team/{}/user/{}", ws_id, id))
                .await?;
            let member = resp.get("member").cloned().unwrap_or(resp);
            let user = member.get("user").cloned().unwrap_or(member);
            output.print_single(&user, USER_FIELDS, "id");
            Ok(())
        }
        UserCommands::Update {
            id,
            username,
            admin,
            custom_role_id,
        } => {
            let mut body = serde_json::Map::new();
            if let Some(u) = username {
                body.insert("username".into(), serde_json::Value::String(u));
            }
            if let Some(a) = admin {
                body.insert("admin".into(), serde_json::Value::Bool(a));
            }
            if let Some(r) = custom_role_id {
                body.insert("custom_role_id".into(), serde_json::Value::Number(r.into()));
            }
            if body.is_empty() {
                return Err(super::no_changes(
                    "user update",
                    "--username, --admin, --custom-role-id",
                ));
            }
            let body = full_user_update_body(&client, &ws_id, &id, body).await?;
            let resp = client
                .put(&format!("/v2/team/{}/user/{}", ws_id, id), &body)
                .await?;
            let member = resp.get("member").cloned().unwrap_or(resp);
            let user = member.get("user").cloned().unwrap_or(member);
            output.print_single(&user, USER_FIELDS, "id");
            Ok(())
        }
        UserCommands::Remove { id } => {
            client
                .delete(&format!("/v2/team/{}/user/{}", ws_id, id))
                .await?;
            output.print_message(&format!("User {} removed from workspace", id));
            Ok(())
        }
    }
}
