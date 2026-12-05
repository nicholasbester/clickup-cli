pub mod acl;
pub mod agent_config;
pub mod api;
pub mod attachment;
pub mod audit_log;
pub mod auth;
pub mod auth_oauth;
pub mod chat;
pub mod checklist;
pub mod comment;
pub mod completions;
pub mod doc;
pub mod field;
pub mod folder;
pub mod goal;
pub mod group;
pub mod guest;
pub mod list;
pub mod mcp_cmd;
pub mod member;
pub mod pagination;
pub mod prompt;
pub mod role;
pub mod setup;
pub mod shared;
pub mod space;
pub mod status;
pub mod tag;
pub mod task;
pub mod task_type;
pub mod template;
pub mod time;
pub mod user;
pub mod view;
pub mod webhook;
pub mod workspace;

/// The error for an update that names nothing to change (#176). Sending
/// `{}` is at best a no-op and at worst resets fields ClickUp treats as
/// required (a bodiless `space update` turned off multiple assignees), so
/// it is refused locally before any request.
pub(crate) fn no_changes(command: &str, options: &str) -> crate::error::CliError {
    crate::error::CliError::ClientError {
        message: format!(
            "{}: nothing to update; pass at least one of {}",
            command, options
        ),
        status: 0,
    }
}
