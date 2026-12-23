use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use serde::Serialize;

use crate::cli::Args;
use crate::runner::{Outcome, RequestRecord};
use crate::workload::{Mix, RequestClass};

#[derive(Debug, Serialize)]
pub struct RawOutput {
    pub schema_version: u32,
    pub config: RawConfig,
    pub started_at_unix_ms: u64,
    pub finished_at_unix_ms: u64,
    pub planned_requests: usize,
    pub completed_requests: usize,
    pub wall_s: f64,
    pub records: Vec<RequestRecord>,
    pub summary: SummaryReport,
}

#[derive(Debug, Serialize)]
pub struct RawConfig {
    pub url: String,
    pub model: String,
    pub rate: f64,
    pub duration_s: f64,
    pub seed: u64,
    pub mix: Mix,
    pub timeout_s: f64,
    pub small_prompt_tokens: usize,
    pub small_max_tokens: usize,
    pub large_prompt_tokens: usize,
    pub large_max_tokens: usize,
    pub oversize_prompt_tokens: usize,
    pub oversize_max_tokens: usize,
}

impl RawConfig {
    pub fn from_args(args: &Args) -> Self {
        Self {
            url: args.url.clone(),
            model: args.model.clone(),
            rate: args.rate,
            duration_s: args.duration_s,
            seed: args.seed,
            mix: args.mix,
            timeout_s: args.timeout_s,
            small_prompt_tokens: args.classes.small_prompt_tokens,
            small_max_tokens: args.classes.small_max_tokens,
            large_prompt_tokens: args.classes.large_prompt_tokens,
            large_max_tokens: args.classes.large_max_tokens,
            oversize_prompt_tokens: args.classes.oversize_prompt_tokens,
            oversize_max_tokens: args.classes.oversize_max_tokens,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SummaryReport {
    pub overall: GroupSummary,
    pub by_class: ClassSummaries,
}

#[derive(Debug, Serialize)]
pub struct ClassSummaries {
    pub small: GroupSummary,
    pub large: GroupSummary,
    pub oversize: GroupSummary,
}

#[derive(Debug, Serialize)]
pub struct GroupSummary {
    pub requests: usize,
    pub success: usize,
    pub explicit_reject: usize,
    pub failure: usize,
    pub success_rate: f64,
    pub explicit_reject_rate: f64,
    pub failure_rate: f64,
    pub error_codes: Vec<ErrorCodeSummary>,
    pub total_ms: PercentileSummary,
    pub ttft_ms: PercentileSummary,
    pub successful_completion_tokens: u64,
    pub goodput_tokens_per_s: f64,
}

#[derive(Debug, Serialize)]
pub struct ErrorCodeSummary {
    pub outcome: Outcome,
    pub error_code: String,
    pub count: usize,
    pub rate: f64,
}

#[derive(Debug, Serialize)]
pub struct PercentileSummary {
    pub count: usize,
    pub p50: Option<f64>,
    pub p95: Option<f64>,
    pub p99: Option<f64>,
}

pub fn build_summary(records: &[RequestRecord], wall_s: f64) -> SummaryReport {
    SummaryReport {
        overall: summarize_group(records, None, wall_s),
        by_class: ClassSummaries {
            small: summarize_group(records, Some(RequestClass::Small), wall_s),
            large: summarize_group(records, Some(RequestClass::Large), wall_s),
            oversize: summarize_group(records, Some(RequestClass::Oversize), wall_s),
        },
    }
}

fn summarize_group(
    records: &[RequestRecord],
    class: Option<RequestClass>,
    wall_s: f64,
) -> GroupSummary {
    let mut requests = 0usize;
    let mut success = 0usize;
    let mut explicit_reject = 0usize;
    let mut failure = 0usize;
    let mut error_counts: BTreeMap<(Outcome, String), usize> = BTreeMap::new();
    let mut total_times = Vec::new();
    let mut ttft_times = Vec::new();
    let mut completion_tokens = 0u64;

    for record in records {
        if class.is_some_and(|wanted| record.class != wanted) {
            continue;
        }
        requests += 1;
        match record.outcome {
            Outcome::Success => {
                success += 1;
                total_times.push(record.total_ms);
                if let Some(ttft_ms) = record.ttft_ms {
                    ttft_times.push(ttft_ms);
                }
                completion_tokens =
                    completion_tokens.saturating_add(record.completion_tokens.unwrap_or(0));
            }
            Outcome::ExplicitReject => {
                explicit_reject += 1;
                let code = record
                    .error_code
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string());
                *error_counts.entry((record.outcome, code)).or_insert(0) += 1;
            }
            Outcome::Failure => {
                failure += 1;
                let code = record
                    .error_code
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string());
                *error_counts.entry((record.outcome, code)).or_insert(0) += 1;
            }
        }
    }

    total_times.sort_by(|left, right| left.total_cmp(right));
    ttft_times.sort_by(|left, right| left.total_cmp(right));
    let rate_of = |count: usize| -> f64 {
        if requests == 0 {
            0.0
        } else {
            count as f64 / requests as f64
        }
    };
    let error_codes = error_counts
        .into_iter()
        .map(|((outcome, error_code), count)| ErrorCodeSummary {
            outcome,
            error_code,
            count,
            rate: rate_of(count),
        })
        .collect();
    let goodput_tokens_per_s = if wall_s > 0.0 {
        completion_tokens as f64 / wall_s
    } else {
        0.0
    };

    GroupSummary {
        requests,
        success,
        explicit_reject,
        failure,
        success_rate: rate_of(success),
        explicit_reject_rate: rate_of(explicit_reject),
        failure_rate: rate_of(failure),
        error_codes,
        total_ms: percentile_summary(&total_times),
        ttft_ms: percentile_summary(&ttft_times),
        successful_completion_tokens: completion_tokens,
        goodput_tokens_per_s,
    }
}

pub fn percentile(sorted: &[f64], fraction: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (fraction * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len().saturating_sub(1));
    sorted.get(index).copied()
}

fn percentile_summary(sorted: &[f64]) -> PercentileSummary {
    PercentileSummary {
        count: sorted.len(),
        p50: percentile(sorted, 0.50),
        p95: percentile(sorted, 0.95),
        p99: percentile(sorted, 0.99),
    }
}

pub fn render_markdown(raw: &RawOutput) -> String {
    let mut out = String::new();
    let config = &raw.config;
    let _ = writeln!(out, "# loadgen summary");
    out.push('\n');
    let _ = writeln!(out, "- Endpoint: `{}`", config.url);
    let _ = writeln!(out, "- Model: `{}`", config.model);
    let _ = writeln!(
        out,
        "- Offered rate: {} req/s (Poisson, open-loop)",
        config.rate
    );
    let _ = writeln!(out, "- Arrival duration: {} s", config.duration_s);
    let _ = writeln!(out, "- Seed: {}", config.seed);
    let _ = writeln!(
        out,
        "- Mix: small {:.2}% / large {:.2}% / oversize {:.2}%",
        config.mix.small * 100.0,
        config.mix.large * 100.0,
        config.mix.oversize * 100.0
    );
    let _ = writeln!(out, "- Client timeout: {} s", config.timeout_s);
    let _ = writeln!(
        out,
        "- Small class: {} prompt tokens, max_tokens {}",
        config.small_prompt_tokens, config.small_max_tokens
    );
    let _ = writeln!(
        out,
        "- Large class: {} prompt tokens, max_tokens {}",
        config.large_prompt_tokens, config.large_max_tokens
    );
    let _ = writeln!(
        out,
        "- Oversize class: {} prompt tokens, max_tokens {}",
        config.oversize_prompt_tokens, config.oversize_max_tokens
    );
    let _ = writeln!(out, "- Planned requests: {}", raw.planned_requests);
    let _ = writeln!(out, "- Recorded requests: {}", raw.completed_requests);
    let _ = writeln!(
        out,
        "- Wall: {:.3} s (loadgen run start to last completion)",
        raw.wall_s
    );
    let _ = writeln!(out, "- Started (unix ms): {}", raw.started_at_unix_ms);
    let _ = writeln!(out, "- Finished (unix ms): {}", raw.finished_at_unix_ms);

    let summary = &raw.summary;
    out.push('\n');
    let _ = writeln!(out, "## Outcomes by class");
    out.push('\n');
    let _ = writeln!(
        out,
        "| class | requests | success | success % | explicit_reject | explicit_reject % | failure | failure % |"
    );
    let _ = writeln!(out, "| --- | --- | --- | --- | --- | --- | --- | --- |");
    push_outcome_row(&mut out, "small", &summary.by_class.small);
    push_outcome_row(&mut out, "large", &summary.by_class.large);
    push_outcome_row(&mut out, "oversize", &summary.by_class.oversize);
    push_outcome_row(&mut out, "all", &summary.overall);

    out.push('\n');
    let _ = writeln!(out, "## Error codes by class");
    out.push('\n');
    let has_errors = !summary.overall.error_codes.is_empty();
    if !has_errors {
        let _ = writeln!(out, "No explicit rejections or failures were recorded.");
    } else {
        let _ = writeln!(
            out,
            "| class | outcome | error_code | count | rate % of group requests |"
        );
        let _ = writeln!(out, "| --- | --- | --- | --- | --- |");
        push_error_rows(&mut out, "small", &summary.by_class.small);
        push_error_rows(&mut out, "large", &summary.by_class.large);
        push_error_rows(&mut out, "oversize", &summary.by_class.oversize);
        push_error_rows(&mut out, "all", &summary.overall);
    }

    out.push('\n');
    let _ = writeln!(out, "## Latency (successful requests only)");
    out.push('\n');
    let _ = writeln!(
        out,
        "Percentiles use nearest-rank on sorted successful requests (`index = ceil(p * n) - 1`)."
    );
    out.push('\n');
    let _ = writeln!(
        out,
        "| class | successes | total p50 ms | total p95 ms | total p99 ms | TTFT p50 ms | TTFT p95 ms | TTFT p99 ms |"
    );
    let _ = writeln!(out, "| --- | --- | --- | --- | --- | --- | --- | --- |");
    push_latency_row(&mut out, "small", &summary.by_class.small);
    push_latency_row(&mut out, "large", &summary.by_class.large);
    push_latency_row(&mut out, "oversize", &summary.by_class.oversize);
    push_latency_row(&mut out, "all", &summary.overall);

    out.push('\n');
    let _ = writeln!(out, "## Goodput");
    out.push('\n');
    let _ = writeln!(
        out,
        "Wall window `wall_s = {:.3}` s runs from loadgen start to the last request completion. Goodput is the sum of successful-request completion tokens divided by `wall_s`; per-class rows use the same overall `wall_s`.",
        raw.wall_s
    );
    out.push('\n');
    let _ = writeln!(
        out,
        "| class | successful requests | successful completion tokens | goodput tok/s |"
    );
    let _ = writeln!(out, "| --- | --- | --- | --- |");
    push_goodput_row(&mut out, "small", &summary.by_class.small);
    push_goodput_row(&mut out, "large", &summary.by_class.large);
    push_goodput_row(&mut out, "oversize", &summary.by_class.oversize);
    push_goodput_row(&mut out, "all", &summary.overall);

    out.push('\n');
    let _ = writeln!(out, "## Notes");
    out.push('\n');
    let _ = writeln!(
        out,
        "- `success`: HTTP 2xx, normal stream completion with `[DONE]`, and a usage chunk. `explicit_reject`: HTTP 413, 429, or 503. `failure`: any other non-2xx, stream abort/error, incomplete stream, or client timeout."
    );
    let _ = writeln!(
        out,
        "- `ttft_ms` is send to the first non-empty content or reasoning delta; `total_ms` is send to response stream EOF."
    );
    let _ = writeln!(
        out,
        "- `error_code` is the response JSON `error.code` when present, otherwise `http_<status>` or a client-side code such as `client_timeout`, `stream_abort`, or `incomplete_stream`."
    );
    out
}

fn push_outcome_row(out: &mut String, name: &str, group: &GroupSummary) {
    let _ = writeln!(
        out,
        "| {} | {} | {} | {} | {} | {} | {} | {} |",
        name,
        group.requests,
        group.success,
        percent(group.success_rate),
        group.explicit_reject,
        percent(group.explicit_reject_rate),
        group.failure,
        percent(group.failure_rate)
    );
}

fn push_error_rows(out: &mut String, name: &str, group: &GroupSummary) {
    for error in &group.error_codes {
        let _ = writeln!(
            out,
            "| {} | {} | `{}` | {} | {} |",
            name,
            error.outcome.as_str(),
            error.error_code,
            error.count,
            percent(error.rate)
        );
    }
}

fn push_latency_row(out: &mut String, name: &str, group: &GroupSummary) {
    let _ = writeln!(
        out,
        "| {} | {} | {} | {} | {} | {} | {} | {} |",
        name,
        group.success,
        optional_ms(group.total_ms.p50),
        optional_ms(group.total_ms.p95),
        optional_ms(group.total_ms.p99),
        optional_ms(group.ttft_ms.p50),
        optional_ms(group.ttft_ms.p95),
        optional_ms(group.ttft_ms.p99)
    );
}

fn push_goodput_row(out: &mut String, name: &str, group: &GroupSummary) {
    let _ = writeln!(
        out,
        "| {} | {} | {} | {:.2} |",
        name, group.success, group.successful_completion_tokens, group.goodput_tokens_per_s
    );
}

fn percent(rate: f64) -> String {
    format!("{:.2}%", rate * 100.0)
}

fn optional_ms(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:.1}"),
        None => "-".to_string(),
    }
}

