# Contributing to clickup-cli

Thanks for taking the time to contribute. This is a mostly-solo project, so the process is deliberately lightweight.

## Before you start

- For bugs and feature requests, **open an issue first** so we can agree on scope before you spend time on a PR.
- For security issues, **don't** open a public issue — see [SECURITY.md](SECURITY.md) for the private disclosure channel.
- Small docs/typo fixes are fine to send as a direct PR without a prior issue.

## Development setup

You need Rust 1.88+ (`rustup` makes this easy).

```bash
git clone https://github.com/nicholasbester/clickup-cli.git
cd clickup-cli
cargo build
cargo test
cargo run -- --help
```

A local ClickUp token is useful for manual testing but not required for tests — the test suite uses `wiremock` to stub HTTP calls.

## Project layout

- `src/main.rs` → `src/lib.rs` — entry point
- `src/commands/{resource}.rs` — one file per API resource group
- `src/models/{resource}.rs` — serde structs for API responses
- `src/client.rs`, `src/config.rs`, `src/output.rs`, `src/error.rs` — core
- `src/mcp.rs` + `src/mcp/{classify,filter}.rs` — MCP server and tool filtering
- `tests/test_*.rs` — integration tests
- `docs/` — Jekyll site for clickup-cli.com
- `packaging/aur/` — AUR PKGBUILD (auto-updated on release)

## PR expectations

- **Keep changes focused.** One logical change per PR. Refactors go in separate PRs from feature work.
- **Tests required for behavior changes.** Existing patterns live in `tests/test_*.rs`; mirror them.
- **Spawn the binary through `tests/common`.** Add `mod common;` to the test file and build the command with `common::clickup_in(dir)` (you own the `TempDir`), `common::clickup()` (it owns one; use `.dir()` for its path), `common::bin("clkup")`, `common::std_command_in` for a `std::process::Command` (e.g. a pty), or `common::shell_in` for a shell that runs the binary. Use `common::git_in` to build a test repository. Each sets `HOME`, `XDG_CONFIG_HOME` and `APPDATA` to the temp dir, runs in it, and removes every `CLICKUP_*` variable and the `GIT_*` variables that redirect git; add back only what the test needs (`CLICKUP_API_URL`, `CLICKUP_TOKEN`, `CLICKUP_CONFIG`, ...). On Windows `dirs::config_dir()` ignores `APPDATA`, so a test that writes or reads the global config must set `CLICKUP_CONFIG` or be `#[cfg(unix)]`. `tests/test_env_isolation_196.rs` fails on a direct `cargo_bin` / `CARGO_BIN_EXE_*` / `bin_path` / `target/debug` spawn outside `tests/common`, on a new `CLICKUP_*` variable missing from `common::CLICKUP_ENV_VARS`, and when a `.clickup.toml` sits above the system temp dir.
- **No unrelated formatting or dependency bumps.** Dependabot handles deps; `cargo fmt` on touched lines only.
- **Commit messages** follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `chore:`, `docs:`, `ci:`, `refactor:`, `test:`). Subject under ~70 chars.
- **CI must pass** — build, test, `cargo deny check`, Alpine smoke-test all run automatically on push.

## Making a release

For my own reference — this section is internal. Contributors don't cut releases.

1. Bump `Cargo.toml` version
2. Bump `npm/package.json` version (keep in sync)
3. Update `CHANGELOG.md` with a new `## [X.Y.Z] - YYYY-MM-DD` section and footer compare link
4. `cargo build` (regenerates `Cargo.lock`)
5. `cargo test` (sanity)
6. Commit as `release: vX.Y.Z`
7. Tag `vX.Y.Z` (annotated)
8. `git push origin main vX.Y.Z` — the release workflow takes over from there

`docs/_config.yml` (Jekyll `version`) and `docs/changelog.md` update themselves via the sync-changelog workflow after the push lands.

Prereleases: use `X.Y.Z-rc1` style. Workflow guards skip crates.io / npm / Homebrew / AUR publish on any tag containing a hyphen, so RC tags are safe for dry-running CI gates. The release workflow checks the tag against `Cargo.toml`: a `vX.Y.Z` tag must equal its version exactly, and a `vX.Y.Z-rcN` tag needs `Cargo.toml` at `X.Y.Z` (or `X.Y.Z-rcN`).

If a release run fails: crates.io publishes first, and nothing else is published unless it succeeds. Release assets are never overwritten (`overwrite_files: false`), and the run checks the published assets against `SHA256SUMS` before npm and Homebrew record any hash. If that check fails after a partial run, delete the GitHub release (not the tag) and re-run the workflow. That is only safe while npm and Homebrew have not published the version: once they have, their recorded hashes must keep matching the release, so never delete or replace that release; fix forward with a new patch version. (If npm already has the version, the npm job checks that its recorded hashes still match the release and fails loudly if not.)

## Code of conduct

By contributing you agree to abide by the [Code of Conduct](CODE_OF_CONDUCT.md).
