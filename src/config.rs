//! Typed settings, read once at startup and validated before anything else
//! runs.

use {
    crate::error::ConfigError,
    std::{
        collections::HashMap,
        env,
        ffi::OsString,
        fs::File,
        io::{self, Read},
        net::{Ipv4Addr, SocketAddr},
        path::PathBuf,
        time::Duration,
    },
    tracing::Level,
};

/// How long a request may take. Fixed, but here because limits in several
/// layers must fit within it.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

const ENVIRONMENT: &str = "GYM_ENV";
const BIND_ADDR: &str = "GYM_BIND_ADDR";
const DATABASE_PATH: &str = "GYM_DATABASE_PATH";
const LOG_LEVEL: &str = "GYM_LOG_LEVEL";

const DEFAULT_DATABASE_PATH: &str = "data/gym.db";
const DATABASE_PATH_EXPECTED: &str = "the path of the SQLite database file";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Environment {
    Development,
    Production,
}

/// Validated settings. Other crates can only get one from [`Config::load`] or
/// [`Config::from_lookup`].
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
    pub environment: Environment,
    pub bind_addr: SocketAddr,
    pub database_path: PathBuf,
    pub log_level: Level,
}

impl Config {
    /// Reads the process environment and, in development only, `.env` in the
    /// working directory.
    pub fn load() -> Result<Self, ConfigError> {
        Self::resolve(|name| env::var_os(name), || File::open(".env"))
    }

    /// Builds the settings from any source of values. Unset means the default.
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, ConfigError> {
        let environment = environment(&lookup)?;
        let bind_addr = setting(
            &lookup,
            BIND_ADDR,
            "an IP address and port, such as 127.0.0.1:3000",
            |value| value.parse().ok(),
        )?
        .unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, 3000)));
        // Otherwise a forgotten GYM_ENV would put a development server on the
        // network. `to_canonical` turns ::ffff:127.0.0.1 into 127.0.0.1.
        if environment == Environment::Development
            && !bind_addr.ip().to_canonical().is_loopback()
        {
            return Err(ConfigError::Invalid {
                setting: BIND_ADDR,
                expected: "a loopback address in development, such as \
                           127.0.0.1:3000; to use another, set \
                           GYM_ENV=production in the real environment",
            });
        }
        let log_level = setting(
            &lookup,
            LOG_LEVEL,
            "error, warn, info, debug or trace",
            parse_level,
        )?
        .unwrap_or(Level::INFO);

        let database_path =
            setting(&lookup, DATABASE_PATH, DATABASE_PATH_EXPECTED, |value| {
                Some(PathBuf::from(value))
            })?;
        let database_path = match (database_path, environment) {
            (Some(path), _) => path,
            (None, Environment::Development) => {
                PathBuf::from(DEFAULT_DATABASE_PATH)
            }
            (None, Environment::Production) => {
                return Err(ConfigError::RequiredInProduction {
                    setting: DATABASE_PATH,
                    expected: DATABASE_PATH_EXPECTED,
                });
            }
        };

        Ok(Self {
            environment,
            bind_addr,
            database_path,
            log_level,
        })
    }

    /// Applies the `.env` rule. Only the real environment can select
    /// production, and then the file is not even opened. Real variables win
    /// over the file.
    fn resolve<R: Read>(
        real: impl Fn(&str) -> Option<OsString>,
        open_env_file: impl FnOnce() -> io::Result<R>,
    ) -> Result<Self, ConfigError> {
        if environment(&real)? == Environment::Production {
            return Self::from_lookup(real);
        }

        let file = match open_env_file() {
            Ok(reader) => parse_env_file(reader)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                HashMap::new()
            }
            Err(error) => return Err(ConfigError::EnvFileRead(error)),
        };
        let from_file = |name: &str| file.get(name).map(OsString::from);

        // Ignoring this silently would leave someone believing they run in
        // production.
        if environment(&from_file)? == Environment::Production {
            return Err(ConfigError::Invalid {
                setting: ENVIRONMENT,
                expected: "development in a .env file; set production in the \
                           real environment",
            });
        }
        Self::from_lookup(|name| real(name).or_else(|| from_file(name)))
    }
}

/// Reads one setting. Unset is `None`; blank, not Unicode or refused by `parse`
/// is an error.
fn setting<T>(
    lookup: &impl Fn(&str) -> Option<OsString>,
    setting: &'static str,
    expected: &'static str,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<Option<T>, ConfigError> {
    let Some(value) = lookup(setting) else {
        return Ok(None);
    };
    value
        .to_str()
        .filter(|value| !value.trim().is_empty())
        .and_then(parse)
        .map(Some)
        .ok_or(ConfigError::Invalid { setting, expected })
}

