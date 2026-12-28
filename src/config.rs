//! Typed application configuration, validated at startup.

use std::{
    env,
    error::Error,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
};

const DATABASE_PATH_VAR: &str = "GYM_DATABASE_PATH";
const DEFAULT_DATABASE_PATH: &str = "data/gym.db";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    database_path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfigError {
    EmptyDatabasePath,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyDatabasePath => write!(f, "{DATABASE_PATH_VAR} is set but empty"),
        }
    }
}

impl Error for ConfigError {}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| env::var_os(name))
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Result<Self, ConfigError> {
        let database_path = match lookup(DATABASE_PATH_VAR) {
            Some(value) if value.is_empty() => return Err(ConfigError::EmptyDatabasePath),
            Some(value) => value.into(),
            None => DEFAULT_DATABASE_PATH.into(),
        };
        Ok(Self { database_path })
    }

    pub fn database_path(&self) -> &Path {
        &self.database_path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_default_database_path_when_unset() {
        let config = Config::from_lookup(|_| None);
        assert_eq!(
            config.as_ref().map(Config::database_path),
            Ok(Path::new(DEFAULT_DATABASE_PATH))
        );
    }

    #[test]
    fn uses_configured_database_path() {
        let config =
            Config::from_lookup(|name| (name == DATABASE_PATH_VAR).then(|| "other.db".into()));
        assert_eq!(
            config.as_ref().map(Config::database_path),
            Ok(Path::new("other.db"))
        );
    }

    #[test]
    fn rejects_empty_database_path() {
        assert_eq!(
            Config::from_lookup(|_| Some(OsString::new())),
            Err(ConfigError::EmptyDatabasePath)
        );
    }
}
