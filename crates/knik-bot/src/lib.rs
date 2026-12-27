//! The Telegram bot.

mod clients;
mod commands;
mod consent;
mod delivery;
mod handler;
pub mod identity;
mod transport;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use knik_ai::ClientSettings;
use knik_core::config::{Config, env_bool};
use knik_core::db;
use knik_services::browser;
use knik_services::telegram::TelegramClient;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use clients::UserClients;
use commands::BotCommands;
use consent::ConsentBroker;
use handler::MessageHandler;
use identity::UserIdentities;

const BROWSER_CLEANUP_INTERVAL: Duration = Duration::from_secs(300);

/// Answer messages until `shutdown` is cancelled. The caller owns the database pool and closes it.
pub async fn run(shutdown: CancellationToken) -> Result<()> {
    if !env_bool("KNIK_BOT_ENABLED", true) {
        warn!("Bot is disabled (KNIK_BOT_ENABLED is false); not starting");
        return Ok(());
    }
    info!("Starting Bot Application...");

    // The bot can still chat without Postgres; only conversation history and stored settings are lost.
    let overrides = db::settings::load_or_warn().await;
    // shortcut: web-app settings reach the bot on its next restart only, poll or notify when live updates matter
    let config = Config::from_env().with_overrides(&overrides);
    let settings = ClientSettings::from_config(&config);
    Config::install(config);

    let telegram = Arc::new(TelegramClient::new(None));
    let identities = Arc::new(UserIdentities::default());
    let consent = Arc::new(ConsentBroker::default());
    let clients = Arc::new(UserClients::new(settings, identities.clone(), telegram.clone(), consent.clone()));
    let commands = BotCommands { clients: clients.clone(), identities };
    let handler = MessageHandler::new(telegram.clone(), clients, commands, consent);

    let served = shutdown.run_until_cancelled(serve(&telegram, &handler)).await.unwrap_or(Ok(()));

    info!("Shutting down Bot Application...");
    handler.cancel_all().await;
    telegram.stop().await;
    knik_tools::cleanup_all().await;
    info!("Bot Application shutdown complete");
    served
}

/// Hands messages to the handler until polling fails.
async fn serve(telegram: &TelegramClient, handler: &Arc<MessageHandler>) -> Result<()> {
    telegram.register_commands(&commands::menu()).await;
    let (sender, mut messages) = mpsc::unbounded_channel();
    telegram.start(sender).await?;
    info!("Bot is now running (Telegram long polling)");
    info!("Press Ctrl+C to shutdown");

    let mut browser_cleanup = tokio::time::interval(BROWSER_CLEANUP_INTERVAL);
    loop {
        tokio::select! {
            message = messages.recv() => {
                handler.handle(message.ok_or_else(|| anyhow!("Telegram stopped delivering messages"))?);
            }
            // Closing a browser may take a while, and messages must not wait for it.
            _ = browser_cleanup.tick() => {
                tokio::spawn(browser::cleanup_idle(None));
            }
        }
    }
}
