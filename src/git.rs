//! Git branch-based task ID detection.
//!
//! Resolves task IDs from three sources in priority order: explicit CLI arg, the
//! `CLICKUP_TASK_ID` env var, then the current git branch name. Destructive
//! commands (`task delete`, `task link`, etc.) opt out of both implicit sources.

use crate::config::{Config, GitConfig};
use crate::error::CliError;
use crate::Cli;
use regex::Regex;
use std::process::Command;
use std::sync::OnceLock;

/// A task ID resolved from some source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTask {
    /// The ID to send on the wire. For CU-prefixed matches, this is the
    /// stripped form (`CU-abc123` → `abc123`). For custom IDs, the whole
    /// `PROJ-42` is preserved.
    pub id: String,
    /// The raw match as it appeared in the source (branch name or CLI arg),
    /// used for user-facing messages.
    pub raw: String,
    /// True when the ID matches the custom-ID shape (`PREFIX-NUMBER`) and
    /// requires `custom_task_ids=true&team_id=<ws>` on the request.
    pub is_custom: bool,
    /// Where the ID came from.
    pub source: TaskSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskSource {
    Explicit,
    Env,
    /// Resolved from a git branch; carries the branch name for breadcrumb output.
    Branch(String),
}

/// Conventional-commits prefixes stripped from branch names before regex match.
/// Case-insensitive, trailing `/` required. Go's 10 + our 4.
const STRIPPED_PREFIXES: &[&str] = &[
    "feature/",
    "feat/",
    "fix/",
    "hotfix/",
    "bugfix/",
    "release/",
    "chore/",
    "docs/",
    "refactor/",
    "test/",
    "ci/",
    "perf/",
    "build/",
    "style/",
];

/// Prefixes that look like custom task IDs but are actually workflow keywords.
/// Any `PREFIX-NUMBER` match whose prefix (uppercased) hits this list is
/// rejected. Go's 9 + our 9.
const EXCLUDED_CUSTOM_PREFIXES: &[&str] = &[
    "FEATURE", "FEAT", "BUGFIX", "BUG", "FIX", "HOTFIX", "RELEASE", "CHORE", "DOCS", "DOC",
    "REFACTOR", "TEST", "CI", "PERF", "BUILD", "STYLE", "WIP", "TMP",
];

/// Exact uppercase technical tokens that take the `PREFIX-NUMBER` shape
/// (`UTF-8`, `HTTP-2`, `SHA-256`, `X86-64`...). Branch names such as
/// `UTF-8-fix` or `HTTP-2-support` would otherwise resolve to bogus custom
/// task IDs (#169). Only these exact (prefix, number) pairs are skipped, so a
/// real custom prefix like `ES-42` or `MD-7` still resolves. This is a
/// heuristic: other tech-looking tokens (`GPT-4`, `NODE-18`) still match.
/// Like `EXCLUDED_CUSTOM_PREFIXES`, it applies to branch detection only.
const EXCLUDED_TECH_TOKENS: &[(&str, &[&str])] = &[
    ("UTF", &["7", "8", "16", "32"]),
    ("UCS", &["2", "4"]),
    ("HTTP", &["1", "2", "3"]),
    ("HTTPS", &["1", "2", "3"]),
    ("SHA", &["1", "2", "3", "224", "256", "384", "512"]),
    ("MD", &["4", "5"]),
    ("CRC", &["8", "16", "32", "64"]),
    ("AES", &["128", "192", "256"]),
    ("RSA", &["1024", "2048", "3072", "4096"]),
    ("X86", &["32", "64"]),
    ("IPV", &["4", "6"]),
    ("ISO", &["8601", "8859", "9001", "27001"]),
    ("TLS", &["1"]),
    ("SSL", &["2", "3"]),
];

/// Is this branch match a technical token rather than a task ID? `CVE-<year>`
/// is excluded for any number (a CVE ID always starts with a year), and
/// `ES-5`, `ES-6`, `ES-2015`..`ES-2099` are ECMAScript editions (every 4-digit year from 2015).
fn is_tech_token(prefix: &str, number: &str) -> bool {
    if prefix == "CVE" {
        return true;
    }
    if prefix == "ES" {
        return matches!(number, "5" | "6")
            || number
                .parse::<u32>()
                .is_ok_and(|n| (2015..=2099).contains(&n) && number.len() == 4);
    }
    EXCLUDED_TECH_TOKENS
        .iter()
        .any(|(p, nums)| *p == prefix && nums.contains(&number))
}

