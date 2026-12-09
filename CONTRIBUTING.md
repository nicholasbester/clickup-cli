# Contributing to clickup-cli

Thanks for taking the time to contribute. This is a mostly-solo project, so the process is deliberately lightweight. Every change to `main` goes through a pull request, including the maintainer's own.

## Before you start

- For bugs and feature requests, **open an issue first** so we can agree on scope before you spend time on a PR.
- For larger features (a new command group, a new output mode, a TUI, anything that adds a dependency), **sketch the approach in the issue** before writing code: what the first version covers, how it fits into the existing client/config/output layers, and what comes later. A few bullets or an ASCII mock is plenty.
- For security issues, **don't** open a public issue — see [SECURITY.md](SECURITY.md) for the private disclosure channel.
- Small docs/typo fixes are fine to send as a direct PR without a prior issue.

## How to contribute

1. Fork the repository and create a branch from `main` (e.g. `fix/123-short-name` or `feat/123-short-name`).
2. Make your change with tests (see [PR expectations](#pr-expectations)).
3. Run the same checks CI runs:

   ```bash
   cargo fmt --all --check
   cargo clippy --locked --all-targets --all-features -- -D warnings
   cargo test --locked
   # auth/config without the OS keyring feature
   cargo test --locked --no-default-features --lib --test test_auth_cli --test test_auth_storage --test test_config
   # only if you touched npm/
   node --test npm/test/install.test.js
   ```

4. Push to your fork and open a pull request against `main`. Fill in the PR template and link the issue (`Fixes #123`).
5. Address review feedback with new commits on the same branch. Please don't force-push once review has started; it makes the follow-up hard to read. The PR is squash-merged, so the history stays clean either way.

## Development setup

You need Rust 1.88+ (`rustup` makes this easy).

```bash
git clone https://github.com/<you>/clickup-cli.git
cd clickup-cli
cargo build
cargo test
cargo run -- --help
```

A local ClickUp token is useful for manual testing but not required for tests — the test suite uses `wiremock` to stub HTTP calls. Tests must never call the real ClickUp API.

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
- **Keep the CLI and MCP in step.** A new or changed command usually needs the matching MCP tool in `src/mcp.rs`, plus the docs that describe it: `README.md`, `docs/commands.md`, `docs/mcp.md`, `CLAUDE.md` and the agent reference in `src/commands/agent_config.rs`. Adding or removing an MCP tool also changes the tool count those files quote. The agent block in `CLAUDE.md` must match `cargo run -- agent-config show` exactly (`tests/test_agent_reference_178.rs` checks it). Add a `CHANGELOG.md` entry under `[Unreleased]`.
- **No unrelated formatting or dependency bumps.** Dependabot handles deps; `cargo fmt` on touched lines only.
- **Commit messages** follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `chore:`, `docs:`, `ci:`, `refactor:`, `test:`). Subject under ~70 chars.

## What has to pass before merge

`main` is protected: it only changes through a pull request, nobody can push to it directly, force-push it or delete it, and these checks must be green:

| Check | What it runs |
|-------|--------------|
| `test (ubuntu-latest)`, `test (macos-latest)`, `test (windows-latest)` | `cargo test` on all three platforms |
| `lint` | `cargo fmt --check`, `cargo clippy -D warnings`, npm installer tests |
| `msrv` | build on the minimum supported Rust version |
| `coverage` | test coverage report |

Two more run only when relevant files change: `check` from the cargo-deny workflow (licenses and RustSec advisories, when `Cargo.toml`, `Cargo.lock` or `deny.toml` change) and `docker build` (Alpine smoke test, when `src/`, `Cargo.toml`, `Cargo.lock`, the Dockerfile or `.dockerignore` change). When they run, they should pass too.

If this is your first contribution, CI on your PR waits until a maintainer approves the workflow run. That's a GitHub safeguard for forks, not a sign anything is wrong.

## Making a release

For my own reference — this section is internal. Contributors don't cut releases.

1. On a branch `release/vX.Y.Z`:
   1. Bump `Cargo.toml` version
   2. Bump `npm/package.json` version (keep in sync)
   3. Update `CHANGELOG.md` with a new `## [X.Y.Z] - YYYY-MM-DD` section and footer compare link
   4. `cargo build` (regenerates `Cargo.lock`)
   5. `cargo test --locked` (sanity)
   6. Commit as `release: vX.Y.Z`
2. Open a PR titled `release: vX.Y.Z` and squash-merge it once CI is green.
3. Tag the PR's merge commit (not the tip of `main`, in case the docs-sync PR has already merged on top): `git fetch origin && git tag -a vX.Y.Z "$(gh pr view <PR> --json mergeCommit -q .mergeCommit.oid)" -m "vX.Y.Z"`.
4. `git push origin vX.Y.Z` — the release workflow takes over from there.

`docs/_config.yml` (Jekyll `version`) and `docs/changelog.md` are regenerated by the sync-changelog workflow after any merge that changes `CHANGELOG.md` or `Cargo.toml`. Because nothing pushes to `main` directly, it opens a `docs: sync changelog…` PR from a `bot/docs-sync-*` branch and starts CI on it; merge that PR once it's green (a newer sync PR closes the older one). It doesn't block the release: the tag goes on the release PR's merge commit either way.

Prereleases: use `X.Y.Z-rc1` style. Workflow guards skip crates.io / npm / Homebrew / AUR publish on any tag containing a hyphen, so RC tags are safe for dry-running CI gates. The release workflow checks the tag against `Cargo.toml`: a `vX.Y.Z` tag must equal its version exactly, and a `vX.Y.Z-rcN` tag needs `Cargo.toml` at `X.Y.Z` (or `X.Y.Z-rcN`).

If a release run fails: crates.io publishes first, and nothing else is published unless it succeeds. Release assets are never overwritten (`overwrite_files: false`), and the run checks the published assets against `SHA256SUMS` before npm and Homebrew record any hash. If that check fails after a partial run, delete the GitHub release (not the tag) and re-run the workflow. That is only safe while npm and Homebrew have not published the version: once they have, their recorded hashes must keep matching the release, so never delete or replace that release; fix forward with a new patch version. (If npm already has the version, the npm job checks that its recorded hashes still match the release and fails loudly if not.)

## Code of conduct

By contributing you agree to abide by the [Code of Conduct](CODE_OF_CONDUCT.md).
