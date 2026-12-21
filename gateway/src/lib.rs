pub mod config;
pub mod limiter;
pub mod metrics;
pub mod proxy;
pub mod scheduler;
pub mod tokens;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use tokio::net::TcpListener;

pub use config::Config;
use limiter::Limiter;
use metrics::{Metrics, MetricsSnapshot};
use tokens::{ApproxCounter, HfTokenCounter, TokenCounter};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub limiter: Arc<Limiter>,
    pub metrics: Arc<Metrics>,
    pub client: reqwest::Client,
    pub token_counter: Arc<dyn TokenCounter>,
}

/// Builds the gateway router with fresh limiter and metrics state.
///
/// Exposed as a library function so integration tests can run the real router
/// on an ephemeral port without spawning a process or relying on fixed ports.
pub fn router(config: Config) -> Result<Router, Box<dyn std::error::Error + Send + Sync>> {
    Ok(router_with_state(build_state(config)?))
}

fn build_state(config: Config) -> Result<AppState, Box<dyn std::error::Error + Send + Sync>> {
    let client = reqwest::Client::builder()
        // Bound only connection establishment. There is deliberately no total
        // request timeout because streaming completions may legitimately run
        // for a long time.
        .connect_timeout(Duration::from_secs(5))
        .build()?;

    let token_counter: Arc<dyn TokenCounter> = match config.tokenizer_path.as_deref() {
        Some(path) => Arc::new(HfTokenCounter::from_file(path)?),
        None => {
            tracing::warn!(
                "TOKENIZER_PATH is not set; using ApproxCounter (characters / 4, rounded up) for prompt token estimates"
            );
            Arc::new(ApproxCounter)
        }
    };

    let metrics = Arc::new(Metrics::with_token_budget(config.token_budget));
    let limiter = Arc::new(Limiter::with_token_budget(
        config.max_concurrent,
        config.max_queue,
        config.token_budget,
        config.queue_wait_timeout,
        config.scheduler_aging,
        metrics.clone(),
    ));

    Ok(AppState {
        config: Arc::new(config),
        limiter,
        metrics,
        client,
        token_counter,
    })
}

fn router_with_state(state: AppState) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(proxy::chat_completions))
        .route("/healthz", get(healthz))
        .route("/metrics", get(get_metrics))
        .with_state(state)
}

async fn healthz(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    if state.limiter.is_alive() {
        (StatusCode::OK, Json(json!({ "status": "ok" })))
    } else {
        // WHY honest liveness: a running HTTP server with a dead scheduler
        // actor cannot admit requests, so /healthz must not report healthy.
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unavailable", "reason": "scheduler_stopped" })),
        )
    }
}

async fn get_metrics(State(state): State<AppState>) -> Json<MetricsSnapshot> {
    Json(state.metrics.snapshot())
}

pub async fn serve(config: Config) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    tracing::info!(
        %local_addr,
        max_concurrent = config.max_concurrent,
        max_queue = config.max_queue,
        token_budget = config.token_budget,
        header_timeout_ms = config.header_timeout.as_millis() as u64,
        idle_timeout_ms = config.idle_timeout.as_millis() as u64,
        queue_wait_timeout_ms = config.queue_wait_timeout.as_millis() as u64,
        scheduler_aging_ms = config.scheduler_aging.as_millis() as u64,
        backend_url = %config.backend_url,
        "gateway listening"
    );

    let app = router(config)?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn healthz_reports_scheduler_liveness_and_unavailable_after_stop() {
        let config = Config::from_lookup(|_| None).expect("default config");
        let state = build_state(config).expect("build gateway state");
        let limiter = state.limiter.clone();

        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind test gateway");
        let addr = listener.local_addr().expect("test gateway address");
        let app = router_with_state(state);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = reqwest::Client::new();
        let url = format!("http://{addr}/healthz");

        let response = client.get(&url).send().await.expect("healthz request");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(
            response
                .json::<serde_json::Value>()
                .await
                .expect("healthy healthz JSON"),
            json!({ "status": "ok" })
        );
        assert!(limiter.is_alive());

        limiter.stop_actor_for_test();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while limiter.is_alive() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "scheduler actor did not stop in time"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let response = client
            .get(&url)
            .send()
            .await
            .expect("unavailable healthz request");
        assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .json::<serde_json::Value>()
                .await
                .expect("unavailable healthz JSON"),
            json!({ "status": "unavailable", "reason": "scheduler_stopped" })
        );

        server.abort();
    }
}
