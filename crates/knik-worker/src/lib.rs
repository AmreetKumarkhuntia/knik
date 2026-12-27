//! The workflow scheduler process.

use anyhow::Result;
use tokio_util::sync::CancellationToken;

/// Run scheduled workflows until `shutdown` is cancelled.
#[allow(unused_variables)]
pub async fn run(shutdown: CancellationToken) -> Result<()> {
    todo!()
}
