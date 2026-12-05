use comfy_table::{ContentArrangement, Table};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Every `--output` mode the CLI accepts.
pub const OUTPUT_MODES: &[&str] = &["table", "json", "json-compact", "csv", "tsv"];

/// Number of writes the CLI's `--dry-run` printed as plan entries instead of
/// sending. While non-zero, command result rendering is suppressed: the
/// response is synthetic, so a table of `-` cells would only mislead.
static DRY_RUN_WRITES: AtomicUsize = AtomicUsize::new(0);

/// Called by the client each time `--dry-run` prints a planned write.
pub fn record_dry_run_write() {
    DRY_RUN_WRITES.fetch_add(1, Ordering::Relaxed);
}

/// How many writes `--dry-run` has planned (and not sent) in this process.
pub fn dry_run_writes() -> usize {
    DRY_RUN_WRITES.load(Ordering::Relaxed)
}

/// Whether command result rendering is suppressed (a dry-run write was
/// planned, so any response is synthetic).
pub fn results_suppressed() -> bool {
    dry_run_writes() > 0
}

/// Print a raw JSON value (pretty), unless results are suppressed.
pub fn print_json(value: &serde_json::Value) {
    if results_suppressed() {
        return;
    }
    println!("{}", serde_json::to_string_pretty(value).unwrap());
}

#[derive(Clone)]
pub struct OutputConfig {
    pub mode: String,
    pub fields: Option<Vec<String>>,
    pub no_header: bool,
    pub quiet: bool,
}

impl OutputConfig {
    pub fn from_cli(mode: &str, fields: &Option<String>, no_header: bool, quiet: bool) -> Self {
        Self {
            mode: mode.to_string(),
            fields: fields
                .as_ref()
                .map(|f| f.split(',').map(|s| s.trim().to_string()).collect()),
            no_header,
            quiet,
        }
    }

    pub fn print_items(
        &self,
        items: &[serde_json::Value],
        default_fields: &[&str],
        id_field: &str,
    ) {
        if results_suppressed() {
            return;
        }
        if self.quiet {
            for item in items {
                if let Some(id) = item.get(id_field).and_then(|v| v.as_str()) {
                    println!("{}", id);
                }
            }
            return;
        }

        let fields: Vec<&str> = match &self.fields {
            Some(f) => f.iter().map(|s| s.as_str()).collect(),
            None => default_fields.to_vec(),
        };

        match self.mode.as_str() {
            "json" => {
                println!("{}", serde_json::to_string_pretty(items).unwrap());
            }
            "json-compact" => {
                let filtered = compact_items(items, &fields);
                println!("{}", serde_json::to_string_pretty(&filtered).unwrap());
            }
            "csv" => {
                // Tabular output always renders every column ("-" when absent), so
                // the optional-omission `?` marker doesn't apply here — just strip
                // it from the header/lookup name.
                let names: Vec<&str> = fields
                    .iter()
                    .map(|&f| f.strip_suffix('?').unwrap_or(f))
                    .collect();
                if !self.no_header {
                    let header: Vec<String> = names.iter().map(|f| csv_field(f)).collect();
                    println!("{}", header.join(","));
                }
                for item in items {
                    let row: Vec<String> = names
                        .iter()
                        .map(|&f| csv_field(&flatten_value(item.get(f))))
                        .collect();
                    println!("{}", row.join(","));
                }
            }
            "tsv" => {
                // Same columns and flattening as the table, one row per line,
                // never truncated; tabs/newlines/backslashes are escaped so a
                // row always splits cleanly on `\t`.
                let names: Vec<&str> = fields
                    .iter()
                    .map(|&f| f.strip_suffix('?').unwrap_or(f))
                    .collect();
                if !self.no_header {
                    let header: Vec<String> = names.iter().map(|f| tsv_field(f)).collect();
                    println!("{}", header.join("\t"));
                }
                for item in items {
                    let row: Vec<String> = names
                        .iter()
                        .map(|&f| tsv_field(&flatten_value(item.get(f))))
                        .collect();
                    println!("{}", row.join("\t"));
                }
            }
            _ => {
                // table (default). Same `?`-stripping as csv, for the same reason.
                let names: Vec<&str> = fields
                    .iter()
                    .map(|&f| f.strip_suffix('?').unwrap_or(f))
                    .collect();
                let mut table = Table::new();
                table.set_content_arrangement(ContentArrangement::Dynamic);
                if !self.no_header {
                    table.set_header(names.iter().map(|f| f.to_string()).collect::<Vec<_>>());
                }
                for item in items {
                    let row: Vec<String> =
                        names.iter().map(|&f| flatten_value(item.get(f))).collect();
                    table.add_row(row);
                }
                println!("{}", table);
            }
        }
    }