fn environment(
    lookup: &impl Fn(&str) -> Option<OsString>,
) -> Result<Environment, ConfigError> {
    let value =
        setting(lookup, ENVIRONMENT, "development or production", |value| {
            match value {
                "development" => Some(Environment::Development),
                "production" => Some(Environment::Production),
                _ => None,
            }
        })?;
    Ok(value.unwrap_or(Environment::Development))
}

/// `Level` has its own parser, but that one also accepts numbers.
fn parse_level(value: &str) -> Option<Level> {
    match value {
        "error" => Some(Level::ERROR),
        "warn" => Some(Level::WARN),
        "info" => Some(Level::INFO),
        "debug" => Some(Level::DEBUG),
        "trace" => Some(Level::TRACE),
        _ => None,
    }
}

/// Returns the values instead of setting them, so the process environment never
/// changes.
fn parse_env_file(
    reader: impl Read,
) -> Result<HashMap<String, String>, ConfigError> {
    dotenvy::from_read_iter(reader)
        .collect::<Result<_, _>>()
        .map_err(|error| match error {
            dotenvy::Error::Io(error) => ConfigError::EnvFileRead(error),
            _ => ConfigError::EnvFileSyntax,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), ConfigError>;

    fn lookup<'a>(
        values: &'a [(&str, &str)],
    ) -> impl Fn(&str) -> Option<OsString> + 'a {
        |name| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    fn with_env_file(
        real: &[(&str, &str)],
        file: &str,
    ) -> Result<Config, ConfigError> {
        Config::resolve(lookup(real), || Ok(file.as_bytes()))
    }

    fn assert_invalid(result: Result<Config, ConfigError>, name: &str) {
        assert!(
            matches!(&result, Err(ConfigError::Invalid { setting, .. }) if *setting == name),
            "expected {name} to be invalid, got {result:?}"
        );
    }

    #[test]
    fn unset_settings_use_the_defaults() -> TestResult {
        let expected = Config {
            environment: Environment::Development,
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 3000)),
            database_path: PathBuf::from("data/gym.db"),
            log_level: Level::INFO,
        };
        assert_eq!(Config::from_lookup(lookup(&[]))?, expected);
        Ok(())
    }

    #[test]
    fn set_values_replace_the_defaults() -> TestResult {
        let config = Config::from_lookup(lookup(&[
            (ENVIRONMENT, "production"),
            (BIND_ADDR, "[::1]:8080"),
            (DATABASE_PATH, "/srv/gym/live.db"),
            (LOG_LEVEL, "warn"),
        ]))?;
        let expected = Config {
            environment: Environment::Production,
            bind_addr: SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 8080)),
            database_path: PathBuf::from("/srv/gym/live.db"),
            log_level: Level::WARN,
        };
        assert_eq!(config, expected);
        Ok(())
    }

    #[test]
    fn every_log_level_is_accepted_by_name() -> TestResult {
        for (name, level) in [
            ("error", Level::ERROR),
            ("warn", Level::WARN),
            ("info", Level::INFO),
            ("debug", Level::DEBUG),
            ("trace", Level::TRACE),
        ] {
            let config = Config::from_lookup(lookup(&[(LOG_LEVEL, name)]))?;
            assert_eq!(config.log_level, level);
        }
        Ok(())
    }

    #[test]
    fn empty_and_blank_values_are_refused() {
        for name in [ENVIRONMENT, BIND_ADDR, DATABASE_PATH, LOG_LEVEL] {
            for value in ["", "  "] {
                assert_invalid(
                    Config::from_lookup(lookup(&[(name, value)])),
                    name,
                );
            }
        }
    }

    #[test]
    fn invalid_values_are_refused() {
        for (name, value) in [
            (ENVIRONMENT, "Production"),
            (ENVIRONMENT, "staging"),
            (BIND_ADDR, "127.0.0.1"),
            (BIND_ADDR, "localhost:3000"),
            (BIND_ADDR, "127.0.0.1:65536"),
            (LOG_LEVEL, "verbose"),
            (LOG_LEVEL, "3"),
        ] {
            assert_invalid(Config::from_lookup(lookup(&[(name, value)])), name);
        }
    }

    #[test]
    fn development_accepts_only_a_loopback_address() -> TestResult {
        for address in [
            "127.0.0.1:3000",
            "127.8.9.10:80",
            "[::1]:3000",
            "[::ffff:127.0.0.1]:3000",
        ] {
            let config = Config::from_lookup(lookup(&[(BIND_ADDR, address)]))?;
            assert_eq!(config.bind_addr.to_string(), address);
        }
        for address in [
            "0.0.0.0:3000",
            "192.168.1.5:3000",
            "[::]:3000",
            "[2001:db8::1]:3000",
            "[::ffff:0.0.0.0]:3000",
            "[::ffff:192.168.1.5]:3000",
        ] {
            let development = [(BIND_ADDR, address)];
            let result = Config::from_lookup(lookup(&development));
            assert!(matches!(&result, Err(error)
                if error.to_string().contains("set GYM_ENV=production")));
            assert_invalid(result, BIND_ADDR);
            assert_invalid(
                with_env_file(&[], &format!("GYM_BIND_ADDR={address}")),
                BIND_ADDR,
            );

            let production = [
                (BIND_ADDR, address),
                (ENVIRONMENT, "production"),
                (DATABASE_PATH, "live.db"),
            ];
            let config = Config::from_lookup(lookup(&production))?;
            assert_eq!(config.bind_addr.to_string(), address);
        }
        Ok(())
    }

    #[test]
    fn an_error_names_the_setting_and_the_expectation_but_not_the_value() {
        let result =
            Config::from_lookup(lookup(&[(BIND_ADDR, "marker-value")]));
        let message = result.map_err(|error| format!("{error} {error:?}"));
        assert!(matches!(&message, Err(text) if text.contains(BIND_ADDR)
            && text.contains("an IP address and port")
            && !text.contains("marker-value")));
    }

    #[test]
    fn production_requires_an_explicit_database_path() -> TestResult {
        let result =
            Config::from_lookup(lookup(&[(ENVIRONMENT, "production")]));
        assert!(matches!(
            result,
            Err(ConfigError::RequiredInProduction { setting, .. }) if setting == DATABASE_PATH
        ));

        let explicit =
            [(ENVIRONMENT, "production"), (DATABASE_PATH, "live.db")];
        let config = Config::from_lookup(lookup(&explicit))?;
        assert_eq!(config.database_path, PathBuf::from("live.db"));
        Ok(())
    }

    #[test]
    fn development_reads_the_env_file_and_real_variables_win() -> TestResult {
        let config = with_env_file(
            &[(LOG_LEVEL, "error")],
            "GYM_LOG_LEVEL=debug\nGYM_DATABASE_PATH=local.db\n",
        )?;
        assert_eq!(config.log_level, Level::ERROR);
        assert_eq!(config.database_path, PathBuf::from("local.db"));
        Ok(())
    }

    #[test]
    fn a_missing_env_file_is_fine_but_an_unreadable_one_is_not() -> TestResult {
        let open = |kind: io::ErrorKind| {
            Config::resolve(lookup(&[]), || {
                Err::<io::Empty, _>(io::Error::from(kind))
            })
        };
        assert_eq!(
            open(io::ErrorKind::NotFound)?,
            Config::from_lookup(lookup(&[]))?
        );
        assert!(matches!(
            open(io::ErrorKind::PermissionDenied),
            Err(ConfigError::EnvFileRead(_))
        ));
        Ok(())
    }

    #[test]
    fn production_never_opens_the_env_file() -> TestResult {
        let mut opened = false;
        let real = [(ENVIRONMENT, "production"), (DATABASE_PATH, "live.db")];
        let config = Config::resolve(lookup(&real), || {
            opened = true;
            Ok("GYM_LOG_LEVEL=trace".as_bytes())
        })?;
        assert!(!opened);
        assert_eq!(config.log_level, Level::INFO);
        Ok(())
    }

    #[test]
    fn the_env_file_cannot_select_production() {
        let file = "GYM_ENV=production\nGYM_DATABASE_PATH=live.db\n";
        assert_invalid(with_env_file(&[], file), ENVIRONMENT);
        assert_invalid(
            with_env_file(&[(ENVIRONMENT, "development")], file),
            ENVIRONMENT,
        );
    }

    #[test]
    fn a_malformed_env_file_is_refused_without_quoting_it() {
        let result = with_env_file(&[], "marker secret without equals\n");
        assert!(matches!(result, Err(ConfigError::EnvFileSyntax)));
        let message = result.map_err(|error| format!("{error} {error:?}"));
        assert!(matches!(message, Err(text) if !text.contains("marker")));
    }

    #[test]
    fn the_example_env_file_matches_the_defaults() -> TestResult {
        let example = include_str!("../.env.example");
        let values = parse_env_file(example.as_bytes())?;
        for name in [ENVIRONMENT, BIND_ADDR, DATABASE_PATH, LOG_LEVEL] {
            assert!(values.contains_key(name), "{name} is missing");
        }
        assert_eq!(values.len(), 4);
        assert_eq!(
            with_env_file(&[], example)?,
            Config::from_lookup(lookup(&[]))?
        );
        Ok(())
    }
}
