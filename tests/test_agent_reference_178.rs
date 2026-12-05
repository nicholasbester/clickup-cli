//! Issue #178: every command form in the agent reference must parse.
//!
//! The reference printed by `agent-config show` (and kept identical in the
//! CLAUDE.md block) is what AI agents copy commands from, so a form that clap
//! rejects sends agents down a dead end. This test pulls the `Commands:`
//! section out of the reference, expands alternatives (`a|b`, `(x or y)`) and
//! optional parts (`[..]`), substitutes sample values for placeholders
//! (`ID`, `N`, `MS`, ...) and runs each resulting argv through
//! `Cli::try_parse_from`. No request is sent.

use assert_cmd::Command;
use clap::{CommandFactory, Parser};
use clickup_cli::Cli;

const BEGIN: &str = "<!-- clickup-cli:begin -->";
const END: &str = "<!-- clickup-cli:end -->";

/// The reference as the binary prints it, run with an isolated HOME so no
/// real config is touched.
fn agent_reference() -> String {
    let home = tempfile::tempdir().unwrap();
    let out = Command::cargo_bin("clickup-cli")
        .unwrap()
        .args(["agent-config", "show"])
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("CLICKUP_CONFIG", home.path().join("config.toml"))
        .env_remove("CLICKUP_TOKEN")
        .output()
        .unwrap();
    assert!(out.status.success(), "agent-config show failed");
    String::from_utf8(out.stdout)
        .unwrap()
        .trim_end()
        .to_string()
}

#[test]
fn agent_reference_matches_claude_md_block() {
    let shown = agent_reference();
    let claude_md =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/CLAUDE.md")).unwrap();
    let start = claude_md
        .find(BEGIN)
        .expect("CLAUDE.md has no begin marker");
    let end = claude_md.find(END).expect("CLAUDE.md has no end marker") + END.len();
    assert_eq!(
        &claude_md[start..end],
        shown,
        "CLAUDE.md agent block differs from `agent-config show`"
    );
}

// ---------------------------------------------------------------- grammar --

#[derive(Debug, Clone)]
enum Node {
    Word(String),
    Seq(Vec<Node>),
    Opt(Box<Node>),
    Alt(Vec<Node>),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Open(char),
    Close,
    Bar,
}

fn tokenize(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<Tok>| {
        if !cur.is_empty() {
            out.push(Tok::Word(std::mem::take(cur)));
        }
    };
    for c in s.chars() {
        match c {
            '[' | '(' => {
                flush(&mut cur, &mut out);
                out.push(Tok::Open(c));
            }
            ']' | ')' => {
                flush(&mut cur, &mut out);
                out.push(Tok::Close);
            }
            '|' => {
                flush(&mut cur, &mut out);
                out.push(Tok::Bar);
            }
            c if c.is_whitespace() => flush(&mut cur, &mut out),
            c => cur.push(c),
        }
    }
    flush(&mut cur, &mut out);
    // `...` after a group means "repeatable"; one occurrence is enough here.
    out.retain(|t| !matches!(t, Tok::Word(w) if w == "..."));
    out
}

