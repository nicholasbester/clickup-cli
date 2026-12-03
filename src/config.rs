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
                return Err(CliError::ConfigError(
                    "CLICKUP_CONFIG must not be empty".into(),
                ));
            }
            return Ok(PathBuf::from(path));
        }
        let config_dir = dirs::config_dir()
            .ok_or_else(|| CliError::ConfigError("Could not determine config directory".into()))?;
        Ok(config_dir.join("clickup-cli").join("config.toml"))
    }

    /// Walk from `start` up to filesystem root, returning the nearest `.clickup.toml`.
    pub fn find_project_config(start: &std::path::Path) -> Option<PathBuf> {
        start.ancestors().find_map(|dir| {
            let candidate = dir.join(".clickup.toml");
            candidate.is_file().then_some(candidate)
        })
    }

    /// Load config: nearest .clickup.toml walking up from CWD, then global config
    pub fn load() -> Result<Self, CliError> {
        Self::load_from(&Self::active_path()?)
    }

    /// An explicit config path isolates all config access, including ancestor lookup.
    pub fn active_path() -> Result<PathBuf, CliError> {
        if std::env::var_os("CLICKUP_CONFIG").is_none() {
            if let Ok(cwd) = std::env::current_dir() {
                if let Some(path) = Self::find_project_config(&cwd) {
                    let config = Self::load_from(&path)?;
                    if !config.auth.token.is_empty()
                        || config.auth.storage == TokenStorage::Keychain
                    {
                        return Ok(path);
                    }
                }
            }
        }
        Self::config_path()
    }

    pub fn load_from(path: &std::path::Path) -> Result<Self, CliError> {
        if !path.exists() {
            return Err(CliError::ConfigError("Not configured".into()));
        }
        let contents = std::fs::read_to_string(path)?;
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
            CliError::ConfigError(format!(
                "Invalid config file {}{}: check the TOML syntax",
                path.display(),
                location
            ))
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