    pub fn print_single(&self, item: &serde_json::Value, default_fields: &[&str], id_field: &str) {
        self.print_items(std::slice::from_ref(item), default_fields, id_field);
    }

    /// Print the invitee of a user/guest invite response (see
    /// [`invited_user`]). When the invitee cannot be identified, print a
    /// note (see [`OutputConfig::print_unresolved`]) rather than another
    /// member's row (#174).
    pub fn print_invited(
        &self,
        resp: &serde_json::Value,
        wrapper_key: &str,
        email: &str,
        default_fields: &[&str],
    ) {
        match invited_user(resp, wrapper_key, email) {
            Some(user) => self.print_single(&user, default_fields, "id"),
            None => {
                let note = invite_unidentified_note(email);
                let compact = serde_json::json!({ "invited": email.trim(), "note": note });
                self.print_unresolved(resp, compact, &note);
            }
        }
    }

    /// Report that a write succeeded but the created object could not be
    /// picked out of the response (#174). `-q`, `csv`, `tsv`: nothing on
    /// stdout (so it stays parseable), the note on stderr. `--output json`:
    /// the raw response. `json-compact`: `compact` (the same object the MCP
    /// tool returns). Table: the note as a message line.
    pub fn print_unresolved(
        &self,
        raw: &serde_json::Value,
        compact: serde_json::Value,
        note: &str,
    ) {
        if results_suppressed() {
            return;
        }
        if self.quiet || self.mode == "csv" || self.mode == "tsv" {
            eprintln!("{}", note);
            return;
        }
        match self.mode.as_str() {
            "json" => print_json(raw),
            "json-compact" => println!("{}", serde_json::to_string_pretty(&compact).unwrap()),
            _ => println!("{}", note),
        }
    }

    pub fn print_message(&self, message: &str) {
        if results_suppressed() {
            return;
        }
        if self.mode == "json" {
            println!("{}", serde_json::json!({ "message": message }));
        } else {
            println!("{}", message);
        }
    }
}

/// Return the object under `key` when ClickUp wraps a single resource in an
/// envelope (`{data: {...}}`, `{tag: {...}}`, `{id, webhook: {...}}`),
/// otherwise the response unchanged. Without this the table/csv output
/// looks up top-level fields that only exist inside the wrapper and prints
/// `-` everywhere (#161).
pub fn unwrap_key(resp: serde_json::Value, key: &str) -> serde_json::Value {
    match resp.get(key) {
        Some(inner @ serde_json::Value::Object(_)) => inner.clone(),
        _ => resp,
    }
}

/// Return the `user` object from a `{member: {user}}` / `{guest: {user}}`
/// response (get, update, share/unshare), so the `id`/`username`/`email`/
/// `role` columns resolve (#174): unwrap `wrapper_key`, then `user`. Any
/// level that is missing is skipped.
pub fn unwrap_member_user(resp: serde_json::Value, wrapper_key: &str) -> serde_json::Value {
    unwrap_key(unwrap_key(resp, wrapper_key), "user")
}