/// Parse tokens up to the matching `Close` (or the end) into a list of
/// `|`-separated alternatives, each a sequence of items.
fn parse_alts(toks: &[Tok], pos: &mut usize) -> Vec<Vec<Node>> {
    let mut alts = vec![Vec::new()];
    while *pos < toks.len() {
        let tok = toks[*pos].clone();
        *pos += 1;
        match tok {
            Tok::Word(w) => {
                // `(--a X or --b Y)` is the same as `(--a X | --b Y)`.
                if w == "or" {
                    alts.push(Vec::new());
                } else {
                    alts.last_mut()
                        .unwrap()
                        .push(Node::Word(w.trim_end_matches("...").to_string()));
                }
            }
            Tok::Bar => alts.push(Vec::new()),
            Tok::Close => return alts,
            Tok::Open(kind) => {
                let inner = parse_alts(toks, pos);
                // A parenthesised group that does not start with a flag is a
                // prose comment such as `(prints the new item)`: drop it.
                if kind == '(' && !starts_with_flag(&inner) {
                    continue;
                }
                // `[--type a|b]` lists values of one flag; `[--a X|--b Y]`
                // and `(--a X or --b Y)` list whole alternatives.
                let value_alts = inner[1..]
                    .iter()
                    .any(|seg| seg.first().is_some_and(|n| !is_flag(n)));
                let alt = if value_alts {
                    join_segments(inner)
                } else {
                    Node::Alt(inner.into_iter().map(Node::Seq).collect())
                };
                alts.last_mut().unwrap().push(if kind == '[' {
                    Node::Opt(Box::new(alt))
                } else {
                    alt
                });
            }
        }
    }
    alts
}

fn starts_with_flag(alts: &[Vec<Node>]) -> bool {
    matches!(alts.first().and_then(|a| a.first()), Some(Node::Word(w)) if w.starts_with('-'))
}

fn is_flag(n: &Node) -> bool {
    matches!(n, Node::Word(w) if w.starts_with('-'))
}

fn is_value(n: &Node) -> bool {
    matches!(n, Node::Word(_)) && !is_flag(n)
}

/// Length of the leading "unit" of a top-level alternative segment: a group,
/// a flag plus its value words, or one bare value.
fn leading_unit_len(seg: &[Node]) -> usize {
    match seg.first() {
        None => 0,
        Some(n) if is_flag(n) => 1 + seg[1..].iter().take_while(|n| is_value(n)).count(),
        Some(_) => 1,
    }
}

/// Start index of the trailing unit of a segment (see `leading_unit_len`).
fn trailing_unit_start(seg: &[Node], bare_value: bool) -> usize {
    let last = seg.len() - 1;
    if bare_value || !is_value(&seg[last]) {
        return last;
    }
    // Walk back over value words to the flag that owns them.
    let mut i = last;
    while i > 0 && is_value(&seg[i]) {
        i -= 1;
    }
    if is_flag(&seg[i]) {
        i
    } else {
        last
    }
}

/// Turn the top-level `|` segments of one action into a single node. The
/// reference writes `create --folder ID|--space ID --name N` to mean
/// `create (--folder ID | --space ID) --name N`, and
/// `query --applicability a|b|c [--x]` to mean `--applicability (a|b|c) [--x]`.
fn join_segments(segs: Vec<Vec<Node>>) -> Node {
    if segs.len() == 1 {
        return Node::Seq(segs.into_iter().next().unwrap());
    }
    let bare_value = !is_flag(&segs[1][0]) && matches!(segs[1][0], Node::Word(_));
    let first = &segs[0];
    let cut = trailing_unit_start(first, bare_value);
    let prefix = first[..cut].to_vec();
    let mut units = vec![Node::Seq(first[cut..].to_vec())];
    for seg in &segs[1..segs.len() - 1] {
        units.push(Node::Seq(seg.clone()));
    }
    let last = segs.last().unwrap();
    let n = leading_unit_len(last);
    units.push(Node::Seq(last[..n].to_vec()));
    let mut seq = prefix;
    seq.push(Node::Alt(units));
    seq.extend(last[n..].iter().cloned());
    Node::Seq(seq)
}

