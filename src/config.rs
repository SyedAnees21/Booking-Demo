//! Typed application configuration, validated at startup.

use std::{
    collections::HashMap,
    env,
    ffi::OsString,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    str::FromStr,
};

use tracing::Level;

use crate::error::ConfigError;

const ENVIRONMENT: &str = "GYM_ENV";
const BIND_ADDRESS: &str = "GYM_BIND_ADDR";
const DATABASE_PATH: &str = "GYM_DATABASE_PATH";
const STATIC_DIR: &str = "GYM_STATIC_DIR";
const LOG_LEVEL: &str = "GYM_LOG_LEVEL";
const LOG_DIR: &str = "GYM_LOG_DIR";
const METRICS_ENABLED: &str = "GYM_METRICS_ENABLED";
const HSTS_ENABLED: &str = "GYM_HSTS_ENABLED";

const DOTENV_FILE: &str = ".env";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    Development,
    Production,
}

impl FromStr for Environment {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "development" => Ok(Self::Development),
            "production" => Ok(Self::Production),
            _ => Err(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub environment: Environment,
    pub bind_address: SocketAddr,
    pub database_path: PathBuf,
    pub static_dir: PathBuf,
    pub log_level: Level,
    /// Where production writes its JSON log files.
    pub log_dir: PathBuf,
    /// Serves `GET /metrics`. It has no login, so keep it off public addresses.
    pub metrics_enabled: bool,
    /// Sends HSTS. Enable only when the site is served entirely over HTTPS.
    pub hsts_enabled: bool,
}

impl Config {
    /// Reads the process environment. In development, `.env` supplies missing values.
    pub fn load() -> Result<Self, ConfigError> {
        let environment = |name: &str| env::var_os(name);
        if parse_environment(&environment)? == Environment::Production {
            return Self::from_lookup(environment);
        }

        let dotenv = read_dotenv(Path::new(DOTENV_FILE))?;
        let combined = |name: &str| environment(name).or_else(|| dotenv.get(name).cloned());
        if parse_environment(&combined)? == Environment::Production {
            return Err(ConfigError::ProductionInDotenv);
        }
        Self::from_lookup(combined)
    }

    /// Builds and validates the configuration from any source of named values.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Result<Self, ConfigError> {
        let environment = parse_environment(&lookup)?;
        let database_path = match path(&lookup, DATABASE_PATH)? {
            Some(path) => path,
            None if environment == Environment::Production => {
                return Err(ConfigError::Missing(DATABASE_PATH));
            }
            None => "data/gym.db".into(),
        };

        Ok(Self {
            environment,
            bind_address: parsed(&lookup, BIND_ADDRESS, "an address such as 127.0.0.1:3000")?
                .unwrap_or_else(|| (Ipv4Addr::LOCALHOST, 3000).into()),
            database_path,
            static_dir: path(&lookup, STATIC_DIR)?.unwrap_or_else(|| "static".into()),
            log_level: parsed(
                &lookup,
                LOG_LEVEL,
                "one of error, warn, info, debug or trace",
            )?
            .unwrap_or(Level::INFO),
            log_dir: path(&lookup, LOG_DIR)?.unwrap_or_else(|| "logs".into()),
            metrics_enabled: flag(&lookup, METRICS_ENABLED)?,
            hsts_enabled: flag(&lookup, HSTS_ENABLED)?,
        })
    }
}

fn parse_environment(
    lookup: &impl Fn(&str) -> Option<OsString>,
) -> Result<Environment, ConfigError> {
    parsed(lookup, ENVIRONMENT, "development or production")
        .map(|value| value.unwrap_or(Environment::Development))
}

fn flag(
    lookup: &impl Fn(&str) -> Option<OsString>,
    name: &'static str,
) -> Result<bool, ConfigError> {
    parsed(lookup, name, "true or false").map(Option::unwrap_or_default)
}

fn parsed<T: FromStr>(
    lookup: &impl Fn(&str) -> Option<OsString>,
    name: &'static str,
    expected: &'static str,
) -> Result<Option<T>, ConfigError> {
    lookup(name)
        .map(|value| {
            value
                .to_str()
                .and_then(|value| value.parse().ok())
                .ok_or(ConfigError::Invalid { name, expected })
        })
        .transpose()
}