/// The invited user in a user/guest invite response (#174). The spec
/// returns the workspace, `{team: {members: [{user}, ...]}}`, which may list
/// other members, so the invitee is the member whose email equals `email`
/// (trimmed, compared case-insensitively). Without an email match, only a
/// lone member with no email is taken as the invitee; the owner (role 1) is
/// never taken. Otherwise `None`, since picking one would report an
/// unrelated member. A `{wrapper_key: {user}}` response is unwrapped like
/// [`unwrap_member_user`].
pub fn invited_user(
    resp: &serde_json::Value,
    wrapper_key: &str,
    email: &str,
) -> Option<serde_json::Value> {
    let want = email.trim().to_lowercase();
    if let Some(members) = resp
        .get("team")
        .and_then(|t| t.get("members"))
        .and_then(|m| m.as_array())
    {
        let email_of = |m: &serde_json::Value| -> String {
            m.get("user")
                .and_then(|u| u.get("email"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_lowercase()
        };
        // An invite never yields the workspace owner (role 1).
        let is_owner = |m: &serde_json::Value| {
            m.get("user")
                .and_then(|u| u.get("role"))
                .is_some_and(|r| r.as_i64() == Some(1) || r.as_str() == Some("1"))
        };
        let by_email = members.iter().find(|m| !is_owner(m) && email_of(m) == want);
        let member = match by_email {
            Some(m) => m,
            // A lone member counts only when it carries no email at all; a
            // different email means it is someone else.
            None if members.len() == 1
                && !is_owner(&members[0])
                && email_of(&members[0]).is_empty() =>
            {
                &members[0]
            }
            None => return None,
        };
        return Some(unwrap_key(member.clone(), "user"));
    }
    let user = unwrap_member_user(resp.clone(), wrapper_key);
    (user.get("id").is_some() || user.get("email").is_some()).then_some(user)
}

/// Message shown when [`invited_user`] cannot pick the invitee out of the
/// response.
pub fn invite_unidentified_note(email: &str) -> String {
    format!(
        "Invited {}; could not identify the new member in the response",
        email.trim()
    )
}

/// Webhook objects report their state as `health.status`, not a top-level
/// `status`; copy it up so the `status` column is populated.
pub fn normalize_webhook(mut webhook: serde_json::Value) -> serde_json::Value {
    if webhook.get("status").is_none_or(|v| v.is_null()) {
        if let Some(status) = webhook.get("health").and_then(|h| h.get("status")).cloned() {
            if let Some(obj) = webhook.as_object_mut() {
                obj.insert("status".into(), status);
            }
        }
    }
    webhook
}

/// Quote a CSV field per RFC 4180: fields containing a comma, double quote,
/// CR or LF are wrapped in double quotes, with embedded quotes doubled.
/// Multi-value cells (e.g. "alice, bob" for several assignees) would
/// otherwise shift every following column.
pub fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Escape a TSV cell: backslash, tab, LF and CR become `\\`, `\t`, `\n`
/// and `\r`, so values never break the row/column structure.
pub fn tsv_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

/// Flatten a list of items to only include the specified fields with flattened values.
/// Returns a JSON array. Used by MCP server for token-efficient responses. Also
/// reached by the CLI's `--output json-compact` mode with user-supplied `--fields`,
/// so the trailing-`?` marker described below applies there too.
///
/// A field name with a trailing `?` (e.g. `"custom_id?"`) is optional: it is
/// emitted under the name without the marker, and only when the source value
/// is present and non-null. All other fields are always emitted, with `"-"`
/// as the placeholder for missing/null values.
///
/// The trailing `?` is always interpreted as this optional marker, so a field
/// literally named with a trailing `?` cannot be projected verbatim.
pub fn compact_items(items: &[serde_json::Value], fields: &[&str]) -> serde_json::Value {
    let compacted: Vec<serde_json::Value> = items
        .iter()
        .map(|item| {
            let mut obj = serde_json::Map::new();
            for &field in fields {
                if let Some(key) = field.strip_suffix('?') {
                    match item.get(key) {
                        None | Some(serde_json::Value::Null) => {}
                        Some(v) => {
                            let val = flatten_value(Some(v));
                            obj.insert(key.to_string(), serde_json::Value::String(val));
                        }
                    }
                } else {
                    let val = flatten_value(item.get(field));
                    obj.insert(field.to_string(), serde_json::Value::String(val));
                }
            }
            serde_json::Value::Object(obj)
        })
        .collect();
    serde_json::Value::Array(compacted)
}

pub fn flatten_value(value: Option<&serde_json::Value>) -> String {
    match value {
        None | Some(serde_json::Value::Null) => "-".to_string(),
        Some(serde_json::Value::String(s)) => {
            // Try to parse as Unix millisecond timestamp
            if let Ok(ms) = s.parse::<i64>() {
                if ms > 1_000_000_000_000 && ms < 10_000_000_000_000 {
                    if let Ok(ts) = jiff::Timestamp::from_millisecond(ms) {
                        return ts.strftime("%Y-%m-%d").to_string();
                    }
                }
            }
            s.clone()
        }
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(serde_json::Value::Array(arr)) => {
            // For arrays of objects with "username" field (assignees)
            let items: Vec<String> = arr
                .iter()
                .map(|v| {
                    if let Some(username) = v.get("username").and_then(|u| u.as_str()) {
                        username.to_string()
                    } else if let Some(s) = v.as_str() {
                        s.to_string()
                    } else {
                        v.to_string()
                    }
                })
                .collect();
            if items.is_empty() {
                "-".to_string()
            } else {
                items.join(", ")
            }
        }
        Some(serde_json::Value::Object(obj)) => {
            // Flatten nested objects: status.status, priority.priority
            if let Some(inner) = obj.get("status").and_then(|v| v.as_str()) {
                inner.to_string()
            } else if let Some(inner) = obj.get("priority").and_then(|v| v.as_str()) {
                inner.to_string()
            } else if let Some(name) = obj.get("name").and_then(|v| v.as_str()) {
                name.to_string()
            } else if let Some(username) = obj.get("username").and_then(|v| v.as_str()) {
                username.to_string()
            } else {
                serde_json::to_string(&serde_json::Value::Object(obj.clone())).unwrap()
            }
        }
    }
}
