use comfy_table::{ContentArrangement, Table};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Every `--output` mode the CLI accepts.
pub const OUTPUT_MODES: &[&str] = &["table", "json", "json-compact", "csv", "tsv"];

/// Whether `mode` emits JSON (`json` or `json-compact`): errors and
/// non-tabular results must then be JSON too.
pub fn is_json_mode(mode: &str) -> bool {
    matches!(mode, "json" | "json-compact")
}

/// Whether stderr diagnostics are JSON Lines (`--output json`/`json-compact`,
/// #195). Set once at startup by [`set_stderr_mode`].
static STDERR_JSON: AtomicBool = AtomicBool::new(false);

/// Choose how [`note`] and [`warning`] print, from the resolved output mode.
/// Call once at startup, before any request is sent.
pub fn set_stderr_mode(mode: &str) {
    STDERR_JSON.store(is_json_mode(mode), Ordering::Relaxed);
}

/// Whether stderr diagnostics are printed as JSON Lines.
pub fn stderr_is_json() -> bool {
    STDERR_JSON.load(Ordering::Relaxed)
}

/// A stderr note (retry, progress, pagination or status information).
///
/// `text` is the plain-text line printed as-is in table/csv/tsv mode. In
/// json/json-compact mode one compact JSON object goes on its own line
/// instead: `{"note": code, "message": text, ...fields}`, with a leading
/// `note: ` dropped from the message and surrounding whitespace trimmed.
/// `fields` is a JSON object (or null); the codes and their fields are
/// listed in docs/commands.md.
pub fn note(code: &str, text: &str, fields: serde_json::Value) {
    diagnostic("note", code, text, None, fields);
}

/// A stderr warning: like [`note`], keyed `"warning"` in JSON mode.
pub fn warning(code: &str, text: &str, fields: serde_json::Value) {
    diagnostic("warning", code, text, None, fields);
}

/// A warning whose JSON `message` differs from its plain-text `text` (for
/// example when the text embeds a hint that JSON carries as its own field).
pub fn warning_with_message(code: &str, text: &str, message: &str, fields: serde_json::Value) {
    diagnostic("warning", code, text, Some(message), fields);
}

fn diagnostic(
    level: &str,
    code: &str,
    text: &str,
    message: Option<&str>,
    fields: serde_json::Value,
) {
    if stderr_is_json() {
        eprintln!(
            "{}",
            diagnostic_json(level, code, message.unwrap_or(text), fields)
        );
    } else {
        eprintln!("{}", text);
    }
}

/// Keys a diagnostic's `fields` may not set: the level keys and `message`
/// belong to the diagnostic itself, and `error` marks the final error object.
const RESERVED_DIAGNOSTIC_KEYS: &[&str] = &["note", "warning", "message", "error"];

/// The one-line JSON form of a diagnostic (see [`note`]). A field named
/// like a reserved key (`note`, `warning`, `message`, `error`) is dropped
/// (and fails a debug assertion), so a note can never pose as the error.
pub fn diagnostic_json(level: &str, code: &str, text: &str, fields: serde_json::Value) -> String {
    let text = text.trim();
    let message = ["note: ", "warning: ", "Warning: "]
        .iter()
        .find_map(|p| text.strip_prefix(p))
        .unwrap_or(text);
    let mut obj = serde_json::Map::new();
    obj.insert(level.into(), code.into());
    obj.insert("message".into(), message.into());
    if let serde_json::Value::Object(extra) = fields {
        for (key, value) in extra {
            let reserved = RESERVED_DIAGNOSTIC_KEYS.contains(&key.as_str());
            debug_assert!(!reserved, "diagnostic field '{key}' is reserved");
            if !reserved {
                obj.insert(key, value);
            }
        }
    }
    serde_json::Value::Object(obj).to_string()
}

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

