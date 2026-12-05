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
        // A single resource is not a list: `--limit` never hides it.
        if results_suppressed() {
            return;
        }
        self.render_items(std::slice::from_ref(item), default_fields, id_field);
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