/// Is this `PREFIX-NUMBER` branch match excluded (workflow keyword or
/// technical token)?
fn is_excluded_branch_match(matched: &str) -> bool {
    let (prefix, number) = matched.split_once('-').unwrap_or((matched, ""));
    EXCLUDED_CUSTOM_PREFIXES.contains(&prefix) || is_tech_token(prefix, number)
}

/// The first custom-ID-shaped match in a branch that the exclusion lists
/// skipped on purpose, for the no-task-id error message.
fn first_excluded_match(branch: &str) -> Option<String> {
    let stripped = strip_prefix(branch);
    custom_regex()
        .captures_iter(stripped)
        .map(|m| m.get(1).unwrap().as_str())
        .find(|m| is_excluded_branch_match(m))
        .map(str::to_string)
}

fn cu_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bCU-([0-9a-z]+)").unwrap())
}

fn custom_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b([A-Z][A-Z0-9]+-\d+)\b").unwrap())
}

/// Return the current git branch name, or `None` if not inside a repo, on
/// detached HEAD, or if `git` is unavailable. Never errors — git absence is
/// treated the same as "not in a repo".
pub fn current_branch() -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if name.is_empty() || name == "HEAD" {
        return None;
    }
    Some(name)
}

/// Strip one known conventional-commits prefix (case-insensitive) from the
/// start of a branch name. Returns the remainder if a prefix matched, else the
/// original input.
fn strip_prefix(branch: &str) -> &str {
    let lower = branch.to_ascii_lowercase();
    for p in STRIPPED_PREFIXES {
        if lower.starts_with(p) {
            return &branch[p.len()..];
        }
    }
    branch
}

/// Extract a task ID from a branch name, or `None` if no pattern matches.
/// CU- matches take precedence over custom IDs; first match wins within each.
pub fn extract_task_id(branch: &str) -> Option<ResolvedTask> {
    let stripped = strip_prefix(branch);

    if let Some(m) = cu_regex().captures(stripped) {
        let raw = m.get(0).unwrap().as_str().to_string();
        let id = m.get(1).unwrap().as_str().to_string();
        return Some(ResolvedTask {
            id,
            raw,
            is_custom: false,
            source: TaskSource::Branch(branch.to_string()),
        });
    }

    for m in custom_regex().captures_iter(stripped) {
        let matched = m.get(1).unwrap().as_str();
        if is_excluded_branch_match(matched) {
            continue;
        }
        return Some(ResolvedTask {
            id: matched.to_string(),
            raw: matched.to_string(),
            is_custom: true,
            source: TaskSource::Branch(branch.to_string()),
        });
    }

    None
}

/// Normalize an explicit CLI arg. Strips `CU-` transparently; detects
/// `PREFIX-NUMBER` as custom. Never fails — any string becomes a `ResolvedTask`
/// with source `Explicit`.
///
/// The workflow-keyword and tech-token exclusions are NOT applied here: they
/// guard against false positives in branch names, but an ID the caller typed
/// (or set in `CLICKUP_TASK_ID`) is deliberate, so `BUG-12` is a custom ID in
/// a workspace whose prefix is `BUG` (#169).
pub fn parse_task_id(arg: &str) -> ResolvedTask {
    let arg = arg.trim();

    if let Some(m) = cu_regex().captures(arg) {
        // Only strip if the whole arg is a CU- ID (not a branch-like string).
        if m.get(0).unwrap().as_str().len() == arg.len() {
            let id = m.get(1).unwrap().as_str().to_string();
            return ResolvedTask {
                id,
                raw: arg.to_string(),
                is_custom: false,
                source: TaskSource::Explicit,
            };
        }
    }

    if let Some(m) = custom_regex().captures(arg) {
        let matched = m.get(1).unwrap().as_str();
        if matched.len() == arg.len() {
            return ResolvedTask {
                id: arg.to_string(),
                raw: arg.to_string(),
                is_custom: true,
                source: TaskSource::Explicit,
            };
        }
    }

    // Plain ID — pass through.
    ResolvedTask {
        id: arg.to_string(),
        raw: arg.to_string(),
        is_custom: false,
        source: TaskSource::Explicit,
    }
}

