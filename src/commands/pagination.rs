//! CLI-side pagination walkers.
//!
//! Mirror of `crate::mcp::pagination`, but tuned for the CLI's output model:
//! these helpers walk pages and return the accumulated raw items as a
//! `Vec<Value>` so the existing `OutputConfig::print_items` machinery can
//! format them as tables, JSON, or CSV. No compaction, no envelope — just
//! the loop logic and termination handling shared across every paginated
//! CLI command.
//!
//! ## Contract
//!
//! Every walker respects the global pagination flags on [`crate::Cli`]:
//! - `--all`: auto-fetch pages until natural termination or `--limit` hit.
//! - `--limit N`: cap total items returned across pages.
//! - `--page N` (page-style only): manual page selection. With `--all`,
//!   the starting page.
//! - `--cursor X` (cursor-style only): manual cursor. With `--all`, the
//!   starting cursor.
//! - `--start MS` + `--start-id ID` (start-id-style only): manual boundary
//!   pair. With `--all`, the starting boundary.
//!
//! `--limit` is enforced **after** walking, so `--all --limit 500` returns
//! up to 500 items across N pages rather than truncating the first page to
//! 500. A hard cap of 100 pages prevents runaway loops.
//!
//! ## Truncation is never silent (#173)
//!
//! Stdout keeps its shape (a bare list in every output mode), so the walkers
//! report incomplete results on **stderr**:
//! - `warning: stopped after 100 pages ...` when `--all` hits the page cap
//!   while the server still has more, with the flags to resume from;
//! - `warning: pages N-1 and N repeated earlier results ...` (`requests N-1
//!   and N` for walkers without page numbers) when two pages
//!   in a row add no new IDs (a server ignoring the page parameter), which
//!   ends the walk; a single repeated page is dropped and the walk goes on;
//! - `note: more results ...` when the server signals that a single page
//!   (no `--all`) is not the last one, naming the `--page` / `--cursor` /
//!   `--start` / `--page-timestamp` value for the next page. Endpoints with
//!   no such signal (task templates) get no note.

use crate::client::{encode_query_value, ClickUpClient};
use crate::error::CliError;
use crate::{Cli, Commands};
use serde_json::Value;
use std::collections::HashSet;

/// Hard cap on how many pages a single `--all` invocation will fetch.
/// Guards against runaway loops on misbehaving cursor endpoints.
pub const MAX_PAGES: usize = 100;

/// Extract an array from a JSON response, trying multiple candidate keys
/// in order. Returns `None` if no candidate key holds an array, falling
/// back to checking whether the whole response is itself a bare array.
fn extract_array(resp: &Value, keys: &[&str]) -> Option<Vec<Value>> {
    for key in keys {
        if let Some(arr) = resp.get(key).and_then(|v| v.as_array()) {
            return Some(arr.clone());
        }
    }
    if let Some(arr) = resp.as_array() {
        return Some(arr.clone());
    }
    None
}

/// What [`RepeatGuard::observe`] concluded about a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageCheck {
    /// The page has at least one new ID (or an item without one): keep it.
    New,
    /// Every ID was already seen. Drop the page's items (they are
    /// duplicates) but keep walking: one such page can be a benign overlap.
    Repeat,
    /// A second fully repeated page in a row: the server is looping (for
    /// example ignoring `page=`). Stop the walk.
    Stop,
}

/// Safety net against a server that keeps returning the same page:
/// remembers every item ID seen. A page whose items are *all* already seen
/// is a repeat; two repeats in a row stop the walk. A page with an item
/// lacking an `id` is never treated as a repeat, so ID-less endpoints walk
/// exactly as before. Shared with `crate::mcp::pagination`.
#[derive(Default)]
pub struct RepeatGuard {
    seen: HashSet<String>,
    consecutive: usize,
}