/// Expand a node into argv variants without a full cartesian product: the
/// first variant takes every optional part and the first alternative, and
/// each further variant changes one choice.
fn expand(node: &Node) -> Vec<Vec<String>> {
    match node {
        Node::Word(w) => vec![vec![w.clone()]],
        Node::Opt(inner) => {
            let mut v = expand(inner);
            v.push(Vec::new());
            v
        }
        Node::Alt(alts) => alts.iter().flat_map(expand).collect(),
        Node::Seq(items) => {
            let per: Vec<Vec<Vec<String>>> = items.iter().map(expand).collect();
            let base: Vec<String> = per.iter().flat_map(|v| v[0].clone()).collect();
            let mut out = vec![base];
            for (i, variants) in per.iter().enumerate() {
                for variant in variants.iter().skip(1) {
                    let mut argv = Vec::new();
                    for (j, vs) in per.iter().enumerate() {
                        argv.extend(if i == j { variant } else { &vs[0] }.iter().cloned());
                    }
                    out.push(argv);
                }
            }
            out
        }
    }
}

/// Sample value for a placeholder; anything else is a literal.
fn substitute(word: &str) -> String {
    // `@file` / `@-` values are read while clap parses: point `@file` at a
    // real file, and swap `@-` for the `@@` literal escape so the test never
    // reads stdin.
    match word {
        "@file" => return format!("@{}", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")),
        "@-" => return "@@-".to_string(),
        _ => {}
    }
    let literal = [
        "PUBLIC",
        "PRIVATE",
        "PERSONAL",
        "HIDDEN",
        "SPACE",
        "FOLDER",
        "LIST",
        "EVERYTHING",
        "WORKSPACE",
    ];
    let is_placeholder = word == "1-4"
        || word == "K=V"
        || (word.chars().any(|c| c.is_ascii_uppercase())
            && !word.chars().any(|c| c.is_ascii_lowercase())
            && !literal.contains(&word));
    if !is_placeholder {
        return word.to_string();
    }
    match word {
        "MS" => "1700000000000",
        "N" | "1-4" => "3",
        "SECS" => "30",
        "PORT" => "53682",
        "SRC:DST" => "a:b",
        "ASSIGNEE:MS" => "9001:3600000",
        "K=V" => "k=v",
        "JSON" => "{}",
        "METHOD" => "GET",
        "PATH" => "/v2/team",
        "DATE" | "D" => "2026-01-01",
        "B" => "true",
        "H" => "#FFFFFF",
        "URL" => "https://example.com/hook",
        "TYPE" => "task",
        "LEVEL" => "edit",
        _ => "9001",
    }
    .to_string()
}

/// The `Commands:` section, up to the first sentence end outside brackets.
fn commands_section(reference: &str) -> String {
    let start = reference.find("Commands: ").expect("no Commands: section") + "Commands: ".len();
    let rest = &reference[start..];
    let mut depth = 0i32;
    let bytes = rest.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'[' | b'(' => depth += 1,
            b']' | b')' => depth -= 1,
            // A sentence end, not the tail of a `...` repeat marker.
            b'.' if depth == 0 && bytes.get(i + 1) == Some(&b' ') && bytes[i - 1] != b'.' => {
                return rest[..i].to_string();
            }
            _ => {}
        }
    }
    panic!("Commands: section has no end");
}

/// Split on `sep` outside brackets and parentheses.
fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            _ => {}
        }
        if c == sep && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