/// Error message for operations whose endpoints have no documented
/// `custom_task_ids` support (issue #104): sending a custom-format ID raw
/// produces a confusing upstream failure, so callers reject it locally
/// with this guidance instead. `lookup` names the surface-appropriate way
/// to obtain the regular ID (`"task get"` for the CLI,
/// `"clickup_task_get"` for MCP).
pub fn custom_id_unsupported(raw: &str, operation: &str, lookup: &str) -> String {
    format!(
        "'{raw}' is a custom task ID, but {operation} requires the regular task id \
         (its endpoint has no custom-ID support) — find it with: {lookup} {raw}"
    )
}

/// `CLICKUP_GIT_DETECT=0` (or `false`) turns branch detection off for one call.
fn detect_disabled_by_env() -> bool {
    std::env::var("CLICKUP_GIT_DETECT").is_ok_and(|v| v == "0" || v.eq_ignore_ascii_case("false"))
}

/// The `[git]` settings that decide whether a task ID found in `branch` is
/// used. Detection is on by default but fails closed: a config that exists
/// and cannot be read is an error, never "enabled". Only called once the
/// branch has yielded a candidate, so a broken config does not affect
/// commands run outside a repo or on a branch without a task ID.
fn git_settings(branch: &str, task: &ResolvedTask) -> Result<GitConfig, CliError> {
    match Config::load_optional() {
        Ok(config) => Ok(config.unwrap_or_default().git),
        Err(e) => Err(CliError::BranchDetect {
            message: format!(
                "Branch \"{}\" names task {}, but branch detection cannot check [git] enabled: {}",
                branch, task.raw, e
            ),
            hint: format!(
                "Pass the task ID explicitly or set CLICKUP_GIT_DETECT=0. {}",
                e.hint().unwrap_or_default()
            )
            .trim_end()
            .to_string(),
        }),
    }
}

/// Emit the "resolved task X from branch Y" breadcrumb to stderr, unless
/// suppressed by `-q`, a non-table output mode, or `[git] verbose = false`.
fn maybe_print_breadcrumb(cli: &Cli, git: &GitConfig, task: &ResolvedTask) {
    if cli.quiet || cli.output != "table" {
        return;
    }
    if !git.verbose.unwrap_or(true) {
        return;
    }
    if let TaskSource::Branch(branch) = &task.source {
        // Table mode only (gated above), so this always prints as text.
        crate::output::note(
            "task_from_branch",
            &format!("resolved task {} from branch {}", task.raw, branch),
            serde_json::json!({ "task": task.raw, "branch": branch }),
        );
    }
}

/// Resolve a task ID from the priority chain: explicit → env → branch. Returns
/// `None` if nothing is found — callers decide whether that's an error.
///
/// `allow_branch` should be `false` for destructive or ambiguous commands
/// (`task delete`, `task link`, `task unlink`, `guest share-task`,
/// `guest unshare-task`). It disables every implicit source — the
/// `CLICKUP_TASK_ID` env var as well as the branch — so only an explicit
/// argument resolves (#169).
pub fn resolve_task(
    cli: &Cli,
    explicit: Option<&str>,
    allow_branch: bool,
) -> Result<Option<ResolvedTask>, CliError> {
    if let Some(arg) = explicit {
        let t = parse_task_id(arg);
        return Ok(Some(t));
    }

    if !allow_branch {
        return Ok(None);
    }

    if let Ok(v) = std::env::var("CLICKUP_TASK_ID") {
        if !v.is_empty() {
            let mut t = parse_task_id(&v);
            t.source = TaskSource::Env;
            return Ok(Some(t));
        }
    }

    if detect_disabled_by_env() {
        return Ok(None);
    }
    let Some(branch) = current_branch() else {
        return Ok(None);
    };
    let Some(task) = extract_task_id(&branch) else {
        return Ok(None);
    };
    let git = git_settings(&branch, &task)?;
    if !git.enabled.unwrap_or(true) {
        return Ok(None);
    }
    maybe_print_breadcrumb(cli, &git, &task);
    Ok(Some(task))
}

