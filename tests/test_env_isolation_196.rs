//! Issue #196: every integration test that spawns the binary goes through
//! the shared isolated baseline in `tests/common`, and that baseline really
//! clears every `CLICKUP_*` variable the CLI reads.

mod common;

use std::path::{Path, PathBuf};

/// Test files allowed to spawn the binary without `tests/common`. Keep this
/// empty unless a file truly cannot use the shared helper, and say why.
const ALLOWLIST: &[&str] = &[];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    files
}

fn rust_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files_recursive(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_test_spawns_the_binary_outside_tests_common() {
    // Built with concat! so this file does not match its own needles.
    let needles = [concat!("cargo", "_bin"), concat!("CARGO_BIN", "_EXE")];
    let mut offenders = Vec::new();
    for file in rust_files(&manifest_dir().join("tests")) {
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        if ALLOWLIST.contains(&name.as_str()) {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for (n, line) in text.lines().enumerate() {
            if needles.iter().any(|needle| line.contains(needle)) {
                offenders.push(format!("tests/{name}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "spawn the binary through tests/common (common::clickup, \
         common::clickup_in, common::std_command_in or common::isolate), \
         not directly:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn every_clickup_env_var_the_cli_reads_is_cleared() {
    let mut files = Vec::new();
    rust_files_recursive(&manifest_dir().join("src"), &mut files);
    let mut missing = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (i, _) in text.match_indices("\"CLICKUP_") {
            let name: String = text[i + 1..]
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                .collect();
            if !common::CLICKUP_ENV_VARS.contains(&name.as_str()) && !missing.contains(&name) {
                missing.push(name);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "add these to CLICKUP_ENV_VARS in tests/common/mod.rs: {missing:?}"
    );
}

#[test]
fn isolate_removes_clickup_vars_and_redirects_home() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut cmd = std::process::Command::new("unused");
    for var in common::CLICKUP_ENV_VARS {
        cmd.env(var, "leaked");
    }
    common::isolate(&mut cmd, dir.path());
    let envs: Vec<_> = cmd.get_envs().collect();
    for var in common::CLICKUP_ENV_VARS {
        let value = envs
            .iter()
            .find(|(k, _)| *k == std::ffi::OsStr::new(var))
            .and_then(|(_, v)| *v);
        assert_eq!(value, None, "{var} must be removed");
    }
    let get = |key: &str| {
        envs.iter()
            .find(|(k, _)| *k == std::ffi::OsStr::new(key))
            .and_then(|(_, v)| v.map(PathBuf::from))
    };
    assert_eq!(get("HOME").as_deref(), Some(dir.path()));
    assert_eq!(get("XDG_CONFIG_HOME"), Some(dir.path().join("xdg")));
    assert_eq!(get("APPDATA"), Some(dir.path().join("xdg")));
    assert_eq!(cmd.get_current_dir(), Some(dir.path()));
}

/// The binary run through the helper sees no token and resolves its global
/// config inside the temp dir. Unix only: on Windows the config dir comes
/// from a known-folder API that ignores env vars.
#[cfg(unix)]
#[test]
fn isolated_binary_sees_no_ambient_config() {
    let cmd = &mut common::clickup();
    let dir = cmd.dir().to_path_buf();
    let out = cmd.arg("status").output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Token:     (not configured)"), "{stdout}");
    let config = stdout
        .lines()
        .find_map(|l| l.strip_prefix("Config:"))
        .expect("status prints the config path");
    let config = PathBuf::from(config.trim());
    // The temp dir may sit behind a symlink (macOS /var -> /private/var).
    let real = dir.canonicalize().unwrap();
    assert!(
        config.starts_with(&dir) || config.starts_with(&real),
        "{}",
        config.display()
    );
}
