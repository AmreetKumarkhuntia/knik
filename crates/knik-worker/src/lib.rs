//! The workflow scheduler process.

use anyhow::Result;
use knik_core::config::Config;
use knik_core::db;
use knik_workflows::Scheduler;
use tokio_util::sync::CancellationToken;
use tracing::info;

/// Run scheduled workflows until `shutdown` is cancelled.
///
/// It touches nothing the rest of the process may share: the caller owns the database pool and closes it after this
/// returns, since the runs cancelled at shutdown are recorded through it.
pub async fn run(shutdown: CancellationToken) -> Result<()> {
    info!("Initializing worker...");
    let overrides = db::settings::load_or_warn().await;
    // shortcut: web-app settings reach the worker on its next restart only, poll or notify when live updates matter
    Config::install(Config::from_env().with_overrides(&overrides));

    info!("Starting Scheduler Background Loop...");
    let scheduler = Scheduler::new(knik_tools::workflow_client_factory());
    scheduler.start();
    shutdown.cancelled().await;

    info!("Shutting down worker...");
    scheduler.stop().await;
    info!("Shutdown complete.");
    Ok(())
}
