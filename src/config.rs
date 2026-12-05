use crate::auth_token::TokenKind;
use crate::error::CliError;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub defaults: DefaultsConfig,
    #[serde(default)]
    pub git: GitConfig,
    /// The OAuth app last used by `auth login` (client ID only; the secret
    /// is never stored). Not a credential: `auth logout` keeps it.
    #[serde(default, skip_serializing_if = "OAuthAppConfig::is_empty")]
    pub oauth: OAuthAppConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct OAuthAppConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

impl OAuthAppConfig {
    pub fn is_empty(&self) -> bool {
        self.client_id.is_none()
    }

    /// The saved client ID, if it is a usable (non-blank) value.
    pub fn saved_client_id(&self) -> Option<String> {
        self.client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    }
}

#[derive(Serialize, Deserialize, Default)]
pub struct AuthConfig {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(default, skip_serializing_if = "TokenKind::is_personal")]
    pub kind: TokenKind,
    #[serde(default, skip_serializing_if = "TokenStorage::is_file")]
    pub storage: TokenStorage,
}

// Hand-written so a stray `{:?}` never prints the token.
impl std::fmt::Debug for AuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthConfig")
            .field("token", &"[REDACTED]")
            .field("kind", &self.kind)
            .field("storage", &self.storage)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenStorage {
    #[default]
    File,
    Keychain,
}

impl TokenStorage {
    pub fn is_file(&self) -> bool {
        *self == Self::File
    }
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct DefaultsConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Read per file by `lib.rs::config_output`, which names the file the
    /// value came from in its warning; the merged config from
    /// `load_optional` leaves it `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct GitConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbose: Option<bool>,
}

impl Config {
    pub fn config_path() -> Result<PathBuf, CliError> {
        if let Some(path) = std::env::var_os("CLICKUP_CONFIG") {
            if path.is_empty() {
                return Err(CliError::ConfigFile {
                    message: "CLICKUP_CONFIG must not be empty".into(),
                    hint: "Unset CLICKUP_CONFIG or point it at a config file".into(),
                    malformed: false,
                });
            }
            return Ok(PathBuf::from(path));
        }
        let config_dir = dirs::config_dir()
            .ok_or_else(|| CliError::ConfigError("Could not determine config directory".into()))?;
        Ok(config_dir.join("clickup-cli").join("config.toml"))
    }

