use std::path::{Path, PathBuf};

use crate::workload::{parse_mix, Mix};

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
                        small=<f>,large=<f> or a shorthand small fraction.
  --timeout <SECONDS>   Per-request client timeout (default: 120)
  --model <NAME>        Model field sent in requests (default: mock-model)
  --help, -h            Show this help

Workload:
  small: 200 prompt tokens, max_tokens 150
  large: 2500 prompt tokens, max_tokens 800
  Every prompt starts with a unique 3-letter token and is built from 3-letter
  words each followed by one space (4 chars per token), so chars/4 equals the
  mock backend's whitespace-separated prompt token count.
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

    Ok(ParseOutcome::Run(Args {
        url,
        rate,
        duration_s,
        seed,
        mix,
        out,
        timeout_s,
        model,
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
        assert_eq!(args.out, "run1");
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
