//! The Telegram bot.

use anyhow::Result;
use tokio_util::sync::CancellationToken;

/// Answer messages until `shutdown` is cancelled.
#[allow(unused_variables)]
pub async fn run(shutdown: CancellationToken) -> Result<()> {
    todo!()
}