/// Like `resolve_task`, but errors with a helpful hint when nothing resolves.
pub fn require_task(
    cli: &Cli,
    explicit: Option<&str>,
    allow_branch: bool,
) -> Result<ResolvedTask, CliError> {
    match resolve_task(cli, explicit, allow_branch)? {
        Some(t) => Ok(t),
        None => Err(no_task_id_error(allow_branch)),
    }
}

fn no_task_id_error(allow_branch: bool) -> CliError {
    if !allow_branch {
        return CliError::BranchDetect {
            message: "No task ID provided. This command does not auto-detect from branch \
                      or CLICKUP_TASK_ID."
                .into(),
            hint: "Pass the task ID explicitly.".into(),
        };
    }
    // Disabled by env, or by a readable config with `[git] enabled = false`.
    // An unreadable config is not reported here: it only matters once a
    // branch names a task, and `resolve_task` errors on it then (#171).
    let disabled_in_config = matches!(
        Config::load_optional(),
        Ok(Some(c)) if c.git.enabled == Some(false)
    );
    if detect_disabled_by_env() || disabled_in_config {
        return CliError::BranchDetect {
            message: "No task ID provided, and git branch auto-detect is disabled \
                      (CLICKUP_GIT_DETECT=0/false or [git] enabled = false in config)."
                .into(),
            hint: "Pass the task ID explicitly or set CLICKUP_TASK_ID; to re-enable branch \
                   detection, unset CLICKUP_GIT_DETECT and remove [git] enabled = false."
                .into(),
        };
    }
    match current_branch() {
        Some(b) => match first_excluded_match(&b) {
            Some(skipped) => CliError::BranchDetect {
                message: format!(
                    "No task ID on the command line, and \"{}\" in branch \"{}\" was ignored on \
                     purpose (it looks like a workflow keyword or technical token, not a task ID).",
                    skipped, b
                ),
                hint: format!(
                    "If {} really is a task ID, pass it explicitly or set CLICKUP_TASK_ID={}.",
                    skipped, skipped
                ),
            },
            None => CliError::BranchDetect {
                message: format!(
                    "No task ID on the command line and none detected in branch \"{}\".",
                    b
                ),
                hint: "Name your branch like feat/CU-abc123-... or PROJ-42-..., or pass the ID \
                   explicitly."
                    .into(),
            },
        },
        None => CliError::BranchDetect {
            message: "No task ID provided and not inside a git repository.".into(),
            hint: "Pass the task ID explicitly, or run from a repo whose branch contains a \
                   task ID (e.g. feat/CU-abc123-...)."
                .into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(b: &str) -> Option<(String, bool)> {
        extract_task_id(b).map(|t| (t.id, t.is_custom))
    }

    #[test]
    fn cu_plain_branch() {
        assert_eq!(extract("CU-abc123-foo"), Some(("abc123".into(), false)));
    }

    #[test]
    fn cu_with_feat_prefix() {
        assert_eq!(
            extract("feat/CU-abc123-foo"),
            Some(("abc123".into(), false))
        );
    }

    #[test]
    fn cu_lowercase() {
        assert_eq!(extract("cu-dead01-test"), Some(("dead01".into(), false)));
    }

    #[test]
    fn cu_mixed_case_prefix() {
        assert_eq!(extract("Feature/Cu-Abc123"), Some(("Abc123".into(), false)));
    }

    #[test]
    fn cu_with_underscore_after_id() {
        // Matches Go reference test: underscore is branch separator, not part of ID.
        assert_eq!(
            extract("CU-86d1u2bz4_React-Native-Pois-gone"),
            Some(("86d1u2bz4".into(), false))
        );
    }

    #[test]
    fn cu_with_feature_prefix_and_underscore() {
        assert_eq!(
            extract("feature/CU-86d1u2bz4_something"),
            Some(("86d1u2bz4".into(), false))
        );
    }

    #[test]
    fn custom_id_plain() {
        assert_eq!(extract("PROJ-42-add-login"), Some(("PROJ-42".into(), true)));
    }

    #[test]
    fn custom_id_with_fix_prefix() {
        assert_eq!(
            extract("fix/ENG-1234-auth"),
            Some(("ENG-1234".into(), true))
        );
    }

    #[test]
    fn excluded_prefix_feature() {
        assert_eq!(extract("FEATURE-123-something"), None);
    }

    #[test]
    fn excluded_prefix_bugfix() {
        assert_eq!(extract("BUGFIX-456-foo"), None);
    }

    #[test]
    fn excluded_prefix_wip() {
        assert_eq!(extract("WIP-1-in-progress"), None);
    }

    #[test]
    fn no_match_main() {
        assert_eq!(extract("main"), None);
    }

    #[test]
    fn no_match_draft_work() {
        assert_eq!(extract("draft-work"), None);
    }

    #[test]
    fn no_match_head_literal() {
        // current_branch() filters HEAD out, but extract_task_id still sees input.
        assert_eq!(extract("HEAD"), None);
    }

    #[test]
    fn cu_first_match_wins() {
        assert_eq!(extract("CU-aaa-refs-CU-bbb"), Some(("aaa".into(), false)));
    }

    #[test]
    fn cu_wins_over_custom() {
        assert_eq!(
            extract("feat/CU-abc123-refs-PROJ-42-foo"),
            Some(("abc123".into(), false))
        );
    }

    #[test]
    fn does_not_match_mid_word() {
        // Anchored with \b, so xyzCU-abc is rejected.
        assert_eq!(extract("xyzCU-abc"), None);
    }

    #[test]
    fn empty_branch() {
        assert_eq!(extract(""), None);
    }

    #[test]
    fn parse_explicit_cu_stripped() {
        let t = parse_task_id("CU-abc123");
        assert_eq!(t.id, "abc123");
        assert!(!t.is_custom);
        assert_eq!(t.source, TaskSource::Explicit);
    }

    #[test]
    fn parse_explicit_custom_flagged() {
        let t = parse_task_id("PROJ-42");
        assert_eq!(t.id, "PROJ-42");
        assert!(t.is_custom);
    }

    #[test]
    fn parse_explicit_plain() {
        let t = parse_task_id("abc123");
        assert_eq!(t.id, "abc123");
        assert!(!t.is_custom);
    }

    #[test]
    fn parse_explicit_workflow_prefix_is_custom() {
        // #169: the workflow-keyword exclusion is for branch names only. An
        // explicit BUG-12 is a custom ID (workspace prefix `BUG`).
        for id in ["BUG-12", "FEATURE-123", "TEST-7", "SHA-256"] {
            let t = parse_task_id(id);
            assert_eq!(t.id, id);
            assert!(t.is_custom, "{id} should be custom");
        }
    }

    #[test]
    fn tech_tokens_in_branch_are_not_custom_ids() {
        // #169: uppercase technical tokens in branch names are not task IDs.
        for b in [
            "UTF-8-fix",
            "HTTP-2-support",
            "SHA-256-check",
            "fix/X86-64-build",
            "CVE-2024-1234-patch",
            "ES-2020-target",
            "MD-5-hash",
            "ES-2026-target",
            "ES-2099-target",
        ] {
            assert_eq!(extract(b), None, "{b} should not resolve");
        }
    }

    #[test]
    fn tech_prefix_with_other_number_is_custom_id() {
        // Only exact tokens are skipped: a real `ES`/`MD`/`SHA` prefix resolves.
        for (b, id) in [
            ("ES-42-search", "ES-42"),
            ("MD-7-render", "MD-7"),
            ("SHA-12-cleanup", "SHA-12"),
            ("ARM-12-port", "ARM-12"),
            ("ISO-3-dates", "ISO-3"),
        ] {
            assert_eq!(extract(b), Some((id.into(), true)), "{b}");
        }
    }

    #[test]
    fn first_excluded_match_reports_skipped_token() {
        assert_eq!(first_excluded_match("UTF-8-fix"), Some("UTF-8".into()));
        assert_eq!(
            first_excluded_match("fix/BUG-12-crash"),
            Some("BUG-12".into())
        );
        assert_eq!(first_excluded_match("main"), None);
    }

    #[test]
    fn tech_token_then_real_custom_id_in_branch() {
        assert_eq!(extract("UTF-8-PROJ-42-fix"), Some(("PROJ-42".into(), true)));
    }

    #[test]
    fn parse_explicit_trims_whitespace() {
        let t = parse_task_id("  CU-abc123 ");
        assert_eq!(t.id, "abc123");
    }
}
