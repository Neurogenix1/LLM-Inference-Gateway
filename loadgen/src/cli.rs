use std::path::{Path, PathBuf};

use crate::workload::{parse_mix, ClassConfig, Mix};

pub const DEFAULT_TIMEOUT_S: f64 = 120.0;
pub const DEFAULT_MODEL: &str = "mock-model";

pub const USAGE: &str = "\
loadgen - open-loop OpenAI chat-completions load generator

USAGE:
  loadgen --url <URL> --rate <REQ/S> --duration <SECONDS> --seed <U64> --out <PATH> [OPTIONS]

REQUIRED:
  --url <URL>           Chat completions endpoint (http://host:port/v1/chat/completions)
  --rate <REQ/S>        Offered Poisson arrival rate (requests per second)
  --duration <SECONDS>  Arrival window length in seconds
  --seed <U64>          PRNG seed for arrivals and class selection
  --out <PATH>          Output path: a .json/.md pair, or a shared prefix

OPTIONS:
  --mix <SPEC>          Class mix (default: small=0.8,large=0.2). Accepts
                        small=<f>,large=<f>[,oversize=<f>] or a shorthand
                        small fraction. Oversize defaults to 0.
  --timeout <SECONDS>   Per-request client timeout (default: 120)
  --model <NAME>        Model field sent in requests (default: mock-model)
  --small-prompt-tokens <N>       Words in small prompts (default: 200)
  --small-max-tokens <N>          max_tokens for small (default: 150)
  --large-prompt-tokens <N>       Words in large prompts (default: 2500)
  --large-max-tokens <N>          max_tokens for large (default: 800)
  --oversize-prompt-tokens <N>    Words in oversize prompts (default: 5000)
  --oversize-max-tokens <N>       max_tokens for oversize (default: 1024)
  --help, -h            Show this help

Workload:
  Defaults: small 200 prompt words / max_tokens 150; large 2500 / 800;
  oversize 5000 / 1024. Every prompt starts with a unique 3-letter token and
  is built from 3-letter English words each followed by one space (4 chars per
  word), so chars/4 equals the mock backend's whitespace-separated prompt token
  count; real tokenizers may count additional tokens.
";

#[derive(Debug, Clone)]
pub struct Args {
    pub url: String,
    pub rate: f64,
    pub duration_s: f64,
    pub seed: u64,
    pub mix: Mix,
    pub out: String,
    pub timeout_s: f64,
    pub model: String,
    pub classes: ClassConfig,
}

#[derive(Debug, Clone)]
pub enum ParseOutcome {
    Help,
    Run(Args),
}

pub fn parse_args<I>(args: I) -> Result<ParseOutcome, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut url: Option<String> = None;
    let mut rate: Option<String> = None;
    let mut duration: Option<String> = None;
    let mut seed: Option<String> = None;
    let mut mix: Option<String> = None;
    let mut out: Option<String> = None;
    let mut timeout: Option<String> = None;
    let mut model: Option<String> = None;
    let mut small_prompt_tokens: Option<String> = None;
    let mut small_max_tokens: Option<String> = None;
    let mut large_prompt_tokens: Option<String> = None;
    let mut large_max_tokens: Option<String> = None;
    let mut oversize_prompt_tokens: Option<String> = None;
    let mut oversize_max_tokens: Option<String> = None;

    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_string(), Some(value.to_string()))
            }
            _ => (arg, None),
        };
        match flag.as_str() {
            "--help" | "-h" => return Ok(ParseOutcome::Help),
            "--url" => url = Some(take_value(&mut iter, inline, "--url")?),
            "--rate" => rate = Some(take_value(&mut iter, inline, "--rate")?),
            "--duration" => duration = Some(take_value(&mut iter, inline, "--duration")?),
            "--seed" => seed = Some(take_value(&mut iter, inline, "--seed")?),
            "--mix" => mix = Some(take_value(&mut iter, inline, "--mix")?),
            "--out" => out = Some(take_value(&mut iter, inline, "--out")?),
            "--timeout" => timeout = Some(take_value(&mut iter, inline, "--timeout")?),
            "--model" => model = Some(take_value(&mut iter, inline, "--model")?),
            "--small-prompt-tokens" => {
                small_prompt_tokens =
                    Some(take_value(&mut iter, inline, "--small-prompt-tokens")?)
            }
            "--small-max-tokens" => {
                small_max_tokens = Some(take_value(&mut iter, inline, "--small-max-tokens")?)
            }
            "--large-prompt-tokens" => {
                large_prompt_tokens =
                    Some(take_value(&mut iter, inline, "--large-prompt-tokens")?)
            }
            "--large-max-tokens" => {
                large_max_tokens = Some(take_value(&mut iter, inline, "--large-max-tokens")?)
            }
            "--oversize-prompt-tokens" => {
                oversize_prompt_tokens =
                    Some(take_value(&mut iter, inline, "--oversize-prompt-tokens")?)
            }
            "--oversize-max-tokens" => {
                oversize_max_tokens =
                    Some(take_value(&mut iter, inline, "--oversize-max-tokens")?)
            }
            other => {
                return Err(format!(
                    "unknown argument {other:?}; run with --help for usage"
                ));
            }
        }
    }

    let url = required(url, "--url")?;
    parse_url(&url)?;
    let rate = parse_positive(&required(rate, "--rate")?, "--rate")?;
    let duration_s = parse_positive(&required(duration, "--duration")?, "--duration")?;
    let seed = parse_seed(&required(seed, "--seed")?)?;
    let mix = parse_mix(mix.as_deref().unwrap_or("small=0.8,large=0.2"))?;
    let out = required(out, "--out")?;
    if out.trim().is_empty() {
        return Err("--out must not be empty".to_string());
    }
    let timeout_s = match timeout {
        Some(raw) => parse_positive(&raw, "--timeout")?,
        None => DEFAULT_TIMEOUT_S,
    };
    let model = model
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());

    let defaults = ClassConfig::default();
    let classes = ClassConfig {
        small_prompt_tokens: parse_positive_usize(
            small_prompt_tokens.as_deref(),
            defaults.small_prompt_tokens,
            "--small-prompt-tokens",
        )?,
        small_max_tokens: parse_positive_usize(
            small_max_tokens.as_deref(),
            defaults.small_max_tokens,
            "--small-max-tokens",
        )?,
        large_prompt_tokens: parse_positive_usize(
            large_prompt_tokens.as_deref(),
            defaults.large_prompt_tokens,
            "--large-prompt-tokens",
        )?,
        large_max_tokens: parse_positive_usize(
            large_max_tokens.as_deref(),
            defaults.large_max_tokens,
            "--large-max-tokens",
        )?,
        oversize_prompt_tokens: parse_positive_usize(
            oversize_prompt_tokens.as_deref(),
            defaults.oversize_prompt_tokens,
            "--oversize-prompt-tokens",
        )?,
        oversize_max_tokens: parse_positive_usize(
            oversize_max_tokens.as_deref(),
            defaults.oversize_max_tokens,
            "--oversize-max-tokens",
        )?,
    };

    Ok(ParseOutcome::Run(Args {
        url,
        rate,
        duration_s,
        seed,
        mix,
        out,
        timeout_s,
        model,
        classes,
    }))
}