/// Every concrete argv (without the binary name) the reference documents.
fn reference_forms(reference: &str) -> Vec<Vec<String>> {
    let root = Cli::command();
    let mut forms = Vec::new();
    for group in split_top(&commands_section(reference), ';') {
        // `--resolved[=true|false]`: make both alternatives attach to the flag.
        let group = group.replace("[=true|false]", "[=true|=false]");
        let toks = tokenize(&group);
        let mut pos = 0;
        let segs = parse_alts(&toks, &mut pos);
        assert_eq!(pos, toks.len(), "unbalanced brackets in: {group}");
        let mut segs = segs.into_iter();
        let mut first = segs.next().unwrap();
        let Node::Word(resource) = first.remove(0) else {
            panic!("group does not start with a resource: {group}");
        };
        let cmd = root
            .find_subcommand(&resource)
            .unwrap_or_else(|| panic!("unknown resource `{resource}` in the reference"));
        let has_actions = cmd.has_subcommands();

        // Re-split the `|` segments into actions: a segment starting with a
        // subcommand name begins a new action; any other segment continues
        // the alternatives of the current one.
        let mut actions: Vec<Vec<Vec<Node>>> = vec![vec![first]];
        for seg in segs {
            let starts_action = has_actions
                && matches!(seg.first(), Some(Node::Word(w)) if cmd.find_subcommand(w).is_some());
            if starts_action {
                actions.push(vec![seg]);
            } else {
                actions.last_mut().unwrap().push(seg);
            }
        }

        for action in actions {
            if has_actions {
                match action[0].first() {
                    Some(Node::Word(w)) if cmd.find_subcommand(w).is_some() => {}
                    other => panic!("`{resource}` action is not a subcommand: {other:?}"),
                }
            }
            for argv in expand(&join_segments(action)) {
                let mut full = vec![resource.clone()];
                for w in argv {
                    // `--flag[=value]` and `ID[:LEVEL]`: the optional suffix
                    // attaches to the previous word.
                    match w.chars().next() {
                        Some(sep @ ('=' | ':')) => {
                            let v = substitute(&w[1..]);
                            full.last_mut().unwrap().push_str(&format!("{sep}{v}"));
                        }
                        _ => full.push(substitute(&w)),
                    }
                }
                forms.push(full);
            }
        }
    }
    forms
}

#[test]
fn every_agent_reference_command_form_parses() {
    let reference = agent_reference();
    let forms = reference_forms(&reference);
    assert!(
        forms.len() > 300,
        "only {} forms extracted; the reference parser is broken",
        forms.len()
    );
    let failures: Vec<String> = forms
        .iter()
        .filter_map(|argv| {
            let args = std::iter::once("clickup-cli".to_string()).chain(argv.iter().cloned());
            Cli::try_parse_from(args)
                .err()
                .map(|e| format!("clickup-cli {}\n    {}", argv.join(" "), e.kind()))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} agent-reference form(s) do not parse:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The extractor itself: spot-check a few tricky shapes so a parser bug
/// cannot silently skip forms.
#[test]
fn reference_extractor_expands_alternatives() {
    let forms = reference_forms(
        "Commands: list list --folder ID|--space ID|create --folder ID|--space ID --name N [--content T]; \
         task remove-dep [ID] (--depends-on ID or --dependency-of ID); \
         audit-log query --applicability user-activity|other-activity [--page-rows N] (Enterprise; mocks); \
         chat message-send --channel ID [--type message|post]; \
         acl update TYPE ID [--grant-user ID[:LEVEL]]... [--private true|false]; \
         checklist update-item ID ITEM [--resolved[=true|false]]. Updates: x",
    );
    let joined: Vec<String> = forms.iter().map(|f| f.join(" ")).collect();
    for want in [
        "list list --folder 9001",
        "list list --space 9001",
        "list create --folder 9001 --name 3 --content 9001",
        "list create --space 9001 --name 3 --content 9001",
        "list create --folder 9001 --name 3",
        "task remove-dep 9001 --depends-on 9001",
        "task remove-dep 9001 --dependency-of 9001",
        "task remove-dep --depends-on 9001",
        "audit-log query --applicability user-activity --page-rows 3",
        "audit-log query --applicability other-activity --page-rows 3",
        "chat message-send --channel 9001 --type message",
        "chat message-send --channel 9001 --type post",
        "chat message-send --channel 9001",
        "acl update task 9001 --grant-user 9001:edit --private true",
        "acl update task 9001 --grant-user 9001 --private true",
        "acl update task 9001 --grant-user 9001:edit --private false",
        "checklist update-item 9001 9001 --resolved=true",
        "checklist update-item 9001 9001 --resolved=false",
        "checklist update-item 9001 9001",
    ] {
        assert!(
            joined.iter().any(|f| f == want),
            "missing `{want}` in {joined:#?}"
        );
    }
}
