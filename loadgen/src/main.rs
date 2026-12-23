mod cli;
mod runner;
mod summary;
mod workload;

use std::env;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use tokio::time::{sleep_until, Instant};

use cli::{parse_args, resolve_output_paths, ParseOutcome, USAGE};
use runner::{run_request, task_failed_record, RequestMeta, RequestRuntime};
use summary::{build_summary, render_markdown, write_outputs, RawConfig, RawOutput};
use workload::{build_prompt, generate_schedule};

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("loadgen: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let args = match parse_args(env::args().skip(1))? {
        ParseOutcome::Help => {
            print!("{USAGE}");
            return Ok(());
        }
        ParseOutcome::Run(args) => args,
    };
    let (json_path, markdown_path) = resolve_output_paths(&args.out);
    let schedule = generate_schedule(args.rate, args.duration_s, args.seed, args.mix)?;
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .pool_max_idle_per_host(64)
        .build()
        .map_err(|error| format!("failed to build HTTP client: {error}"))?;
    let runtime = Arc::new(RequestRuntime {
        url: args.url.clone(),
        model: args.model.clone(),
        timeout: Duration::from_secs_f64(args.timeout_s),
    });

    let planned_requests = schedule.len();
    let started_at_unix_ms = unix_ms_now();
    let run_start = Instant::now();
    let mut tasks = Vec::with_capacity(planned_requests);

    // Open-loop arrivals: sleep only until each planned Poisson arrival and
    // spawn a task; never wait for earlier responses before sending the next.
    for arrival in schedule {
        let target = run_start + Duration::from_secs_f64(arrival.planned_ms / 1000.0);
        let prompt = build_prompt(
            &arrival.unique_token,
            args.classes.prompt_tokens(arrival.class),
        );
        sleep_until(target).await;
        let meta = Arc::new(RequestMeta {
            seq: arrival.seq,
            class: arrival.class,
            unique_token: arrival.unique_token,
            scheduled_ms: arrival.planned_ms,
            prompt,
            max_tokens: args.classes.max_tokens(arrival.class),
        });
        let task = tokio::spawn(run_request(
            client.clone(),
            Arc::clone(&runtime),
            Arc::clone(&meta),
            run_start,
        ));
        tasks.push((meta, task));
    }

    let mut records = Vec::with_capacity(planned_requests);
    for (meta, task) in tasks {
        match task.await {
            Ok(record) => records.push(record),
            Err(error) => records.push(task_failed_record(
                &meta,
                format!("request task join error: {error}"),
            )),
        }
    }
    records.sort_by_key(|record| record.seq);

    let finished_at_unix_ms = unix_ms_now();
    let wall_s = records
        .iter()
        .map(|record| record.send_ms + record.total_ms)
        .fold(0.0_f64, f64::max)
        / 1000.0;
    let summary_report = build_summary(&records, wall_s);
    let completed_requests = records.len();
    let raw = RawOutput {
        schema_version: 1,
        config: RawConfig::from_args(&args),
        started_at_unix_ms,
        finished_at_unix_ms,
        planned_requests,
        completed_requests,
        wall_s,
        records,
        summary: summary_report,
    };
    let markdown = render_markdown(&raw);
    write_outputs(&raw, &markdown, &json_path, &markdown_path)?;
    print!("{markdown}");
    eprintln!(
        "wrote {} and {}",
        json_path.display(),
        markdown_path.display()
    );
    Ok(())
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
