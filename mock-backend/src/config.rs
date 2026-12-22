use std::env;
use std::fmt;
use std::str::FromStr;

pub const DEFAULT_PORT: u16 = 9000;
pub const DEFAULT_TOKEN_DELAY_MS: u64 = 50;
pub const DEFAULT_TOKEN_COUNT: usize = 5;
/// Zero disables calibrated simulation mode, preserving the original mock.
pub const DEFAULT_SIM_PARALLEL: usize = 0;
/// Per-stream decode rates calibrated from the one-machine stage 4b/5a probe
/// runs for active stream counts 1, 2, 3, and 4.
pub const DEFAULT_SIM_DECODE_TPS: &[f64] = &[76.6, 58.9, 39.48, 38.44];
pub const DEFAULT_SIM_PREFILL_TPS: f64 = 1500.0;
/// Zero means the shared KV pool is unbounded (usage is still tracked).
pub const DEFAULT_KV_POOL_TOKENS: u64 = 0;

/// Defaults for the mock backend. Individual requests can override the token
/// count and per-token delay with the JSON fields `token_count` (or the
/// OpenAI-style `max_tokens`) and `token_delay_ms`.
///
/// The `sim_*` and `kv_pool_tokens` fields are only used when `sim_parallel`
/// is greater than zero. Keeping the default at zero preserves the original
/// fixed-delay mock behavior for all existing callers.
#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub default_token_delay_ms: u64,
    pub default_token_count: usize,
    pub sim_parallel: usize,
    pub sim_decode_tps: Vec<f64>,
    pub sim_prefill_tps: f64,
    pub kv_pool_tokens: u64,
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
            sim_parallel: DEFAULT_SIM_PARALLEL,
            sim_decode_tps: DEFAULT_SIM_DECODE_TPS.to_vec(),
            sim_prefill_tps: DEFAULT_SIM_PREFILL_TPS,
            kv_pool_tokens: DEFAULT_KV_POOL_TOKENS,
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
        let sim_parallel: usize = parse_number(&lookup, "SIM_PARALLEL", DEFAULT_SIM_PARALLEL)?;
        let sim_decode_tps = match lookup("SIM_DECODE_TPS") {
            Some(raw) => parse_decode_tps(&raw)?,
            None => DEFAULT_SIM_DECODE_TPS.to_vec(),
        };
        let sim_prefill_tps: f64 =
            parse_number(&lookup, "SIM_PREFILL_TPS", DEFAULT_SIM_PREFILL_TPS)?;
        if !sim_prefill_tps.is_finite() || sim_prefill_tps <= 0.0 {
            return Err(ConfigError(
                "SIM_PREFILL_TPS must be a positive finite number".into(),
            ));
        }
        let kv_pool_tokens: u64 = parse_number(&lookup, "KV_POOL_TOKENS", DEFAULT_KV_POOL_TOKENS)?;

        Ok(Self {
            port: parse_number(&lookup, "PORT", DEFAULT_PORT)?,
            default_token_delay_ms: parse_number(
                &lookup,
                "TOKEN_DELAY_MS",
                DEFAULT_TOKEN_DELAY_MS,
            )?,
            default_token_count: parse_number(&lookup, "TOKEN_COUNT", DEFAULT_TOKEN_COUNT)?,
            sim_parallel,
            sim_decode_tps,
            sim_prefill_tps,
            kv_pool_tokens,
        })
    }

    pub fn sim_enabled(&self) -> bool {
        self.sim_parallel > 0
    }
}

fn parse_decode_tps(raw: &str) -> Result<Vec<f64>, ConfigError> {
    let mut rates = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(ConfigError(format!(
                "invalid SIM_DECODE_TPS value {raw:?}: empty entry"
            )));
        }
        let rate = part.parse::<f64>().map_err(|error| {
            ConfigError(format!("invalid SIM_DECODE_TPS value {raw:?}: {error}"))
        })?;
        if !rate.is_finite() || rate <= 0.0 {
            return Err(ConfigError(format!(
                "invalid SIM_DECODE_TPS value {raw:?}: every rate must be positive and finite"
            )));
        }
        rates.push(rate);
    }
    if rates.is_empty() {
        return Err(ConfigError(format!(
            "invalid SIM_DECODE_TPS value {raw:?}: at least one rate is required"
        )));
    }
    Ok(rates)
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
        assert_eq!(defaults.sim_parallel, 0);
        assert!(!defaults.sim_enabled());
        assert_eq!(defaults.sim_decode_tps, DEFAULT_SIM_DECODE_TPS);
        assert_eq!(defaults.sim_prefill_tps, DEFAULT_SIM_PREFILL_TPS);
        assert_eq!(defaults.kv_pool_tokens, 0);

        let custom = config_from(&[
            ("PORT", "9001"),
            ("TOKEN_DELAY_MS", "125"),
            ("TOKEN_COUNT", "7"),
            ("SIM_PARALLEL", "4"),
            ("SIM_DECODE_TPS", "100, 50.5, 25"),
            ("SIM_PREFILL_TPS", "2000"),
            ("KV_POOL_TOKENS", "8192"),
        ])
        .expect("overrides should be valid");
        assert_eq!(custom.port, 9001);
        assert_eq!(custom.default_token_delay_ms, 125);
        assert_eq!(custom.default_token_count, 7);
        assert_eq!(custom.sim_parallel, 4);
        assert!(custom.sim_enabled());
        assert_eq!(custom.sim_decode_tps, vec![100.0, 50.5, 25.0]);
        assert_eq!(custom.sim_prefill_tps, 2000.0);
        assert_eq!(custom.kv_pool_tokens, 8192);
    }

    #[test]
    fn rejects_invalid_numbers() {
        assert!(config_from(&[("PORT", "not-a-port")]).is_err());
        assert!(config_from(&[("TOKEN_DELAY_MS", "-1")]).is_err());
        assert!(config_from(&[("TOKEN_COUNT", "many")]).is_err());
        assert!(config_from(&[("SIM_PARALLEL", "-1")]).is_err());
        assert!(config_from(&[("KV_POOL_TOKENS", "-1")]).is_err());
        assert!(config_from(&[("SIM_PREFILL_TPS", "0")]).is_err());
        assert!(config_from(&[("SIM_PREFILL_TPS", "nan")]).is_err());
    }

    #[test]
    fn rejects_invalid_decode_tps_lists() {
        assert!(config_from(&[("SIM_DECODE_TPS", "")]).is_err());
        assert!(config_from(&[("SIM_DECODE_TPS", "10,,20")]).is_err());
        assert!(config_from(&[("SIM_DECODE_TPS", "10,0")]).is_err());
        assert!(config_from(&[("SIM_DECODE_TPS", "10,-5")]).is_err());
        assert!(config_from(&[("SIM_DECODE_TPS", "ten")]).is_err());
    }
}