impl RepeatGuard {
    /// Record `items` and classify the page.
    pub fn observe(&mut self, items: &[Value]) -> PageCheck {
        let ids: Option<Vec<String>> = items
            .iter()
            .map(|item| match item.get("id") {
                Some(Value::String(s)) => Some(s.clone()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            })
            .collect();
        let repeat = match ids {
            Some(ids) if !ids.is_empty() => {
                let all_seen = ids.iter().all(|id| self.seen.contains(id));
                self.seen.extend(ids);
                all_seen
            }
            _ => false,
        };
        if !repeat {
            self.consecutive = 0;
            return PageCheck::New;
        }
        self.consecutive += 1;
        if self.consecutive >= 2 {
            PageCheck::Stop
        } else {
            PageCheck::Repeat
        }
    }
}

/// Quote a value for a POSIX shell when it holds anything beyond a safe
/// set of characters, so a printed `--cursor` hint can be pasted as-is.
pub fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_=.:/+,@%".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

fn warn_cap(resume: &str) {
    crate::output::warning(
        "page_cap",
        &format!(
            "warning: stopped after {} pages (the --all cap); more results exist. Resume with {}",
            MAX_PAGES, resume
        ),
        serde_json::json!({ "pages": MAX_PAGES, "next": resume }),
    );
}

/// The "more results exist" note; `next` is the flags that fetch the next
/// page (`None` when the boundary could not be read).
fn note_more(text: &str, next: Option<&str>) {
    crate::output::note("more_results", text, serde_json::json!({ "next": next }));
}

/// `what` names the two repeated fetches, e.g. "pages 6 and 7" or
/// "requests 2 and 3" (walkers without page numbers).
fn warn_repeat(what: &str) {
    crate::output::warning(
        "repeated_page",
        &format!(
            "warning: {} repeated earlier results (no new IDs); stopped the walk, results may be incomplete",
            what
        ),
        serde_json::json!({ "repeated": what }),
    );
}

/// "requests N-1 and N" for walkers that have no page number.
fn requests_label(fetched: usize) -> String {
    format!("requests {} and {}", fetched - 1, fetched)
}

/// Apply `--limit` and report whether it was reached. The caller asked for
/// at most that many items, so a "more results" note would only be noise
/// (and a resume cursor would skip any dropped items).
fn apply_limit(cli: &Cli, collected: &mut Vec<Value>) -> bool {
    match cli.limit {
        Some(limit) if collected.len() >= limit => {
            collected.truncate(limit);
            true
        }
        _ => false,
    }
}

/// Page-based walker for v2 endpoints (`?page=N`, response carries
/// `last_page: bool`). `build_path(page)` returns the URL for a given page.
/// `items_key` is the response field holding the array (e.g. `"tasks"`).
pub async fn walk_page<F>(
    cli: &Cli,
    client: &ClickUpClient,
    items_key: &str,
    build_path: F,
) -> Result<Vec<Value>, CliError>
where
    F: Fn(u32) -> String,
{
    let start_page = cli.page.unwrap_or(0);
    let mut collected: Vec<Value> = Vec::new();
    let mut current_page = start_page;
    let mut pages_fetched = 0usize;
    let mut guard = RepeatGuard::default();
    // Whether the server explicitly said (`last_page: false`) that more
    // pages follow the last one fetched. Endpoints that send no `last_page`
    // (task templates) never get a "more results" note.
    let mut more: bool;

    loop {
        let resp = client.get(&build_path(current_page)).await?;
        let items = extract_array(&resp, &[items_key, "data"]).unwrap_or_default();
        let reported = resp.get("last_page").and_then(|v| v.as_bool());
        let last_page = reported.unwrap_or(items.is_empty());
        more = reported == Some(false);
        pages_fetched += 1;
        match guard.observe(&items) {
            PageCheck::Stop => {
                warn_repeat(&format!("pages {} and {}", current_page - 1, current_page));
                more = false;
                break;
            }
            PageCheck::Repeat => {}
            PageCheck::New => collected.extend(items),
        }

        if !cli.all || last_page {
            break;
        }
        if cli.limit.is_some_and(|limit| collected.len() >= limit) {
            break;
        }
        if pages_fetched >= MAX_PAGES {
            warn_cap(&format!("--page {} --all", current_page + 1));
            more = false;
            break;
        }
        current_page += 1;
    }

    let limit_hit = apply_limit(cli, &mut collected);
    if more && !limit_hit {
        let next = format!("--page {}", current_page + 1);
        note_more(
            &format!("note: more results exist; next page: {} (or --all)", next),
            Some(&next),
        );
    }
    Ok(collected)
}

/// Cursor-based walker for v3 endpoints (`?cursor=X`, response carries
/// `next_cursor: string` or empty). `build_path(Option<&str>)` returns the
/// URL given an optional cursor. `items_keys` is the priority list of
/// candidate response keys (e.g. `&["data", "channels"]`). The cursor handed
/// to `build_path` is already query-encoded, so callers concatenate it as-is.
///
/// The server's `next_cursor` is reported on stderr (never on stdout, which
/// stays a bare list) whenever the walk stops with more results left.
pub async fn walk_cursor<F>(
    cli: &Cli,
    client: &ClickUpClient,
    items_keys: &[&str],
    build_path: F,
) -> Result<Vec<Value>, CliError>
where
    F: Fn(Option<&str>) -> String,
{
    let mut cursor = cli.cursor.clone();
    let mut collected: Vec<Value> = Vec::new();
    let mut pages_fetched = 0usize;
    let mut guard = RepeatGuard::default();
    let mut next_cursor: Option<String>;

    loop {
        let encoded = cursor.as_deref().map(encode_query_value);
        let resp = client.get(&build_path(encoded.as_deref())).await?;
        let items = extract_array(&resp, items_keys).unwrap_or_default();
        next_cursor = resp
            .get("next_cursor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        pages_fetched += 1;
        match guard.observe(&items) {
            PageCheck::Stop => {
                warn_repeat(&requests_label(pages_fetched));
                next_cursor = None;
                break;
            }
            PageCheck::Repeat => {}
            PageCheck::New => collected.extend(items),
        }

        if !cli.all || next_cursor.is_none() {
            break;
        }
        if cli.limit.is_some_and(|limit| collected.len() >= limit) {
            break;
        }
        if pages_fetched >= MAX_PAGES {
            if let Some(c) = &next_cursor {
                warn_cap(&format!("--cursor {} --all", shell_quote(c)));
            }
            next_cursor = None;
            break;
        }
        cursor = next_cursor.clone();
    }

    let limit_hit = apply_limit(cli, &mut collected);
    if let Some(c) = next_cursor {
        if !limit_hit {
            let next = format!("--cursor {}", shell_quote(&c));
            note_more(
                &format!("note: more results exist; next page: {} (or --all)", next),
                Some(&next),
            );
        }
    }
    Ok(collected)
}

/// Start-id-based walker for v2 comment endpoints
/// (`?start=<ms>&start_id=<id>` paired, response carries `{comments: [...]}`
/// with termination inferred from short page). `start`/`start_id` are the
/// caller's boundary pair (the comment commands' local flags — they are not
/// global args; see issue #91). `build_path(Option<i64>, Option<&str>)`
/// returns the URL given an optional boundary pair. `items_key` is the
/// response key (typically `"comments"`). The `start_id` handed to
/// `build_path` is already query-encoded.
pub async fn walk_start_id<F>(
    cli: &Cli,
    client: &ClickUpClient,
    start: Option<i64>,
    start_id: Option<String>,
    items_key: &str,
    build_path: F,
) -> Result<Vec<Value>, CliError>
where
    F: Fn(Option<i64>, Option<&str>) -> String,
{
    const PAGE_HINT: usize = 25;
    let mut current_start = start;
    let mut current_start_id = start_id;
    let mut collected: Vec<Value> = Vec::new();
    let mut pages_fetched = 0usize;
    let mut guard = RepeatGuard::default();
    // Boundary of the page after the last one fetched, kept only while a
    // full page suggests the server may have more.
    let mut resume: Option<(i64, String)>;

    loop {
        let resp = client
            .get(&build_path(
                current_start,
                current_start_id
                    .as_deref()
                    .map(encode_query_value)
                    .as_deref(),
            ))
            .await?;
        let items = extract_array(&resp, &[items_key, "data"]).unwrap_or_default();
        let count = items.len();

        // Derive next boundary from the last item BEFORE consuming items.
        let next_boundary = items.last().and_then(|last| {
            let date = last
                .get("date")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<i64>().ok())
                .or_else(|| last.get("date").and_then(|v| v.as_i64()));
            let id = last.get("id").and_then(|v| v.as_str()).map(String::from);
            match (date, id) {
                (Some(d), Some(i)) => Some((d, i)),
                _ => None,
            }
        });

        pages_fetched += 1;
        match guard.observe(&items) {
            PageCheck::Stop => {
                warn_repeat(&requests_label(pages_fetched));
                resume = None;
                break;
            }
            PageCheck::Repeat => {}
            PageCheck::New => collected.extend(items),
        }
        resume = if count < PAGE_HINT {
            None
        } else {
            next_boundary
        };

        if !cli.all {
            break;
        }
        let Some((d, i)) = resume.clone() else {
            break;
        };
        if cli.limit.is_some_and(|limit| collected.len() >= limit) {
            break;
        }
        if pages_fetched >= MAX_PAGES {
            warn_cap(&format!(
                "--start {} --start-id {} --all",
                d,
                shell_quote(&i)
            ));
            resume = None;
            break;
        }
        current_start = Some(d);
        current_start_id = Some(i);
    }

    let limit_hit = apply_limit(cli, &mut collected);
    if let Some((d, i)) = resume {
        if !limit_hit {
            let next = format!("--start {} --start-id {}", d, shell_quote(&i));
            note_more(
                &format!(
                    "note: more results may exist (full page); next page: {} (or --all)",
                    next
                ),
                Some(&next),
            );
        }
    }
    Ok(collected)
}

/// What one body-style page means for the walk (see [`BodyPager::page`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyStep {
    /// Ask for the next page with this `pageTimestamp`.
    Continue(i64),
    /// Natural end: an empty page, a page that is not full without a
    /// readable boundary, or a page that did not move the boundary and is
    /// not full while holding only rows at the boundary (the last page of a
    /// server whose `pageTimestamp` is inclusive). A page with some
    /// unreadable times that did not move the boundary also ends here when
    /// it is short.
    End,
    /// The boundary did not move on a page of mixed times: the next request
    /// would be identical. Stop and say results may be incomplete.
    Stuck,
    /// A full page with every row at the boundary time `T`, which did not
    /// move: more events share `T` than one page holds, and timestamp paging
    /// cannot get past them. (Exactly one full page of such events looks the
    /// same, so that case warns too.)
    Crowded(i64),
    /// A full page whose last row has no readable time: the next boundary
    /// is unknown, so more results may exist.
    NoBoundary,
}