pub fn write_outputs(
    raw: &RawOutput,
    markdown: &str,
    json_path: &Path,
    markdown_path: &Path,
) -> Result<(), String> {
    ensure_parent(json_path)?;
    ensure_parent(markdown_path)?;
    let mut bytes = serde_json::to_vec_pretty(raw)
        .map_err(|error| format!("failed to serialize raw JSON: {error}"))?;
    bytes.push(b'\n');
    fs::write(json_path, bytes)
        .map_err(|error| format!("failed to write {}: {error}", json_path.display()))?;
    fs::write(markdown_path, markdown)
        .map_err(|error| format!("failed to write {}: {error}", markdown_path.display()))?;
    Ok(())
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| {
                format!("failed to create directory {}: {error}", parent.display())
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(
        seq: usize,
        class: RequestClass,
        outcome: Outcome,
        error_code: Option<&str>,
        total_ms: f64,
        ttft_ms: Option<f64>,
        completion_tokens: Option<u64>,
    ) -> RequestRecord {
        RequestRecord {
            seq,
            class,
            unique_token: "aaa".to_string(),
            scheduled_ms: seq as f64 * 100.0,
            send_ms: seq as f64 * 100.0,
            status: Some(200),
            error_code: error_code.map(str::to_string),
            outcome,
            ttft_ms,
            total_ms,
            prompt_tokens: Some(class.prompt_tokens() as u64),
            completion_tokens,
            saw_content: true,
            error_message: None,
        }
    }

    #[test]
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[], 0.50), None);
        let values = [10.0, 20.0, 30.0, 40.0];
        assert_eq!(percentile(&values, 0.50), Some(20.0));
        assert_eq!(percentile(&values, 0.95), Some(40.0));
        assert_eq!(percentile(&values, 0.99), Some(40.0));
        let hundred: Vec<f64> = (1..=100).map(|value| value as f64).collect();
        assert_eq!(percentile(&hundred, 0.50), Some(50.0));
        assert_eq!(percentile(&hundred, 0.95), Some(95.0));
        assert_eq!(percentile(&hundred, 0.99), Some(99.0));
    }

    #[test]
    fn summary_counts_rates_error_codes_and_goodput() {
        let records = vec![
            sample_record(
                0,
                RequestClass::Small,
                Outcome::Success,
                None,
                1000.0,
                Some(100.0),
                Some(150),
            ),
            sample_record(
                1,
                RequestClass::Small,
                Outcome::ExplicitReject,
                Some("queue_full"),
                5.0,
                None,
                None,
            ),
            sample_record(
                2,
                RequestClass::Large,
                Outcome::Failure,
                Some("kv_pool_exhausted"),
                50.0,
                None,
                None,
            ),
            sample_record(
                3,
                RequestClass::Large,
                Outcome::Success,
                None,
                3000.0,
                Some(300.0),
                Some(800),
            ),
        ];
        let summary = build_summary(&records, 10.0);
        assert_eq!(summary.overall.requests, 4);
        assert_eq!(summary.overall.success, 2);
        assert_eq!(summary.overall.explicit_reject, 1);
        assert_eq!(summary.overall.failure, 1);
        assert_eq!(summary.overall.success_rate, 0.5);
        assert_eq!(summary.overall.successful_completion_tokens, 950);
        assert_eq!(summary.overall.goodput_tokens_per_s, 95.0);
        assert_eq!(summary.overall.total_ms.p50, Some(1000.0));
        assert_eq!(summary.overall.ttft_ms.p50, Some(100.0));
        assert_eq!(summary.by_class.small.requests, 2);
        assert_eq!(summary.by_class.small.success, 1);
        assert_eq!(summary.by_class.small.error_codes.len(), 1);
        assert_eq!(
            summary.by_class.small.error_codes[0].error_code,
            "queue_full"
        );
        assert_eq!(summary.by_class.large.requests, 2);
        assert_eq!(summary.by_class.large.failure, 1);
        assert_eq!(summary.by_class.large.successful_completion_tokens, 800);
    }
}
