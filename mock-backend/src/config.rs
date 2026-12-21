use std::env;
use std::fmt;
use std::str::FromStr;

pub const DEFAULT_PORT: u16 = 9000;
pub const DEFAULT_TOKEN_DELAY_MS: u64 = 50;
pub const DEFAULT_TOKEN_COUNT: usize = 5;

/// Defaults for the mock backend. Individual requests can override the token
/// count and per-token delay with the JSON fields `token_count` (or the
/// OpenAI-style `max_tokens`) and `token_delay_ms`.
#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub default_token_delay_ms: u64,
    pub default_token_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            default_token_delay_ms: DEFAULT_TOKEN_DELAY_MS,
            default_token_count: DEFAULT_TOKEN_COUNT,
        }
    }
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| env::var(name).ok())
    }

    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        Ok(Self {
            port: parse_number(&lookup, "PORT", DEFAULT_PORT)?,
            default_token_delay_ms: parse_number(
                &lookup,
                "TOKEN_DELAY_MS",
                DEFAULT_TOKEN_DELAY_MS,
            )?,
            default_token_count: parse_number(&lookup, "TOKEN_COUNT", DEFAULT_TOKEN_COUNT)?,
        })
    }
}

fn parse_number<F, T>(lookup: &F, name: &str, default: T) -> Result<T, ConfigError>
where
    F: Fn(&str) -> Option<String>,
    T: FromStr,
    T::Err: fmt::Display,
{
    match lookup(name) {
        Some(raw) => raw
            .trim()
            .parse::<T>()
            .map_err(|error| ConfigError(format!("invalid {name} value {raw:?}: {error}"))),
        None => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config_from(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let values: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        Config::from_lookup(|name| values.get(name).cloned())
    }

    #[test]
    fn uses_defaults_and_reads_overrides() {
        let defaults = config_from(&[]).expect("defaults should be valid");
        assert_eq!(defaults.port, DEFAULT_PORT);
        assert_eq!(defaults.default_token_delay_ms, DEFAULT_TOKEN_DELAY_MS);
        assert_eq!(defaults.default_token_count, DEFAULT_TOKEN_COUNT);

        let custom = config_from(&[
            ("PORT", "9001"),
            ("TOKEN_DELAY_MS", "125"),
            ("TOKEN_COUNT", "7"),
        ])
        .expect("overrides should be valid");
        assert_eq!(custom.port, 9001);
        assert_eq!(custom.default_token_delay_ms, 125);
        assert_eq!(custom.default_token_count, 7);
    }

    #[test]
    fn rejects_invalid_numbers() {
        assert!(config_from(&[("PORT", "not-a-port")]).is_err());
        assert!(config_from(&[("TOKEN_DELAY_MS", "-1")]).is_err());
        assert!(config_from(&[("TOKEN_COUNT", "many")]).is_err());
    }
}