/// One body-style page after [`BodyPager::page`].
pub struct BodyPage {
    /// Rows not returned by an earlier page, in walk order.
    pub fresh: Vec<Value>,
    /// The next `pageTimestamp`: the last row's time once the page is in
    /// walk order.
    pub next: Option<i64>,
    /// The page held at least `pageRows` rows (or, walking with no
    /// `pageRows`, more than one row and at least as many as the biggest
    /// earlier page).
    pub full: bool,
    pub step: BodyStep,
}

/// Per-walk state for body-style (v3 audit-log) paging, shared by the CLI
/// walker and the MCP dispatch (#59). The spec says to send "the timestamp
/// of the last row on the previous page" as `pageTimestamp` but not how a
/// page is sorted or whether the boundary is inclusive, so each page is
/// first put in walk order (newest first for `before` or no direction,
/// oldest first for `after`; a stable sort, and only when every row has a
/// readable time), then rows already returned are dropped (by `id`, else by
/// whole value).
pub struct BodyPager<T: Fn(&Value) -> Option<i64>> {
    time: T,
    descending: bool,
    page_rows: Option<usize>,
    widest: usize,
    seen: HashSet<String>,
}

impl<T: Fn(&Value) -> Option<i64>> BodyPager<T> {
    /// `direction` is the `pageDirection` sent (`before` / `after`); none is
    /// treated as `before`, the spec's choice "for most use cases".
    pub fn new(time: T, direction: Option<&str>, page_rows: Option<usize>) -> Self {
        Self {
            time,
            descending: direction != Some("after"),
            page_rows,
            widest: 0,
            seen: HashSet::new(),
        }
    }