/// Global `--limit`, applied by [`OutputConfig::print_items`] to every list
/// so non-paginated lists honour it too (#173). `usize::MAX` = no limit.
static LIST_LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Set the `--limit` every printed list is capped to. Call once at startup.
pub fn set_list_limit(limit: Option<usize>) {
    LIST_LIMIT.store(limit.unwrap_or(usize::MAX), Ordering::Relaxed);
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
        let limit = LIST_LIMIT.load(Ordering::Relaxed);
        self.render_items(&items[..items.len().min(limit)], default_fields, id_field);
    }

    fn render_items(&self, items: &[serde_json::Value], default_fields: &[&str], id_field: &str) {
        if self.quiet {
            // IDs may be JSON strings or numbers (member, user, role and
            // task-type IDs are integers); print both, raw (#170).
            for item in items {
                match item.get(id_field) {
                    Some(serde_json::Value::String(id)) => println!("{}", id),
                    Some(serde_json::Value::Number(id)) => println!("{}", id),
                    _ => {}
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
                        .map(|&f| csv_field(&flatten_field(item, f)))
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
                        .map(|&f| tsv_field(&flatten_field(item, f)))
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
                    let row: Vec<String> = names.iter().map(|&f| flatten_field(item, f)).collect();
                    table.add_row(row);
                }
                println!("{}", table);
            }
        }
    }

    pub fn print_single(&self, item: &serde_json::Value, default_fields: &[&str], id_field: &str) {
        // A single resource is not a list: `--limit` never hides it.
        if results_suppressed() {
            return;
        }
        self.render_items(std::slice::from_ref(item), default_fields, id_field);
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
            crate::output::note("unresolved_result", note, serde_json::Value::Null);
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
        if is_json_mode(&self.mode) {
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
                        Some(_) => {
                            let val = flatten_field_compact(item, key);
                            obj.insert(key.to_string(), serde_json::Value::String(val));
                        }
                    }
                } else {
                    let val = flatten_field_compact(item, field);
                    obj.insert(field.to_string(), serde_json::Value::String(val));
                }
            }
            serde_json::Value::Object(obj)
        })
        .collect();
    serde_json::Value::Array(compacted)
}

/// Flatten `item[field]` for table / csv / tsv output. Like [`flatten_value`],
/// with field-aware timestamp handling:
/// - ID fields (`id`, `*_id`, camelCase `*Id`, `userid`) are never rendered
///   as timestamps, even when an ID happens to fall in the millisecond range;
/// - numeric (non-string) values are only treated as timestamps when the
///   field name looks like a date (see [`is_date_like_field`]);
/// - a timestamp whose companion flag `<field>_time` is `false` (ClickUp's
///   `due_date_time` / `start_date_time`, meaning "date only") renders as a
///   bare date.
///
/// Timestamps render in local time as `YYYY-MM-DD HH:MM`.
pub fn flatten_field(item: &serde_json::Value, field: &str) -> String {
    flatten_field_styled(item, field, TsStyle::Human)
}

/// Like [`flatten_field`], but timestamps render as RFC 3339 with the local
/// offset (`2026-03-10T04:00:00+05:30`, `Z` for UTC) so an agent can turn
/// them back into an exact instant. Used by `compact_items`, i.e.
/// `--output json-compact` and every MCP compact response.
pub fn flatten_field_compact(item: &serde_json::Value, field: &str) -> String {
    flatten_field_styled(item, field, TsStyle::Machine)
}

fn flatten_field_styled(item: &serde_json::Value, field: &str, style: TsStyle) -> String {
    let value = item.get(field);
    let ts = if is_id_field(field) {
        None
    } else {
        value.and_then(|v| match v {
            serde_json::Value::Number(_) if !is_date_like_field(field) => None,
            v => as_ms_timestamp(v),
        })
    };
    if let Some(ms) = ts {
        let date_only = matches!(
            item.get(format!("{field}_time")),
            Some(serde_json::Value::Bool(false))
        );
        if let Some(s) = format_timestamp_ms(ms, date_only, style, &local_tz()) {
            return s;
        }
    }
    flatten_with(value, false)
}

