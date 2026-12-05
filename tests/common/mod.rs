//! Shared helpers for integration tests that spawn the `clickup-cli` or
//! `clkup` binary (#196).
//!
//! Every spawned binary must start from the same isolated environment, so a
//! developer's real config or exported `CLICKUP_*` variables can never leak
//! into a test:
//!
//! - `HOME`, `XDG_CONFIG_HOME` and `APPDATA` point into a temp dir, so the
//!   global config path resolves inside it;
//! - the working directory is that temp dir, so no project `.clickup.toml`
//!   (and no git branch) from the checkout is picked up;
//! - every `CLICKUP_*` variable is removed, including `CLICKUP_CONFIG`.
//!
//! Tests then add back exactly what they need (`CLICKUP_API_URL`,
//! `CLICKUP_TOKEN`, ...). Use [`clickup`] when the test does not care about
//! the directory (the returned [`Isolated`] owns it and derefs to the
//! command), or [`clickup_in`] when the test owns its own `TempDir`.
//!
//! `tests/test_env_isolation_196.rs` fails if a test file spawns the binary
//! without going through this module.

#![allow(dead_code)]

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Every environment variable the CLI reads (grep `src/` for `"CLICKUP_`).
/// Any other inherited `CLICKUP_*` variable is removed as well.
pub const CLICKUP_ENV_VARS: &[&str] = &[
    "CLICKUP_API_URL",
    "CLICKUP_CLIENT_ID",
    "CLICKUP_CLIENT_SECRET",
    "CLICKUP_CONFIG",
    "CLICKUP_DRY_RUN",
    "CLICKUP_GIT_DETECT",
    "CLICKUP_MCP_DRY_RUN",
    "CLICKUP_MCP_EXCLUDE_GROUPS",
    "CLICKUP_MCP_EXCLUDE_TOOLS",
    "CLICKUP_MCP_GROUPS",
    "CLICKUP_MCP_PROFILE",
    "CLICKUP_MCP_READ_ONLY",
    "CLICKUP_MCP_TOOLS",
    "CLICKUP_OAUTH_CLIENT_ID",
    "CLICKUP_OAUTH_CLIENT_SECRET",
    "CLICKUP_OAUTH_TOKEN",
    "CLICKUP_OUTPUT",
    "CLICKUP_READ_ONLY",
    "CLICKUP_TASK_ID",
    "CLICKUP_TOKEN",
    "CLICKUP_WORKSPACE",
];

/// Path of a built binary of this package (`clickup-cli` or `clkup`).
pub fn bin_path(bin: &str) -> PathBuf {
    match bin {
        "clickup-cli" => PathBuf::from(env!("CARGO_BIN_EXE_clickup-cli")),
        "clkup" => PathBuf::from(env!("CARGO_BIN_EXE_clkup")),
        other => panic!("unknown binary {other}"),
    }
}

/// Apply the isolated baseline to `cmd`, with `dir` as HOME and cwd.
pub fn isolate(cmd: &mut std::process::Command, dir: &Path) {
    cmd.current_dir(dir)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("xdg"))
        .env("APPDATA", dir.join("xdg"));
    for var in CLICKUP_ENV_VARS {
        cmd.env_remove(var);
    }
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("CLICKUP_") {
            cmd.env_remove(key);
        }
    }
}

/// A `std::process::Command` for `bin`, isolated in `dir`.
pub fn std_command_in(bin: &str, dir: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(bin_path(bin));
    isolate(&mut cmd, dir);
    cmd
}

/// An `assert_cmd` command for `bin`, isolated in `dir` (the caller keeps
/// `dir` alive until the command has run).
pub fn bin_in(bin: &str, dir: &Path) -> assert_cmd::Command {
    assert_cmd::Command::from_std(std_command_in(bin, dir))
}

/// `clickup-cli`, isolated in `dir`.
pub fn clickup_in(dir: &Path) -> assert_cmd::Command {
    bin_in("clickup-cli", dir)
}

/// An isolated command that owns its temp dir, so the dir lives exactly as
/// long as the command. Derefs to `assert_cmd::Command`.
pub struct Isolated {
    cmd: assert_cmd::Command,
    dir: TempDir,
}

impl Isolated {
    /// The temp dir used as HOME and cwd.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }
}

impl Deref for Isolated {
    type Target = assert_cmd::Command;
    fn deref(&self) -> &Self::Target {
        &self.cmd
    }
}

impl DerefMut for Isolated {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.cmd
    }
}

/// `bin`, isolated in a fresh temp dir owned by the result.
pub fn bin(bin: &str) -> Isolated {
    let dir = TempDir::new().expect("create temp dir");
    let cmd = bin_in(bin, dir.path());
    Isolated { cmd, dir }
}

/// `clickup-cli`, isolated in a fresh temp dir owned by the result.
pub fn clickup() -> Isolated {
    bin("clickup-cli")
}
