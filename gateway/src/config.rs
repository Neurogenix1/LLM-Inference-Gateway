use std::env;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

/// Upper bound for configured slot, queue, and token counts. Keeps counts well
/// within `usize`/`u64` accounting and rejects absurd values such as
/// `usize::MAX` at startup.
const MAX_CAPACITY: usize = usize::MAX >> 3;

pub const DEFAULT_MAX_CONCURRENT: usize = 4;
pub const DEFAULT_MAX_QUEUE: usize = 16;
pub const DEFAULT_BACKEND_URL: &str = "http://127.0.0.1:9000";
pub const DEFAULT_PORT: u16 = 8080;
pub const DEFAULT_HEADER_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_IDLE_TIMEOUT_MS: u64 = 15_000;
pub const DEFAULT_QUEUE_WAIT_TIMEOUT_MS: u64 = 10_000;
pub const DEFAULT_SCHEDULER_AGING_MS: u64 = 2_000;
pub const DEFAULT_TOKEN_BUDGET: u32 = 0;
/// Default for `DEFAULT_MAX_OUTPUT_TOKENS`: output cap used when a request
/// omits `max_tokens`.
pub const DEFAULT_OUTPUT_TOKENS: usize = 256;
/// Default for `MAX_OUTPUT_TOKENS`: hard cap applied to every output cap.
pub const DEFAULT_MAX_OUTPUT_TOKENS: usize = 1024;
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;
pub const DEFAULT_PER_MESSAGE_OVERHEAD: usize = 4;