    /// The event time of one row.
    pub fn time_of(&self, item: &Value) -> Option<i64> {
        (self.time)(item)
    }

    /// Classify a fetched page. `current` is the `pageTimestamp` that was
    /// sent; `walking` is true under `--all` / `all=true`.
    pub fn page(&mut self, mut items: Vec<Value>, current: Option<i64>, walking: bool) -> BodyPage {
        let times: Option<Vec<i64>> = items.iter().map(&self.time).collect();
        if let Some(times) = &times {
            let mut keyed: Vec<(i64, Value)> = times.iter().copied().zip(items).collect();
            if self.descending {
                keyed.sort_by_key(|a| std::cmp::Reverse(a.0));
            } else {
                keyed.sort_by_key(|a| a.0);
            }
            items = keyed.into_iter().map(|(_, v)| v).collect();
        }
        let count = items.len();
        let next = items.last().and_then(&self.time);
        // Dedup only against earlier pages: identical id-less rows within
        // one page are distinct events.
        let keys: Vec<String> = items.iter().map(row_key).collect();
        let fresh: Vec<Value> = items
            .iter()
            .zip(&keys)
            .filter(|(_, key)| !self.seen.contains(*key))
            .map(|(item, _)| item.clone())
            .collect();
        self.seen.extend(keys);
        let widest = self.widest;
        self.widest = widest.max(count);
        let full = match self.page_rows {
            Some(rows) => count >= rows,
            None => walking && count > 1 && count >= widest,
        };

        let step = match next {
            _ if count == 0 => BodyStep::End,
            None if full => BodyStep::NoBoundary,
            None => BodyStep::End,
            Some(t) if Some(t) == current => match &times {
                // Every row at the boundary: the inclusive server's last page,
                // unless the page is full.
                Some(times) if times.iter().all(|&x| x == t) => {
                    if full {
                        BodyStep::Crowded(t)
                    } else {
                        BodyStep::End
                    }
                }
                Some(_) => BodyStep::Stuck,
                // Some times unreadable (page left unsorted): a short page
                // is the end, a full one is stuck.
                None => {
                    let short = count < self.page_rows.unwrap_or(usize::MAX).min(widest);
                    if short {
                        BodyStep::End
                    } else {
                        BodyStep::Stuck
                    }
                }
            },
            Some(t) => BodyStep::Continue(t),
        };
        BodyPage {
            fresh,
            next,
            full,
            step,
        }
    }
}