/// ID-valued field names, never formatted as timestamps.
fn is_id_field(field: &str) -> bool {
    field == "id"
        || field.ends_with("_id")
        || field.ends_with("Id")
        || field.eq_ignore_ascii_case("userid")
}

/// Field names whose numeric values are formatted as timestamps: `date*`,
/// `*_date`, `*date_*`, `start`, `end`, `since`, `*_at`, `due*`, `timestamp`,
/// and camelCase `*At` / `*Time` (`createdAt`, `eventTime`, `startTime`).
pub fn is_date_like_field(field: &str) -> bool {
    if field.ends_with("At") || field.ends_with("Time") {
        return true;
    }
    let f = field.to_ascii_lowercase();
    f.starts_with("date")
        || f.ends_with("_date")
        || f.contains("date_")
        || f.ends_with("_at")
        || f.starts_with("due")
        || matches!(f.as_str(), "start" | "end" | "since" | "timestamp")
}

/// How a timestamp is rendered.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TsStyle {
    /// `YYYY-MM-DD HH:MM` in local time (table, csv, tsv).
    Human,
    /// RFC 3339 with the local offset, `Z` for UTC (json-compact, MCP).
    Machine,
}

/// The value as Unix milliseconds, when it is a string or integer in the
/// plausible ms-timestamp range (2001-09-09 .. 2286-11-20).
fn as_ms_timestamp(value: &serde_json::Value) -> Option<i64> {
    let ms = match value {
        serde_json::Value::String(s) => s.parse::<i64>().ok()?,
        serde_json::Value::Number(n) => n.as_i64()?,
        _ => return None,
    };
    (ms > 1_000_000_000_000 && ms < 10_000_000_000_000).then_some(ms)
}

/// Render a Unix-ms timestamp in `tz`. `date_only` gives `YYYY-MM-DD` in
/// both styles; otherwise `Human` gives `YYYY-MM-DD HH:MM` and `Machine`
/// gives RFC 3339 with the offset (`2026-03-10T04:00:00+05:30`, fractional
/// seconds only when non-zero, `Z` when the offset is zero).
pub fn format_timestamp_ms(
    ms: i64,
    date_only: bool,
    style: TsStyle,
    tz: &jiff::tz::TimeZone,
) -> Option<String> {
    let zdt = jiff::Timestamp::from_millisecond(ms)
        .ok()?
        .to_zoned_datetime(tz.clone());
    if date_only {
        return Some(zdt.strftime("%Y-%m-%d").to_string());
    }
    match style {
        TsStyle::Human => Some(zdt.strftime("%Y-%m-%d %H:%M").to_string()),
        TsStyle::Machine => {
            let s = zdt.strftime("%Y-%m-%dT%H:%M:%S%.f%:z").to_string();
            Some(match s.strip_suffix("+00:00") {
                Some(head) => format!("{head}Z"),
                None => s,
            })
        }
    }
}

/// The machine's local timezone (honours `TZ`), falling back to UTC.
fn local_tz() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC)
}

/// Flatten a value with no field context. A string holding a Unix-ms
/// timestamp renders as local `YYYY-MM-DD HH:MM`; numbers are left alone
/// (without a field name there is no telling a timestamp from an ID).
pub fn flatten_value(value: Option<&serde_json::Value>) -> String {
    flatten_with(value, true)
}

fn flatten_with(value: Option<&serde_json::Value>, string_ts: bool) -> String {
    if string_ts {
        if let Some(v @ serde_json::Value::String(_)) = value {
            if let Some(ms) = as_ms_timestamp(v) {
                if let Some(out) = format_timestamp_ms(ms, false, TsStyle::Human, &local_tz()) {
                    return out;
                }
            }
        }
    }
    match value {
        None | Some(serde_json::Value::Null) => "-".to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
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
