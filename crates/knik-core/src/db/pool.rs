//! The process-wide connection pool every repository uses.

use std::sync::RwLock;
use std::time::{Duration, Instant};

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::sync::Mutex;

use crate::config::Config;

/// While there is no pool, reconnect at most this often so a down server is not hammered per query.
const RETRY_INTERVAL: Duration = Duration::from_secs(30);

static POOL: RwLock<Option<PgPool>> = RwLock::new(None);
/// When opening the pool was last tried. Held while opening, so concurrent callers share one attempt.
static LAST_ATTEMPT: Mutex<Option<Instant>> = Mutex::const_new(None);

/// What a caller handles when it should degrade instead of failing (e.g. chat without persistence).
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// There is no connection pool: opening one failed (Postgres down, unreachable or misconfigured) or is throttled.
    #[error("{0}")]
    Unavailable(String),
    #[error(transparent)]
    Query(#[from] sqlx::Error),
}

pub type DbResult<T> = Result<T, DbError>;

impl DbError {
    /// Whether it means "Postgres cannot be reached", as opposed to a bad query.
    pub fn is_outage(&self) -> bool {
        match self {
            DbError::Unavailable(_) => true,
            DbError::Query(sqlx::Error::Database(e)) => {
                // Connection exception, insufficient resources, operator intervention, system error.
                e.code().is_some_and(|code| ["08", "53", "57", "58"].iter().any(|class| code.starts_with(class)))
            }
            DbError::Query(e) => matches!(
                e,
                sqlx::Error::Io(_) | sqlx::Error::Tls(_) | sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed
            ),
        }
    }

    /// Whether a table is missing because the migrations have not run.
    pub fn is_undefined_table(&self) -> bool {
        matches!(self, DbError::Query(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42P01"))
    }
}

/// Open the pool from the KNIK_DB_* settings; does nothing when it is open.
pub async fn initialize() -> DbResult<()> {
    let mut last_attempt = LAST_ATTEMPT.lock().await;
    if open_pool().is_none() {
        open(&mut last_attempt, env_options()).await?;
    }
    Ok(())
}

/// Open the pool on a connection URL instead of the KNIK_DB_* settings (the tests' database).
pub async fn connect_to(url: &str) -> DbResult<()> {
    open(&mut *LAST_ATTEMPT.lock().await, url.parse()?).await.map(|_| ())
}

pub async fn close() {
    let pool = POOL.write().unwrap().take();
    if let Some(pool) = pool {
        tracing::info!("Closing Postgres connection pool...");
        // Bounded: it waits for every query, and one stuck behind a lock must not keep the process alive.
        let _ = tokio::time::timeout(Duration::from_secs(5), pool.close()).await;
    }
    // The throttle is for failed attempts; after a deliberate close the next query reopens at once.
    *LAST_ATTEMPT.lock().await = None;
}

/// The pool, opened now if there is none and the last attempt is long enough ago.
pub(super) async fn pool() -> DbResult<PgPool> {
    if let Some(pool) = open_pool() {
        return Ok(pool);
    }
    let mut last_attempt = LAST_ATTEMPT.lock().await;
    if let Some(pool) = open_pool() {
        return Ok(pool);
    }
    if let Some(wait) = last_attempt.and_then(|at| RETRY_INTERVAL.checked_sub(at.elapsed())) {
        return Err(DbError::Unavailable(format!(
            "Postgres unavailable; next reconnect attempt in {:.0}s",
            wait.as_secs_f64()
        )));
    }
    open(&mut last_attempt, env_options()).await
}

fn open_pool() -> Option<PgPool> {
    POOL.read().unwrap().clone()
}

fn env_options() -> PgConnectOptions {
    let config = Config::from_env();
    let mut options = PgConnectOptions::new()
        .host(&config.db_host)
        .port(config.db_port.try_into().unwrap_or(5432))
        .username(&config.db_user)
        .database(&config.db_name);
    if !config.db_pass.is_empty() {
        options = options.password(&config.db_pass);
    }
    options
}

async fn open(last_attempt: &mut Option<Instant>, options: PgConnectOptions) -> DbResult<PgPool> {
    let config = Config::from_env();
    *last_attempt = Some(Instant::now());
    let target = format!(
        "{}@{}:{}/{}",
        options.get_username(),
        options.get_host(),
        options.get_port(),
        options.get_database().unwrap_or_default()
    );
    tracing::info!("Connecting to Postgres at {target}");
    let max = config.db_pool_max_size.clamp(1, 1000) as u32;
    let opened = PgPoolOptions::new()
        .min_connections((config.db_pool_min_size.max(0) as u32).min(max))
        .max_connections(max)
        // Bounds the first connection and each wait for a free one, so a dead server fails in seconds.
        .acquire_timeout(Duration::try_from_secs_f64(config.db_connect_timeout).unwrap_or(Duration::from_secs(5)))
        .connect_with(options)
        .await;
    match opened {
        Ok(pool) => {
            *POOL.write().unwrap() = Some(pool.clone());
            Ok(pool)
        }
        Err(e) => {
            tracing::warn!("Postgres unavailable at {target}: {e}");
            Err(DbError::Unavailable(format!("Postgres unavailable: {e}")))
        }
    }
}