/// Dedup key for a body-style row: its `id`, else the whole row.
fn row_key(item: &Value) -> String {
    match item.get("id") {
        Some(Value::String(s)) => format!("id:{s}"),
        Some(Value::Number(n)) => format!("id:{n}"),
        _ => format!("row:{item}"),
    }
}

fn crowded_message(t: i64) -> String {
    format!(
        "more events share timestamp {} than one page holds; results may be incomplete",
        t
    )
}

/// Message for [`BodyStep::Crowded`], shared with the MCP envelope `note`.
pub fn crowded_note(t: i64) -> String {
    crowded_message(t)
}

fn warn_no_boundary() {
    crate::output::warning(
        "no_page_boundary",
        "warning: could not read the next-page boundary (no event time on the last row of a full page); stopped the walk, results may be incomplete",
        serde_json::Value::Null,
    );
}

/// Body-based walker for the v3 audit-log endpoint. POST to `path` with
/// `base_body() + pagination block`, and page with a [`BodyPager`] built
/// from `item_time` (one row's event time) and the `pageDirection` in
/// `extra_pagination`, which also holds `pageRows`.
///
/// Without `--all`, a page holding `pageRows` items (only known when the
/// caller set it) gets a stderr note naming the next `--page-timestamp`, or
/// saying it could not be read.
///
/// With no `pageDirection`, `before` is sent whenever a pagination block is
/// sent (`--all`, `--page-rows` or `--page-timestamp`), so the server pages
/// the way the pager sorts (newest first). A bare query sends no block.
///
/// The 8-arg signature is intentional: collapsing the four
/// caller-provided behaviours (URL, body, pagination state, advance) into
/// a struct would make every call site noisier without adding clarity.
#[allow(clippy::too_many_arguments)]
pub async fn walk_body<BB, IT>(
    cli: &Cli,
    client: &ClickUpClient,
    path: &str,
    items_keys: &[&str],
    base_body: BB,
    extra_pagination: serde_json::Map<String, Value>,
    start_timestamp: Option<i64>,
    item_time: IT,
) -> Result<Vec<Value>, CliError>
where
    BB: Fn() -> Value,
    IT: Fn(&Value) -> Option<i64>,
{
    let page_rows = extra_pagination
        .get("pageRows")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let mut extra_pagination = extra_pagination;
    let direction = extra_pagination
        .get("pageDirection")
        .and_then(|v| v.as_str())
        .map(String::from);
    // No direction is paged as `before`: say so to the server whenever a
    // pagination block is sent, so the first page and any resume agree.
    if direction.is_none() && (cli.all || page_rows.is_some() || start_timestamp.is_some()) {
        extra_pagination.insert("pageDirection".into(), serde_json::json!("before"));
    }
    let mut pager = BodyPager::new(item_time, direction.as_deref(), page_rows);
    let mut current_timestamp = start_timestamp;
    let mut collected: Vec<Value> = Vec::new();
    let mut pages_fetched = 0usize;
    let mut guard = RepeatGuard::default();
    // After a single full page (no `--all`): the next boundary, if readable.
    let mut resume: Option<Option<i64>> = None;
    let mut no_boundary = false;
    let mut crowded: Option<i64> = None;

    loop {
        let mut body = base_body();
        let mut pagination = extra_pagination.clone();
        if let Some(t) = current_timestamp {
            pagination.insert("pageTimestamp".into(), serde_json::json!(t));
        }
        if !pagination.is_empty() {
            body["pagination"] = Value::Object(pagination);
        }

        let resp = client.post_read(path, &body).await?;
        let items = extract_array(&resp, items_keys).unwrap_or_default();
        pages_fetched += 1;
        let check = guard.observe(&items);
        let page = pager.page(items, current_timestamp, cli.all);
        collected.extend(page.fresh);
        if check == PageCheck::Stop {
            warn_repeat(&requests_label(pages_fetched));
            break;
        }

        if !cli.all {
            match page.step {
                // Resuming at the same timestamp would repeat this page.
                BodyStep::Crowded(t) => crowded = Some(t),
                BodyStep::End => {}
                _ if page.full => resume = Some(page.next),
                _ => {}
            }
            break;
        }
        let t = match page.step {
            BodyStep::End => break,
            BodyStep::Stuck => {
                warn_repeat(&requests_label(pages_fetched));
                break;
            }
            BodyStep::NoBoundary => {
                no_boundary = true;
                break;
            }
            BodyStep::Crowded(t) => {
                crowded = Some(t);
                break;
            }
            BodyStep::Continue(t) => t,
        };
        if cli.limit.is_some_and(|limit| collected.len() >= limit) {
            break;
        }
        if pages_fetched >= MAX_PAGES {
            warn_cap(&format!("--page-timestamp {} --all", t));
            break;
        }
        current_timestamp = Some(t);
    }

    let limit_hit = apply_limit(cli, &mut collected);
    if !limit_hit {
        match resume {
            Some(Some(t)) => {
                let next = format!("--page-timestamp {}", t);
                note_more(
                    &format!(
                        "note: more results may exist (full page); next page: {} (or --all)",
                        next
                    ),
                    Some(&next),
                )
            }
            Some(None) => note_more(
                "note: more results may exist (full page), but the next-page boundary could not be read (no event time on the last row)",
                None,
            ),
            None => {}
        }
        if no_boundary {
            warn_no_boundary();
        }
        if let Some(t) = crowded {
            crate::output::warning(
                "crowded_timestamp",
                &format!("warning: {}", crowded_message(t)),
                serde_json::json!({ "timestamp": t }),
            );
        }
    }
    Ok(collected)
}