fn path(
    lookup: &impl Fn(&str) -> Option<OsString>,
    name: &'static str,
) -> Result<Option<PathBuf>, ConfigError> {
    match lookup(name) {
        Some(value) if value.is_empty() => Err(ConfigError::Invalid {
            name,
            expected: "a non-empty path",
        }),
        value => Ok(value.map(PathBuf::from)),
    }
}

/// Reads the file without changing the process environment. A missing file is empty.
/// Parse errors are not passed on because they quote the offending line.
fn read_dotenv(path: &Path) -> Result<HashMap<String, OsString>, ConfigError> {
    let entries = match dotenvy::from_path_iter(path) {
        Ok(entries) => entries,
        Err(error) if error.not_found() => return Ok(HashMap::new()),
        Err(_) => return Err(ConfigError::UnreadableDotenv),
    };
    entries
        .map(|entry| entry.map(|(name, value)| (name, value.into())))
        .collect::<Result<_, _>>()
        .map_err(|_| ConfigError::UnreadableDotenv)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn load(values: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::from_lookup(|name| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        })
    }

    #[test]
    fn development_defaults_are_local_and_private() -> Result<(), ConfigError> {
        let config = load(&[])?;
        assert_eq!(config.environment, Environment::Development);
        assert!(config.bind_address.ip().is_loopback());
        assert_eq!(config.database_path, Path::new("data/gym.db"));
        assert_eq!(config.log_level, Level::INFO);
        assert!(!config.metrics_enabled);
        assert!(!config.hsts_enabled);
        Ok(())
    }

    #[test]
    fn reads_every_configured_value() {
        assert_eq!(
            load(&[
                (ENVIRONMENT, "production"),
                (BIND_ADDRESS, "[::1]:8080"),
                (DATABASE_PATH, "other.db"),
                (STATIC_DIR, "public"),
                (LOG_LEVEL, "warn"),
                (LOG_DIR, "log-files"),
                (METRICS_ENABLED, "true"),
                (HSTS_ENABLED, "true"),
            ]),
            Ok(Config {
                environment: Environment::Production,
                bind_address: (std::net::Ipv6Addr::LOCALHOST, 8080).into(),
                database_path: "other.db".into(),
                static_dir: "public".into(),
                log_level: Level::WARN,
                log_dir: "log-files".into(),
                metrics_enabled: true,
                hsts_enabled: true,
            })
        );
    }

    #[test]
    fn production_requires_a_database_path() {
        assert_eq!(
            load(&[(ENVIRONMENT, "production")]),
            Err(ConfigError::Missing(DATABASE_PATH))
        );
    }

    #[test]
    fn invalid_values_are_rejected_without_being_repeated() {
        for name in [
            ENVIRONMENT,
            BIND_ADDRESS,
            LOG_LEVEL,
            METRICS_ENABLED,
            HSTS_ENABLED,
        ] {
            let error = load(&[(name, "hunter2")]).err().map(|e| e.to_string());
            assert!(
                error.is_some_and(|text| text.contains(name) && !text.contains("hunter2")),
                "{name}"
            );
        }
        for name in [DATABASE_PATH, STATIC_DIR, LOG_DIR] {
            assert!(load(&[(name, "")]).is_err(), "{name}");
        }
    }

    #[test]
    fn dotenv_may_be_missing_but_not_malformed() -> Result<(), Box<dyn std::error::Error>> {
        let directory = env::temp_dir().join(format!("gym-dotenv-{}", std::process::id()));
        fs::create_dir_all(&directory)?;
        let file = directory.join(DOTENV_FILE);

        let missing = read_dotenv(&file);
        fs::write(&file, "GYM_LOG_LEVEL=debug\n")?;
        let valid = read_dotenv(&file);
        fs::write(&file, "GYM_SECRET='hunter2\n")?;
        let malformed = read_dotenv(&file);
        fs::remove_dir_all(&directory)?;

        assert_eq!(missing, Ok(HashMap::new()));
        assert_eq!(valid?.get(LOG_LEVEL), Some(&"debug".into()));
        assert_eq!(malformed, Err(ConfigError::UnreadableDotenv));
        Ok(())
    }
}
