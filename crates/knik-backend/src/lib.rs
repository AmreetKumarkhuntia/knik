//! The web API.

use anyhow::Result;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Serve the API on KNIK_WEB_HOST and KNIK_WEB_PORT until `shutdown` is cancelled.
#[allow(unused_variables)]
pub async fn run(shutdown: CancellationToken) -> Result<()> {
    todo!()
}

/// Serve the API on `listener` until `shutdown` is cancelled; the desktop app hands in a loopback one.
#[allow(unused_variables)]
pub async fn serve(listener: TcpListener, shutdown: CancellationToken) -> Result<()> {
    todo!()
}