/// Reject `--page` / `--cursor` on a command that does not paginate that
/// way, instead of silently ignoring them (#173). `--all` needs no check (a
/// non-paginated list is already complete) and `--limit` is applied to every
/// list by `OutputConfig::print_items`.
pub fn check_pagination_flags(cli: &Cli, command: &Commands) -> Result<(), CliError> {
    use crate::commands::{
        attachment::AttachmentCommands, chat::ChatCommands, doc::DocCommands, task::TaskCommands,
        template::TemplateCommands, view::ViewCommands,
    };
    let page_ok = matches!(
        command,
        Commands::Task {
            command: TaskCommands::List { .. } | TaskCommands::Search { .. }
        } | Commands::View {
            command: ViewCommands::Tasks { .. }
        } | Commands::Template {
            command: TemplateCommands::List { .. }
        }
    );
    let cursor_ok = matches!(
        command,
        Commands::Doc {
            command: DocCommands::List { .. }
        } | Commands::Attachment {
            command: AttachmentCommands::EntityList { .. }
        } | Commands::Chat {
            command: ChatCommands::ChannelList { .. }
                | ChatCommands::ChannelFollowers { .. }
                | ChatCommands::ChannelMembers { .. }
                | ChatCommands::MessageList { .. }
                | ChatCommands::ReactionList { .. }
                | ChatCommands::ReplyList { .. }
                | ChatCommands::TaggedUsers { .. }
        }
    );
    let reject = |flag: &str, which: &str| CliError::ClientError {
        message: format!(
            "{} does not apply to this command: it only works on {}",
            flag, which
        ),
        status: 0,
    };
    if cli.page.is_some() && !page_ok {
        return Err(reject(
            "--page",
            "page-style lists (task list, task search, view tasks, template list)",
        ));
    }
    if cli.cursor.is_some() && !cursor_ok {
        return Err(reject(
            "--cursor",
            "cursor-style lists (doc list, attachment entity-list, chat channel-list, \
             channel-followers, channel-members, message-list, reaction-list, reply-list, \
             tagged-users)",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_array_prefers_first_key() {
        let resp = json!({"data": [1, 2], "tasks": [3, 4]});
        let arr = extract_array(&resp, &["data", "tasks"]).unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0], json!(1));
    }

    #[test]
    fn extract_array_falls_back_to_second_key() {
        let resp = json!({"tasks": [3, 4]});
        let arr = extract_array(&resp, &["data", "tasks"]).unwrap();
        assert_eq!(arr[0], json!(3));
    }

    #[test]
    fn extract_array_falls_back_to_bare_array() {
        let resp = json!([1, 2, 3]);
        let arr = extract_array(&resp, &["data"]).unwrap();
        assert_eq!(arr.len(), 3);
    }

    #[test]
    fn extract_array_returns_none_when_no_match() {
        let resp = json!({"foo": "bar"});
        assert!(extract_array(&resp, &["data", "tasks"]).is_none());
    }

    #[test]
    fn repeat_guard_stops_on_two_consecutive_repeated_pages() {
        let mut g = RepeatGuard::default();
        assert_eq!(
            g.observe(&[json!({"id": "a"}), json!({"id": 2})]),
            PageCheck::New
        );
        // Partial overlap is not a repeat.
        assert_eq!(
            g.observe(&[json!({"id": "a"}), json!({"id": "b"})]),
            PageCheck::New
        );
        // One fully repeated page is tolerated; a new page resets the count.
        assert_eq!(
            g.observe(&[json!({"id": "b"}), json!({"id": 2})]),
            PageCheck::Repeat
        );
        assert_eq!(g.observe(&[json!({"id": "c"})]), PageCheck::New);
        assert_eq!(g.observe(&[json!({"id": "c"})]), PageCheck::Repeat);
        assert_eq!(g.observe(&[json!({"id": "a"})]), PageCheck::Stop);
        // Empty pages and ID-less items are never repeats.
        let mut g = RepeatGuard::default();
        assert_eq!(g.observe(&[]), PageCheck::New);
        assert_eq!(g.observe(&[]), PageCheck::New);
        assert_eq!(g.observe(&[json!({"name": "x"})]), PageCheck::New);
        assert_eq!(g.observe(&[json!({"name": "x"})]), PageCheck::New);
    }

    #[test]
    fn shell_quote_only_when_needed() {
        assert_eq!(shell_quote("abc=="), "abc==");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("a$b;c"), "'a$b;c'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
    }
}