    /// Walk from `start` up to filesystem root, returning the nearest `.clickup.toml`.
    /// A symlink counts even when its target is missing, so a dangling link
    /// is reported (by `load_if_exists`) instead of being skipped silently.
    pub fn find_project_config(start: &std::path::Path) -> Option<PathBuf> {
        start.ancestors().find_map(|dir| {
            let candidate = dir.join(".clickup.toml");
            let found = candidate.is_file()
                || std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.file_type().is_symlink());
            found.then_some(candidate)
        })
    }

    /// The nearest project `.clickup.toml` above the current directory, or
    /// `None` when `CLICKUP_CONFIG` is set (an explicit config path isolates
    /// all config access, including ancestor lookup).
    pub fn project_path() -> Option<PathBuf> {
        if std::env::var_os("CLICKUP_CONFIG").is_some() {
            return None;
        }
        std::env::current_dir()
            .ok()
            .and_then(|cwd| Self::find_project_config(&cwd))
    }

    /// The config files in effect, highest precedence first: the nearest
    /// project `.clickup.toml`, then the global config. A missing file is
    /// skipped; a file that exists but cannot be read or parsed is an error.
    pub fn load_layers() -> Result<Vec<(PathBuf, Self)>, CliError> {
        let mut layers = Vec::new();
        for path in Self::project_path()
            .into_iter()
            .chain(std::iter::once(Self::config_path()?))
        {
            if let Some(config) = Self::load_if_exists(&path)? {
                layers.push((path, config));
            }
        }
        Ok(layers)
    }

    /// The effective config, merged key by key (project over global), or
    /// `None` when no config file exists. `[auth]` moves as a unit: it comes
    /// from the project file only if that file holds credentials (a token or
    /// a keychain marker), so a commit-safe, token-less project file can
    /// still set the workspace, output and `[git]` settings. `[oauth]` is
    /// global-only (`auth login` saves and reads it there), so a project
    /// file's `[oauth]` is ignored. `[defaults] output` is left `None`: the
    /// binary reads it per file through `lib.rs::config_output`, so a merged
    /// copy here would be dead.
    pub fn load_optional() -> Result<Option<Self>, CliError> {
        let global = Self::config_path()?;
        let mut oauth = OAuthAppConfig::default();
        let merged = Self::load_layers()?
            .into_iter()
            .map(|(path, mut config)| {
                if path == global {
                    oauth = std::mem::take(&mut config.oauth);
                }
                config
            })
            .reduce(|higher, lower| higher.over(lower));
        Ok(merged.map(|mut config| {
            config.oauth = oauth;
            config.defaults.output = None;
            config
        }))
    }

    /// Like `load_optional`, but no config file at all is "Not configured".
    pub fn load() -> Result<Self, CliError> {
        Self::load_optional()?.ok_or_else(|| CliError::ConfigError("Not configured".into()))
    }

    /// The file whose `[auth]` section is in effect: the project file if it
    /// holds credentials, else the global config.
    pub fn active_path() -> Result<PathBuf, CliError> {
        if let Some(path) = Self::project_path() {
            if Self::load_if_exists(&path)?.is_some_and(|c| c.has_credentials()) {
                return Ok(path);
            }
        }
        Self::config_path()
    }

    /// Whether this file holds credentials (a token or a keychain marker),
    /// i.e. whether its `[auth]` section takes effect.
    pub fn has_credentials(&self) -> bool {
        !self.auth.token.is_empty() || self.auth.storage == TokenStorage::Keychain
    }

    /// `self` (higher precedence) laid over `lower`, key by key. A blank
    /// string counts as unset. `[oauth]` is not merged (see `load_optional`).
    fn over(self, lower: Self) -> Self {
        fn pick(higher: Option<String>, lower: Option<String>) -> Option<String> {
            higher.filter(|v| !v.trim().is_empty()).or(lower)
        }
        Config {
            auth: if self.has_credentials() {
                self.auth
            } else {
                lower.auth
            },
            defaults: DefaultsConfig {
                workspace_id: pick(self.defaults.workspace_id, lower.defaults.workspace_id),
                // Resolved from the raw layers by `lib.rs::config_output`.
                output: None,
            },
            git: GitConfig {
                enabled: self.git.enabled.or(lower.git.enabled),
                verbose: self.git.verbose.or(lower.git.verbose),
            },
            oauth: OAuthAppConfig::default(),
        }
    }

    /// Whether `path` is absent. Not found, or a parent that is not a
    /// directory, both mean missing. A symlink whose target does not exist
    /// is an error: the link is there, so the user meant to have a config.
    fn is_missing(path: &std::path::Path) -> Result<bool, CliError> {
        match std::fs::metadata(path) {
            Ok(_) => Ok(false),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
                    Err(file_error(
                        path,
                        format!(
                            "Config {} is a symlink whose target does not exist",
                            path.display()
                        ),
                        false,
                    ))
                } else {
                    Ok(true)
                }
            }
            Err(e) => Err(read_error(path, e)),
        }
    }

    /// Load `path`, or `None` if it is missing. Any other failure (no
    /// permission, a directory, a dangling symlink, invalid TOML) is an
    /// error naming the path.
    pub fn load_if_exists(path: &std::path::Path) -> Result<Option<Self>, CliError> {
        if Self::is_missing(path)? {
            return Ok(None);
        }
        Self::load_from(path).map(Some)
    }

    pub fn load_from(path: &std::path::Path) -> Result<Self, CliError> {
        if Self::is_missing(path)? {
            return Err(CliError::ConfigError("Not configured".into()));
        }
        let contents = std::fs::read_to_string(path).map_err(|e| read_error(path, e))?;
        // toml's error Display quotes the offending source line, which may be the
        // token itself. Report only the location.
        toml::from_str(&contents).map_err(|e| {
            let location = e
                .span()
                .map(|span| {
                    // Count on bytes: a span that is not on a char boundary
                    // must not turn a config error into a panic.
                    let end = span.start.min(contents.len());
                    let line = contents.as_bytes()[..end]
                        .iter()
                        .filter(|&&b| b == b'\n')
                        .count()
                        + 1;
                    format!(" at line {}", line)
                })
                .unwrap_or_default();
            file_error(
                path,
                format!(
                    "Invalid config file {}{}: check the TOML syntax",
                    path.display(),
                    location
                ),
                true,
            )
        })
    }

    pub fn save(&self) -> Result<(), CliError> {
        let path = Self::config_path()?;
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<(), CliError> {
        let contents = self.to_toml()?;
        write_private(path, &contents)
    }

    /// Serialize to the TOML text `save_to` would write.
    pub fn to_toml(&self) -> Result<String, CliError> {
        toml::to_string_pretty(self)
            .map_err(|e| CliError::ConfigError(format!("Failed to serialize config: {}", e)))
    }
}

