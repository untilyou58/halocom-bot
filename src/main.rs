mod accounts;
mod auth;
mod channels;
mod console;
mod config;
mod embed;
mod error;
mod facebook;
mod followup;
mod ingest;
mod leads;
mod llm;
mod orders;
mod persona;
mod rag;
mod routes;
mod train;

use std::sync::Arc;

use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use config::Config;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub http: reqwest::Client,
    pub cfg: Arc<Config>,
    pub logins: accounts::LoginAttempts,
    /// Fixed-window counters for public endpoints: key -> (hits, window start).
    pub limits: accounts::LoginAttempts,
    /// Facebook sign-ins waiting for the owner to pick a Page.
    pub fb_logins: facebook::PendingLogins,
    /// Latest inbound message number per conversation, so a burst of messages gets one reply.
    pub inbound: Arc<std::sync::Mutex<std::collections::HashMap<uuid::Uuid, u64>>>,
}

impl AppState {
    /// Counts a hit for `key` and says whether it is within `max` per `window`.
    pub fn allow(&self, key: &str, max: u32, window: std::time::Duration) -> bool {
        let mut limits = self.limits.lock().unwrap();
        if limits.len() > 50_000 {
            limits.retain(|_, (_, start)| start.elapsed() < window);
        }
        let entry = limits.entry(key.to_string()).or_insert((0, std::time::Instant::now()));
        if entry.1.elapsed() >= window {
            *entry = (0, std::time::Instant::now());
        }
        entry.0 += 1;
        entry.0 <= max
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();

    let cfg = Config::from_env()?;
    let db = PgPoolOptions::new()
        .max_connections(10)
        .connect(&cfg.database_url)
        .await?;
    sqlx::migrate!("./migrations").run(&db).await?;

    let bind_addr = cfg.bind_addr.clone();
    let state = AppState {
        db,
        http: reqwest::Client::new(),
        cfg: Arc::new(cfg),
        logins: Default::default(),
        limits: Default::default(),
        fb_logins: Default::default(),
        inbound: Default::default(),
    };

    followup::spawn(state.clone());

    // Bearer-token auth only (no cookies), so any origin may call the API.
    let app = routes::router()
        .merge(channels::router())
        .merge(accounts::router())
        .merge(console::router())
        .merge(train::router())
        .merge(facebook::router())
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    tracing::info!("listening on {bind_addr}");
    axum::serve(listener, app).await?;
    Ok(())
}