fn take_value<I>(iter: &mut I, inline: Option<String>, flag: &str) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    match inline {
        Some(value) => Ok(value),
        None => iter
            .next()
            .ok_or_else(|| format!("missing value for {flag}")),
    }
}

fn required(value: Option<String>, flag: &str) -> Result<String, String> {
    match value {
        Some(value) if !value.trim().is_empty() => Ok(value),
        Some(_) => Err(format!("{flag} must not be empty")),
        None => Err(format!("missing required argument {flag}")),
    }
}

fn parse_positive(raw: &str, flag: &str) -> Result<f64, String> {
    let value: f64 = raw
        .trim()
        .parse()
        .map_err(|error| format!("invalid {flag} value {raw:?}: {error}"))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!(
            "{flag} must be a positive finite number, got {raw:?}"
        ));
    }
    Ok(value)
}

fn parse_positive_usize(
    raw: Option<&str>,
    default: usize,
    flag: &str,
) -> Result<usize, String> {
    match raw {
        None => Ok(default),
        Some(raw) => {
            let value: usize = raw
                .trim()
                .parse()
                .map_err(|error| format!("invalid {flag} value {raw:?}: {error}"))?;
            if value == 0 {
                return Err(format!("{flag} must be at least 1, got {raw:?}"));
            }
            Ok(value)
        }
    }
}

