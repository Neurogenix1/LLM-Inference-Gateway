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
/// Default per-request backend context cap; zero disables the cap.
pub const DEFAULT_BACKEND_CONTEXT_TOKENS: usize = 0;
/// Default total deadline for non-streaming requests (headers plus body).
pub const DEFAULT_NONSTREAM_TIMEOUT_MS: u64 = 180_000;
/// Default for `DEFAULT_MAX_OUTPUT_TOKENS`: output cap used when a request
/// omits `max_tokens`.
///
/// WHY 1024: reasoning models spend output tokens on internal reasoning before
/// producing visible content; small caps (for example 256) can yield empty
/// content.
pub const DEFAULT_OUTPUT_TOKENS: usize = 1024;
/// Default for `MAX_OUTPUT_TOKENS`: hard cap applied to every output cap.
/// Kept above the default output cap so reasoning models have room to answer.
pub const DEFAULT_MAX_OUTPUT_TOKENS: usize = 2048;
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;
/// Default cap for a buffered non-streaming response body.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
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
    /// Per-request context cap checked against prompt plus output cap. Zero
    /// disables the cap.
    pub backend_context_tokens: usize,
    /// Optional backend parallel-slot count used to reject configurations
    /// where the gateway could queue more in-flight work than the backend can
    /// run in parallel.
    pub backend_parallel: Option<usize>,
    /// Allow `ApproxCounter` when token limits are active. Off by default
    /// because the estimate under-counts non-English text.
    pub allow_approx_tokenizer: bool,
    pub default_max_output_tokens: usize,
    pub max_output_tokens: usize,
    pub max_body_bytes: usize,
    /// Total deadline for buffered non-streaming responses: headers + body.
    pub nonstream_timeout: Duration,
    /// Maximum buffered non-streaming upstream response body size.
    pub max_response_bytes: usize,
    pub tokenizer_path: Option<String>,
    pub per_message_overhead: usize,
    /// Serve the optional embedded live dashboard at `GET /dashboard`.
    /// Off by default because the page can send requests through the gateway.
    pub dashboard: bool,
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

        let backend_context_tokens: usize = parse_number(
            &lookup,
            "BACKEND_CONTEXT_TOKENS",
            DEFAULT_BACKEND_CONTEXT_TOKENS,
        )?;
        if backend_context_tokens > 0
            && token_budget > 0
            && backend_context_tokens > token_budget as usize
        {
            return Err(ConfigError(format!(
                "BACKEND_CONTEXT_TOKENS ({backend_context_tokens}) must not exceed TOKEN_BUDGET ({token_budget}); a context cap above the token budget can never bind"
            )));
        }

        let backend_parallel = match lookup("BACKEND_PARALLEL") {
            None => None,
            Some(raw) => {
                let parallel = raw.trim().parse::<usize>().map_err(|error| {
                    ConfigError(format!("invalid BACKEND_PARALLEL value {raw:?}: {error}"))
                })?;
                if parallel == 0 {
                    return Err(ConfigError("BACKEND_PARALLEL must be at least 1".into()));
                }
                if parallel > MAX_CAPACITY {
                    return Err(ConfigError(format!(
                        "BACKEND_PARALLEL must be at most {MAX_CAPACITY}"
                    )));
                }
                if max_concurrent > parallel {
                    return Err(ConfigError(format!(
                        "MAX_CONCURRENT ({max_concurrent}) must not exceed BACKEND_PARALLEL ({parallel}); otherwise the backend queues internally and header timeouts measure backend queueing"
                    )));
                }
                Some(parallel)
            }
        };

        let allow_approx_tokenizer =
            lookup("ALLOW_APPROX_TOKENIZER").is_some_and(|value| value.trim() == "1");
        // Opt-in only for the exact value "1", matching the tokenizer opt-in
        // convention. The dashboard is off by default because it can submit
        // requests through the gateway.
        let dashboard = lookup("DASHBOARD").is_some_and(|value| value.trim() == "1");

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

        let nonstream_timeout = parse_timeout(
            &lookup,
            "NONSTREAM_TIMEOUT_MS",
            DEFAULT_NONSTREAM_TIMEOUT_MS,
        )?;
        let max_response_bytes: usize =
            parse_number(&lookup, "MAX_RESPONSE_BYTES", DEFAULT_MAX_RESPONSE_BYTES)?;
        if max_response_bytes == 0 {
            return Err(ConfigError("MAX_RESPONSE_BYTES must be at least 1".into()));
        }

        let config = Self {
            max_concurrent,
            max_queue,
            backend_url,
            port,
            header_timeout,
            idle_timeout,
            queue_wait_timeout,
            scheduler_aging,
            token_budget,
            backend_context_tokens,
            backend_parallel,
            allow_approx_tokenizer,
            default_max_output_tokens,
            max_output_tokens,
            max_body_bytes,
            nonstream_timeout,
            max_response_bytes,
            tokenizer_path,
            per_message_overhead,
            dashboard,
        };
        config.validate_tokenizer_policy()?;
        Ok(config)
    }

    pub fn chat_completions_url(&self) -> String {
        format!("{}/v1/chat/completions", self.backend_url)
    }

    /// Returns a clear startup error when token limits are active without an
    /// exact tokenizer and the approximate counter was not explicitly allowed.
    ///
    /// WHY: ApproxCounter (characters / 4) under-counts non-English text
    /// (Persian by more than half) and code, so using it for admission limits
    /// can admit requests that exceed the real backend context.
    pub(crate) fn validate_tokenizer_policy(&self) -> Result<(), ConfigError> {
        let limits_active = self.token_budget > 0 || self.backend_context_tokens > 0;
        if limits_active && self.tokenizer_path.is_none() && !self.allow_approx_tokenizer {
            return Err(ConfigError(
                "TOKENIZER_PATH is required when TOKEN_BUDGET > 0 or BACKEND_CONTEXT_TOKENS > 0; set TOKENIZER_PATH or ALLOW_APPROX_TOKENIZER=1 to opt into the approximate counter (which under-counts non-English text and code)".into(),
            ));
        }
        Ok(())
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
        assert_eq!(
            config.backend_context_tokens,
            DEFAULT_BACKEND_CONTEXT_TOKENS
        );
        assert_eq!(config.backend_parallel, None);
        assert!(!config.allow_approx_tokenizer);
        assert_eq!(config.default_max_output_tokens, DEFAULT_OUTPUT_TOKENS);
        assert_eq!(DEFAULT_OUTPUT_TOKENS, 1024);
        assert_eq!(config.max_output_tokens, DEFAULT_MAX_OUTPUT_TOKENS);
        assert_eq!(DEFAULT_MAX_OUTPUT_TOKENS, 2048);
        assert_eq!(config.max_body_bytes, DEFAULT_MAX_BODY_BYTES);
        assert_eq!(
            config.nonstream_timeout,
            Duration::from_millis(DEFAULT_NONSTREAM_TIMEOUT_MS)
        );
        assert_eq!(config.nonstream_timeout, Duration::from_secs(180));
        assert_eq!(config.max_response_bytes, DEFAULT_MAX_RESPONSE_BYTES);
        assert_eq!(config.max_response_bytes, 8 * 1024 * 1024);
        assert_eq!(config.tokenizer_path, None);
        assert_eq!(config.per_message_overhead, DEFAULT_PER_MESSAGE_OVERHEAD);
        assert!(!config.dashboard);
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
            ("BACKEND_CONTEXT_TOKENS", "900"),
            ("BACKEND_PARALLEL", "2"),
            ("ALLOW_APPROX_TOKENIZER", "1"),
            ("DEFAULT_MAX_OUTPUT_TOKENS", "128"),
            ("MAX_OUTPUT_TOKENS", "512"),
            ("MAX_BODY_BYTES", "2048"),
            ("NONSTREAM_TIMEOUT_MS", "1234"),
            ("MAX_RESPONSE_BYTES", "4096"),
            ("TOKENIZER_PATH", "  C:\\models\\tokenizer.json  "),
            ("PER_MESSAGE_OVERHEAD", "0"),
            ("DASHBOARD", "1"),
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
        assert_eq!(config.backend_context_tokens, 900);
        assert_eq!(config.backend_parallel, Some(2));
        assert!(config.allow_approx_tokenizer);
        assert_eq!(config.default_max_output_tokens, 128);
        assert_eq!(config.max_output_tokens, 512);
        assert_eq!(config.max_body_bytes, 2048);
        assert_eq!(config.nonstream_timeout, Duration::from_millis(1234));
        assert_eq!(config.max_response_bytes, 4096);
        assert_eq!(
            config.tokenizer_path.as_deref(),
            Some("C:\\models\\tokenizer.json")
        );
        assert_eq!(config.per_message_overhead, 0);
        assert!(config.dashboard);
    }

    #[test]
    fn dashboard_is_opt_in_only_for_exact_one() {
        for value in ["", "0", "true", "yes", "on"] {
            let config = config_from(&[("DASHBOARD", value)])
                .expect("non-enabling DASHBOARD values should still parse");
            assert!(!config.dashboard, "DASHBOARD={value:?} must stay disabled");
        }
        let enabled = config_from(&[("DASHBOARD", " 1 ")])
            .expect("trimmed exact 1 should enable the dashboard");
        assert!(enabled.dashboard);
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
        assert!(config_from(&[("BACKEND_CONTEXT_TOKENS", "many")]).is_err());
        assert!(config_from(&[("BACKEND_CONTEXT_TOKENS", "-1")]).is_err());
        assert!(config_from(&[("BACKEND_PARALLEL", "0")]).is_err());
        assert!(config_from(&[("BACKEND_PARALLEL", "many")]).is_err());
        assert!(config_from(&[("NONSTREAM_TIMEOUT_MS", "0")]).is_err());
        assert!(config_from(&[("NONSTREAM_TIMEOUT_MS", "never")]).is_err());
        assert!(config_from(&[("MAX_RESPONSE_BYTES", "0")]).is_err());
        assert!(config_from(&[("MAX_RESPONSE_BYTES", "many")]).is_err());
    }

    #[test]
    fn validates_context_cap_and_backend_parallel() {
        // A context cap above the token budget can never bind and is rejected.
        assert!(config_from(&[
            ("TOKEN_BUDGET", "1000"),
            ("BACKEND_CONTEXT_TOKENS", "1001"),
            ("TOKENIZER_PATH", "tokenizer.json"),
        ])
        .is_err());
        let equal = config_from(&[
            ("TOKEN_BUDGET", "1000"),
            ("BACKEND_CONTEXT_TOKENS", "1000"),
            ("TOKENIZER_PATH", "tokenizer.json"),
        ])
        .expect("equal context cap and budget should be valid");
        assert_eq!(equal.backend_context_tokens, 1000);

        // A context cap with token limiting disabled is valid on its own.
        let context_only = config_from(&[
            ("TOKEN_BUDGET", "0"),
            ("BACKEND_CONTEXT_TOKENS", "100"),
            ("ALLOW_APPROX_TOKENIZER", "1"),
        ])
        .expect("context cap with zero token budget should be valid");
        assert_eq!(context_only.backend_context_tokens, 100);
        assert_eq!(context_only.token_budget, 0);

        // BACKEND_PARALLEL may be larger than MAX_CONCURRENT, but not smaller.
        assert!(config_from(&[("MAX_CONCURRENT", "4"), ("BACKEND_PARALLEL", "2"),]).is_err());
        let equal_parallel = config_from(&[("MAX_CONCURRENT", "4"), ("BACKEND_PARALLEL", "4")])
            .expect("equal parallel and concurrency should be valid");
        assert_eq!(equal_parallel.backend_parallel, Some(4));
        let larger_parallel = config_from(&[("MAX_CONCURRENT", "4"), ("BACKEND_PARALLEL", "8")])
            .expect("backend parallelism above gateway concurrency should be valid");
        assert_eq!(larger_parallel.backend_parallel, Some(8));
    }

    #[test]
    fn tokenizer_policy_refuses_limits_without_tokenizer_unless_opted_in() {
        let token_budget_error = config_from(&[("TOKEN_BUDGET", "1000")])
            .expect_err("token budget without tokenizer must refuse to start");
        let message = token_budget_error.to_string();
        assert!(message.contains("TOKENIZER_PATH"), "{message}");
        assert!(message.contains("ALLOW_APPROX_TOKENIZER"), "{message}");

        assert!(config_from(&[("BACKEND_CONTEXT_TOKENS", "100")]).is_err());

        let opted_in = config_from(&[
            ("TOKEN_BUDGET", "1000"),
            ("BACKEND_CONTEXT_TOKENS", "900"),
            ("ALLOW_APPROX_TOKENIZER", "1"),
        ])
        .expect("explicit opt-in should start with the approximate counter");
        assert!(opted_in.allow_approx_tokenizer);
        assert_eq!(opted_in.tokenizer_path, None);

        // Only the explicit value "1" opts in.
        assert!(
            config_from(&[("TOKEN_BUDGET", "1000"), ("ALLOW_APPROX_TOKENIZER", "true"),]).is_err()
        );
        assert!(config_from(&[
            ("BACKEND_CONTEXT_TOKENS", "100"),
            ("ALLOW_APPROX_TOKENIZER", "0"),
        ])
        .is_err());

        // An exact tokenizer satisfies the policy without the opt-in.
        let exact = config_from(&[
            ("TOKEN_BUDGET", "1000"),
            ("TOKENIZER_PATH", "tokenizer.json"),
        ])
        .expect("an exact tokenizer should satisfy the policy");
        assert!(!exact.allow_approx_tokenizer);
        assert_eq!(exact.tokenizer_path.as_deref(), Some("tokenizer.json"));

        let metrics_only = config_from(&[("TOKEN_BUDGET", "0"), ("BACKEND_CONTEXT_TOKENS", "0")])
            .expect("metrics-only counting must not require a tokenizer");
        assert!(!metrics_only.allow_approx_tokenizer);
    }
}