/// An I/O error reading a config file, with the path in the message.
/// Non-UTF-8 content counts as malformed (setup/login can replace it).
fn read_error(path: &std::path::Path, e: std::io::Error) -> CliError {
    if e.kind() == std::io::ErrorKind::InvalidData {
        return file_error(
            path,
            format!("Invalid config file {}: not UTF-8 text", path.display()),
            true,
        );
    }
    file_error(
        path,
        format!("Cannot read config {}: {}", path.display(), e),
        false,
    )
}

/// A config file that exists but cannot be used. `setup` is suggested only
/// for a malformed global config, which it backs up and replaces; anything
/// else (a project file, a permission problem) needs the file fixed.
fn file_error(path: &std::path::Path, message: String, malformed: bool) -> CliError {
    let global = Config::config_path().is_ok_and(|g| g == path);
    let hint = if global && malformed {
        format!(
            "Fix the TOML in {}, or run 'clickup-cli setup' to replace it (the old file is kept as .bak)",
            path.display()
        )
    } else {
        format!("Fix or remove {}", path.display())
    };
    CliError::ConfigFile {
        message,
        hint,
        malformed,
    }
}

/// Atomically replace `path` with `contents`, owner-only.
///
/// Writes to a temp file in the same directory and renames it over the target:
/// a crash never leaves a half-written token behind, and the new file is
/// created private (0600 on Unix) regardless of the umask or of the old file's
/// mode. A symlinked config (dotfile managers such as stow or home-manager) is
/// followed: the link is kept and its target is replaced.
pub fn write_private(path: &std::path::Path, contents: &str) -> Result<(), CliError> {
    let resolved;
    let path = if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        resolved = std::fs::canonicalize(path).map_err(|e| {
            CliError::ConfigError(format!(
                "Config {} is a symlink whose target cannot be resolved: {}",
                path.display(),
                e
            ))
        })?;
        resolved.as_path()
    } else {
        path
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(contents.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| CliError::IoError(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn project_keys_override_global_keys_one_by_one() {
        let project = parse("[defaults]\nworkspace_id = '222'\n[git]\nenabled = false\n");
        let global = parse(
            "[auth]\ntoken = 'pk_global'\n[defaults]\nworkspace_id = '111'\noutput = 'json'\n[git]\nenabled = true\nverbose = false\n[oauth]\nclient_id = 'app'\n",
        );
        let merged = project.over(global);
        assert_eq!(merged.auth.token, "pk_global");
        assert_eq!(merged.defaults.workspace_id.as_deref(), Some("222"));
        // `[defaults] output` is resolved per file by lib.rs::config_output.
        assert_eq!(merged.defaults.output, None);
        assert_eq!(merged.git.enabled, Some(false));
        assert_eq!(merged.git.verbose, Some(false));
        // [oauth] is global-only; load_optional restores it from the global file.
        assert_eq!(merged.oauth.client_id, None);
    }

    #[test]
    fn auth_comes_whole_from_a_project_file_with_credentials() {
        let project = parse("[auth]\nstorage = 'keychain'\nkind = 'oauth'\n");
        let global = parse("[auth]\ntoken = 'pk_global'\n[defaults]\nworkspace_id = '111'\n");
        let merged = project.over(global);
        assert!(merged.auth.token.is_empty());
        assert_eq!(merged.auth.storage, TokenStorage::Keychain);
        assert_eq!(merged.auth.kind, TokenKind::Oauth);
        assert_eq!(merged.defaults.workspace_id.as_deref(), Some("111"));
    }

    #[test]
    fn blank_project_values_do_not_mask_global_ones() {
        let project = parse("[defaults]\nworkspace_id = ' '\noutput = ''\n");
        let global = parse("[defaults]\nworkspace_id = '111'\noutput = 'csv'\n");
        let merged = project.over(global);
        assert_eq!(merged.defaults.workspace_id.as_deref(), Some("111"));
        assert_eq!(merged.defaults.output, None);
    }

    #[test]
    fn load_if_exists_separates_missing_from_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Config::load_if_exists(&dir.path().join("none.toml"))
            .unwrap()
            .is_none());
        let message = Config::load_if_exists(dir.path()).unwrap_err().to_string();
        assert!(message.starts_with("Cannot read config "), "{message}");
        // A parent that is a plain file (ENOTDIR) is missing, not an error.
        let file = dir.path().join("plain");
        std::fs::write(&file, "").unwrap();
        assert!(Config::load_if_exists(&file.join("config.toml"))
            .unwrap()
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_is_an_error_not_missing() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink(dir.path().join("gone.toml"), &link).unwrap();
        let err = Config::load_if_exists(&link).unwrap_err();
        assert!(err
            .to_string()
            .contains("symlink whose target does not exist"));
        assert!(err.hint().unwrap().starts_with("Fix or remove "));
    }
}