fn parse_seed(raw: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .map_err(|error| format!("invalid --seed value {raw:?}: {error}"))
}

fn parse_url(raw: &str) -> Result<(), String> {
    let parsed =
        reqwest::Url::parse(raw).map_err(|error| format!("invalid --url {raw:?}: {error}"))?;
    if parsed.scheme() != "http" {
        return Err(format!(
            "--url must use http:// (TLS is not enabled), got scheme {:?}",
            parsed.scheme()
        ));
    }
    if parsed.host_str().is_none() {
        return Err(format!("--url must include a host: {raw:?}"));
    }
    Ok(())
}

/// `foo.json` -> (`foo.json`, `foo.md`), `foo.md` -> (`foo.json`, `foo.md`),
/// and `foo` -> (`foo.json`, `foo.md`).
pub fn resolve_output_paths(raw: &str) -> (PathBuf, PathBuf) {
    let path = Path::new(raw);
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("json") => (path.to_path_buf(), path.with_extension("md")),
        Some("md") => (path.with_extension("json"), path.to_path_buf()),
        _ => (
            PathBuf::from(format!("{raw}.json")),
            PathBuf::from(format!("{raw}.md")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(values: &[&str]) -> Result<ParseOutcome, String> {
        parse_args(values.iter().map(|value| value.to_string()))
    }

    #[test]
    fn parses_required_flags_and_defaults() {
        let outcome = parse(&[
            "--url",
            "http://127.0.0.1:9000/v1/chat/completions",
            "--rate",
            "2.5",
            "--duration",
            "60",
            "--seed",
            "42",
            "--out",
            "run1",
        ])
        .expect("valid args");
        let ParseOutcome::Run(args) = outcome else {
            panic!("expected run args");
        };
        assert_eq!(args.url, "http://127.0.0.1:9000/v1/chat/completions");
        assert_eq!(args.rate, 2.5);
        assert_eq!(args.duration_s, 60.0);
        assert_eq!(args.seed, 42);
        assert_eq!(args.mix.small, 0.8);
        assert_eq!(args.mix.large, 0.2);
        assert_eq!(args.timeout_s, DEFAULT_TIMEOUT_S);
        assert_eq!(args.model, DEFAULT_MODEL);
        assert_eq!(args.classes.small_prompt_tokens, 200);
        assert_eq!(args.classes.small_max_tokens, 150);
        assert_eq!(args.classes.large_prompt_tokens, 2500);
        assert_eq!(args.classes.large_max_tokens, 800);
        assert_eq!(args.classes.oversize_prompt_tokens, 5000);
        assert_eq!(args.classes.oversize_max_tokens, 1024);
        assert_eq!(args.out, "run1");
    }

    #[test]
    fn parses_class_limits_and_oversize_mix() {
        let outcome = parse(&[
            "--url",
            "http://127.0.0.1:11434/v1/chat/completions",
            "--rate",
            "0.2",
            "--duration",
            "180",
            "--seed",
            "1",
            "--out",
            "run",
            "--model",
            "qwen3:4b",
            "--mix",
            "small=0.76,large=0.19,oversize=0.05",
            "--small-prompt-tokens",
            "200",
            "--small-max-tokens",
            "768",
            "--large-prompt-tokens",
            "2500",
            "--large-max-tokens",
            "1024",
            "--oversize-prompt-tokens",
            "5000",
            "--oversize-max-tokens",
            "1024",
        ])
        .expect("valid args");
        let ParseOutcome::Run(args) = outcome else {
            panic!("expected run args");
        };
        assert_eq!(args.model, "qwen3:4b");
        assert!((args.mix.small - 0.76).abs() < 1e-12);
        assert!((args.mix.large - 0.19).abs() < 1e-12);
        assert!((args.mix.oversize - 0.05).abs() < 1e-12);
        assert_eq!(args.classes.small_max_tokens, 768);
        assert_eq!(args.classes.large_max_tokens, 1024);
        assert_eq!(args.classes.oversize_prompt_tokens, 5000);
        assert!(parse(&[
            "--url",
            "http://127.0.0.1:11434/v1/chat/completions",
            "--rate",
            "1",
            "--duration",
            "1",
            "--seed",
            "1",
            "--out",
            "x",
            "--small-max-tokens",
            "0",
        ])
        .is_err());
    }

    #[test]
    fn accepts_inline_values_and_custom_mix() {
        let outcome = parse(&[
            "--url=http://127.0.0.1:8080/v1/chat/completions",
            "--rate=1",
            "--duration=5",
            "--seed=7",
            "--mix=small=0.6,large=0.4",
            "--timeout=30",
            "--model=test-model",
            "--out=out.md",
        ])
        .expect("valid args");
        let ParseOutcome::Run(args) = outcome else {
            panic!("expected run args");
        };
        assert_eq!(args.rate, 1.0);
        assert_eq!(args.mix.small, 0.6);
        assert_eq!(args.timeout_s, 30.0);
        assert_eq!(args.model, "test-model");
        assert_eq!(args.out, "out.md");
    }

    #[test]
    fn rejects_missing_or_invalid_arguments() {
        assert!(parse(&["--help"]).is_ok());
        assert!(matches!(
            parse(&["--help"]).expect("help"),
            ParseOutcome::Help
        ));
        assert!(parse(&[]).is_err());
        assert!(parse(&[
            "--url",
            "https://example.test",
            "--rate",
            "1",
            "--duration",
            "1",
            "--seed",
            "1",
            "--out",
            "x"
        ])
        .is_err());
        assert!(parse(&[
            "--url",
            "http://127.0.0.1:1/x",
            "--rate",
            "0",
            "--duration",
            "1",
            "--seed",
            "1",
            "--out",
            "x"
        ])
        .is_err());
        assert!(parse(&[
            "--url",
            "http://127.0.0.1:1/x",
            "--rate",
            "1",
            "--duration",
            "-1",
            "--seed",
            "1",
            "--out",
            "x"
        ])
        .is_err());
        assert!(parse(&[
            "--url",
            "http://127.0.0.1:1/x",
            "--rate",
            "1",
            "--duration",
            "1",
            "--seed",
            "x",
            "--out",
            "x"
        ])
        .is_err());
        assert!(parse(&[
            "--url",
            "http://127.0.0.1:1/x",
            "--rate",
            "1",
            "--duration",
            "1",
            "--seed",
            "1",
            "--out",
            "x",
            "--bogus",
            "y"
        ])
        .is_err());
    }

    #[test]
    fn output_paths_pair_json_and_markdown() {
        assert_eq!(
            resolve_output_paths("bench/raw/run"),
            (
                PathBuf::from("bench/raw/run.json"),
                PathBuf::from("bench/raw/run.md")
            )
        );
        assert_eq!(
            resolve_output_paths("bench/raw/run.json"),
            (
                PathBuf::from("bench/raw/run.json"),
                PathBuf::from("bench/raw/run.md")
            )
        );
        assert_eq!(
            resolve_output_paths("bench/raw/run.md"),
            (
                PathBuf::from("bench/raw/run.json"),
                PathBuf::from("bench/raw/run.md")
            )
        );
    }
}
