//! Configuration errors.

use std::path::PathBuf;

/// Errors from loading, parsing, and validating `unicron.toml`.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// No `unicron.toml` in the instance working directory.
    #[error(
        "configuration file not found at {path}: run `unicron init` in the instance directory first"
    )]
    NotFound { path: PathBuf },

    /// `unicron.toml` exists but could not be read.
    #[error("failed to read configuration file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// `unicron.toml` is not valid TOML or contains unknown keys.
    #[error("invalid unicron.toml: {0}")]
    Parse(#[from] toml::de::Error),

    /// `unicron.toml` parsed but violates the configuration contract.
    #[error("invalid configuration: {0}")]
    Invalid(String),

    /// A role has neither its own model nor an instance default.
    #[error(
        "no model configured for role `{role}`: set [defaults] `model` or [roles.{role}] `model` in unicron.toml"
    )]
    ModelNotConfigured { role: &'static str },
}