#[derive(Debug, Clone)]
pub struct Config {
    pub max_concurrent: usize,
    pub max_queue: usize,
    pub backend_url: String,
    pub port: u16,
    pub header_timeout: Duration,
    pub idle_timeout: Duration,
    pub queue_wait_timeout: Duration,
    /// How long a queued request may be skipped before it becomes an aging
    /// barrier. Zero means strict FIFO.
    pub scheduler_aging: Duration,
    pub token_budget: u32,
    pub default_max_output_tokens: usize,
    pub max_output_tokens: usize,
    pub max_body_bytes: usize,
    pub tokenizer_path: Option<String>,
    pub per_message_overhead: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| env::var(name).ok())
    }

    /// Reads configuration through a lookup function so tests can exercise
    /// parsing without mutating process-wide environment variables.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let max_concurrent = parse_number(&lookup, "MAX_CONCURRENT", DEFAULT_MAX_CONCURRENT)?;
        if max_concurrent == 0 {
            return Err(ConfigError(
                "MAX_CONCURRENT must be at least 1; otherwise no request could ever run".into(),
            ));
        }
        if max_concurrent > MAX_CAPACITY {
            return Err(ConfigError(format!(
                "MAX_CONCURRENT must be at most {MAX_CAPACITY}"
            )));
        }

        let max_queue = parse_number(&lookup, "MAX_QUEUE", DEFAULT_MAX_QUEUE)?;
        if max_queue > MAX_CAPACITY {
            return Err(ConfigError(format!(
                "MAX_QUEUE must be at most {MAX_CAPACITY}"
            )));
        }

        let raw_backend_url =
            lookup("BACKEND_URL").unwrap_or_else(|| DEFAULT_BACKEND_URL.to_string());
        let backend_url = raw_backend_url.trim().trim_end_matches('/').to_string();
        validate_backend_url(&backend_url)?;

        let port = parse_number(&lookup, "PORT", DEFAULT_PORT)?;

        let header_timeout =
            parse_timeout(&lookup, "HEADER_TIMEOUT_MS", DEFAULT_HEADER_TIMEOUT_MS)?;
        let idle_timeout = parse_timeout(&lookup, "IDLE_TIMEOUT_MS", DEFAULT_IDLE_TIMEOUT_MS)?;
        let queue_wait_timeout = parse_timeout(
            &lookup,
            "QUEUE_WAIT_TIMEOUT_MS",
            DEFAULT_QUEUE_WAIT_TIMEOUT_MS,
        )?;
        // Zero is valid and means strict FIFO, so this uses parse_number
        // rather than parse_timeout.
        let scheduler_aging_ms: u64 =
            parse_number(&lookup, "SCHEDULER_AGING_MS", DEFAULT_SCHEDULER_AGING_MS)?;
        let scheduler_aging = Duration::from_millis(scheduler_aging_ms);

        // TOKEN_BUDGET=0 disables token limiting (slot-only mode). Non-zero
        // budgets must fit in u32 because reservations are u32 values compared
        // against the budget by the scheduler.
        let raw_token_budget =
            parse_number(&lookup, "TOKEN_BUDGET", u64::from(DEFAULT_TOKEN_BUDGET))?;
        let max_token_budget = u64::from(u32::MAX).min(MAX_CAPACITY as u64);
        if raw_token_budget > max_token_budget {
            return Err(ConfigError(format!(
                "TOKEN_BUDGET must be at most {max_token_budget}"
            )));
        }
        let token_budget = raw_token_budget as u32;

        let default_max_output_tokens: usize =
            parse_number(&lookup, "DEFAULT_MAX_OUTPUT_TOKENS", DEFAULT_OUTPUT_TOKENS)?;
        if default_max_output_tokens == 0 {
            return Err(ConfigError(
                "DEFAULT_MAX_OUTPUT_TOKENS must be at least 1".into(),
            ));
        }

        let max_output_tokens: usize =
            parse_number(&lookup, "MAX_OUTPUT_TOKENS", DEFAULT_MAX_OUTPUT_TOKENS)?;
        if max_output_tokens == 0 {
            return Err(ConfigError("MAX_OUTPUT_TOKENS must be at least 1".into()));
        }

        let max_body_bytes: usize =
            parse_number(&lookup, "MAX_BODY_BYTES", DEFAULT_MAX_BODY_BYTES)?;
        if max_body_bytes == 0 {
            return Err(ConfigError("MAX_BODY_BYTES must be at least 1".into()));
        }

        let per_message_overhead: usize = parse_number(
            &lookup,
            "PER_MESSAGE_OVERHEAD",
            DEFAULT_PER_MESSAGE_OVERHEAD,
        )?;

        let tokenizer_path = lookup("TOKENIZER_PATH")
            .map(|raw| raw.trim().to_string())
            .filter(|path| !path.is_empty());

        Ok(Self {
            max_concurrent,
            max_queue,
            backend_url,
            port,
            header_timeout,
            idle_timeout,
            queue_wait_timeout,
            scheduler_aging,
            token_budget,
            default_max_output_tokens,
            max_output_tokens,
            max_body_bytes,
            tokenizer_path,
            per_message_overhead,
        })
    }

    pub fn chat_completions_url(&self) -> String {
        format!("{}/v1/chat/completions", self.backend_url)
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

fn parse_timeout<F>(lookup: &F, name: &str, default_ms: u64) -> Result<Duration, ConfigError>
where
    F: Fn(&str) -> Option<String>,
{
    let millis = parse_number(lookup, name, default_ms)?;
    if millis == 0 {
        return Err(ConfigError(format!(
            "{name} must be at least 1 ms; a zero timeout would abort every request"
        )));
    }
    Ok(Duration::from_millis(millis))
}

fn validate_backend_url(url: &str) -> Result<(), ConfigError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|error| ConfigError(format!("invalid BACKEND_URL {url:?}: {error}")))?;

    // reqwest is built without TLS in this stage, so reject HTTPS at startup
    // rather than accepting the config and failing every request with a 502.
    if parsed.scheme() != "http" {
        return Err(ConfigError(format!(
            "BACKEND_URL must use http:// (TLS is not enabled), got scheme {:?}",
            parsed.scheme()
        )));
    }
    if parsed.host_str().is_none() {
        return Err(ConfigError(format!(
            "BACKEND_URL must include a host: {url:?}"
        )));
    }

    Ok(())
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
    fn uses_defaults_when_env_is_empty() {
        let config = config_from(&[]).expect("defaults should be valid");
        assert_eq!(config.max_concurrent, DEFAULT_MAX_CONCURRENT);
        assert_eq!(config.max_queue, DEFAULT_MAX_QUEUE);
        assert_eq!(config.backend_url, DEFAULT_BACKEND_URL);
        assert_eq!(config.port, DEFAULT_PORT);
        assert_eq!(
            config.header_timeout,
            Duration::from_millis(DEFAULT_HEADER_TIMEOUT_MS)
        );
        assert_eq!(
            config.idle_timeout,
            Duration::from_millis(DEFAULT_IDLE_TIMEOUT_MS)
        );
        assert_eq!(
            config.queue_wait_timeout,
            Duration::from_millis(DEFAULT_QUEUE_WAIT_TIMEOUT_MS)
        );
        assert_eq!(
            config.scheduler_aging,
            Duration::from_millis(DEFAULT_SCHEDULER_AGING_MS)
        );
        assert_eq!(config.token_budget, DEFAULT_TOKEN_BUDGET);
        assert_eq!(config.default_max_output_tokens, DEFAULT_OUTPUT_TOKENS);
        assert_eq!(config.max_output_tokens, DEFAULT_MAX_OUTPUT_TOKENS);
        assert_eq!(config.max_body_bytes, DEFAULT_MAX_BODY_BYTES);
        assert_eq!(config.tokenizer_path, None);
        assert_eq!(config.per_message_overhead, DEFAULT_PER_MESSAGE_OVERHEAD);
    }

    #[test]
    fn reads_overrides_and_trims_trailing_slash() {
        let config = config_from(&[
            ("MAX_CONCURRENT", "2"),
            ("MAX_QUEUE", "0"),
            ("BACKEND_URL", " http://127.0.0.1:9001/ "),
            ("PORT", "7000"),
            ("HEADER_TIMEOUT_MS", "250"),
            ("IDLE_TIMEOUT_MS", "125"),
            ("QUEUE_WAIT_TIMEOUT_MS", "75"),
            ("SCHEDULER_AGING_MS", "0"),
            ("TOKEN_BUDGET", "1000"),
            ("DEFAULT_MAX_OUTPUT_TOKENS", "128"),
            ("MAX_OUTPUT_TOKENS", "512"),
            ("MAX_BODY_BYTES", "2048"),
            ("TOKENIZER_PATH", "  C:\\models\\tokenizer.json  "),
            ("PER_MESSAGE_OVERHEAD", "0"),
        ])
        .expect("overrides should be valid");

        assert_eq!(config.max_concurrent, 2);
        assert_eq!(config.max_queue, 0);
        assert_eq!(config.backend_url, "http://127.0.0.1:9001");
        assert_eq!(
            config.chat_completions_url(),
            "http://127.0.0.1:9001/v1/chat/completions"
        );
        assert_eq!(config.port, 7000);
        assert_eq!(config.header_timeout, Duration::from_millis(250));
        assert_eq!(config.idle_timeout, Duration::from_millis(125));
        assert_eq!(config.queue_wait_timeout, Duration::from_millis(75));
        assert_eq!(config.scheduler_aging, Duration::ZERO);
        assert_eq!(config.token_budget, 1000);
        assert_eq!(config.default_max_output_tokens, 128);
        assert_eq!(config.max_output_tokens, 512);
        assert_eq!(config.max_body_bytes, 2048);
        assert_eq!(
            config.tokenizer_path.as_deref(),
            Some("C:\\models\\tokenizer.json")
        );
        assert_eq!(config.per_message_overhead, 0);
    }

    #[test]
    fn allows_zero_token_budget_and_default_above_cap() {
        let config = config_from(&[
            ("TOKEN_BUDGET", "0"),
            ("DEFAULT_MAX_OUTPUT_TOKENS", "2048"),
            ("MAX_OUTPUT_TOKENS", "1024"),
            ("TOKENIZER_PATH", "   "),
        ])
        .expect("zero budget and default above cap are allowed");
        assert_eq!(config.token_budget, 0);
        assert_eq!(config.default_max_output_tokens, 2048);
        assert_eq!(config.max_output_tokens, 1024);
        assert_eq!(config.tokenizer_path, None);
    }

    #[test]
    fn rejects_zero_concurrency_and_bad_values() {
        assert!(config_from(&[("MAX_CONCURRENT", "0")]).is_err());
        assert!(config_from(&[("MAX_CONCURRENT", "many")]).is_err());
        assert!(config_from(&[("MAX_QUEUE", &usize::MAX.to_string())]).is_err());
        assert!(config_from(&[("PORT", "70000")]).is_err());
        assert!(config_from(&[("BACKEND_URL", "not a url")]).is_err());
        assert!(config_from(&[("BACKEND_URL", "ftp://example.test")]).is_err());
        assert!(config_from(&[("BACKEND_URL", "https://example.test")]).is_err());
        assert!(config_from(&[("HEADER_TIMEOUT_MS", "0")]).is_err());
        assert!(config_from(&[("HEADER_TIMEOUT_MS", "soon")]).is_err());
        assert!(config_from(&[("HEADER_TIMEOUT_MS", "-1")]).is_err());
        assert!(config_from(&[("IDLE_TIMEOUT_MS", "0")]).is_err());
        assert!(config_from(&[("IDLE_TIMEOUT_MS", "never")]).is_err());
        assert!(config_from(&[("QUEUE_WAIT_TIMEOUT_MS", "0")]).is_err());
        assert!(config_from(&[("QUEUE_WAIT_TIMEOUT_MS", "never")]).is_err());
        assert!(config_from(&[("SCHEDULER_AGING_MS", "never")]).is_err());
        assert!(config_from(&[("SCHEDULER_AGING_MS", "-1")]).is_err());
        assert!(config_from(&[("TOKEN_BUDGET", "many")]).is_err());
        assert!(config_from(&[("TOKEN_BUDGET", "-1")]).is_err());
        assert!(config_from(&[("TOKEN_BUDGET", "4294967296")]).is_err());
        assert!(config_from(&[("DEFAULT_MAX_OUTPUT_TOKENS", "0")]).is_err());
        assert!(config_from(&[("DEFAULT_MAX_OUTPUT_TOKENS", "many")]).is_err());
        assert!(config_from(&[("MAX_OUTPUT_TOKENS", "0")]).is_err());
        assert!(config_from(&[("MAX_OUTPUT_TOKENS", "many")]).is_err());
        assert!(config_from(&[("MAX_BODY_BYTES", "0")]).is_err());
        assert!(config_from(&[("MAX_BODY_BYTES", "many")]).is_err());
        assert!(config_from(&[("PER_MESSAGE_OVERHEAD", "many")]).is_err());
        assert!(config_from(&[("PER_MESSAGE_OVERHEAD", "-1")]).is_err());
    }
}
