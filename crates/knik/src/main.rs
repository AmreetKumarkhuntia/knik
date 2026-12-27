//! The launcher: runs one of the apps, or the database migrations.

use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use knik_core::{config, db, logging};
use tokio_util::sync::CancellationToken;

/// Knik - AI assistant with voice, workflows and a messaging bot
#[derive(Debug, Parser)]
#[command(name = "knik", version, args_conflicts_with_subcommands = true)]
struct Cli {
    /// Process to run
    #[arg(long, value_enum, default_value_t = Mode::Backend)]
    mode: Mode,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
enum Mode {
    /// The web API
    Backend,
    /// The Telegram bot
    Bot,
    /// The workflow scheduler
    // "cron" is the historical name of the worker mode.
    #[value(alias = "cron")]
    Worker,
    /// Interactive terminal chat
    Console,
}

#[derive(Clone, Copy, Debug, PartialEq, Subcommand)]
enum Command {
    /// Apply the database migrations that have not run yet
    Migrate,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    config::load_env_files();
    let chatting = cli.command.is_none() && cli.mode == Mode::Console;
    if chatting && std::env::var_os("KNIK_LOG_LEVEL").is_none() {
        // Logs go to the terminal the chat is in. SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("KNIK_LOG_LEVEL", "WARNING") };
    }
    logging::init();

    let result = match tokio::runtime::Runtime::new() {
        Ok(runtime) => {
            let result = runtime.block_on(run(&cli));
            // Bounded, so a blocking call that is stuck cannot keep the process alive.
            runtime.shutdown_timeout(Duration::from_secs(5));
            result
        }
        Err(e) => Err(e.into()),
    };
    let Err(e) = result else {
        return ExitCode::SUCCESS;
    };
    // Not logged: logging may be off, and this is why the process stopped.
    match cli.command {
        Some(Command::Migrate) => eprintln!("The migration failed: {e:#}"),
        None => eprintln!("The {} app stopped with an error: {e:#}", format!("{:?}", cli.mode).to_lowercase()),
    }
    ExitCode::FAILURE
}

async fn run(cli: &Cli) -> Result<()> {
    let result = match (cli.command, cli.mode) {
        (Some(Command::Migrate), _) => migrate().await,
        (None, Mode::Backend) => knik_backend::run(shutdown_on_signal()).await,
        (None, Mode::Bot) => knik_bot::run(shutdown_on_signal()).await,
        (None, Mode::Worker) => knik_worker::run(shutdown_on_signal()).await,
        // The console handles Ctrl+C itself, as a way to leave the chat.
        (None, Mode::Console) => knik_console::run().await,
    };
    db::close().await;
    result
}

async fn migrate() -> Result<()> {
    let applied = db::migrations::run().await?;
    for name in &applied {
        println!("  apply  {name}");
    }
    println!("Done: {} applied.", applied.len());
    Ok(())
}

/// A token cancelled by Ctrl+C, and by SIGTERM on Unix.
fn shutdown_on_signal() -> CancellationToken {
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    tokio::spawn(async move {
        match stop_signal().await {
            Ok(()) => token.cancel(),
            Err(e) => eprintln!("Cannot listen for Ctrl+C, stop the process another way: {e}"),
        }
    });
    shutdown
}

#[cfg(unix)]
async fn stop_signal() -> std::io::Result<()> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn stop_signal() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<(Mode, Option<Command>), clap::Error> {
        Cli::try_parse_from([&["knik"], args].concat()).map(|cli| (cli.mode, cli.command))
    }

    #[test]
    fn the_command_line_selects_an_app_or_the_migrations() {
        assert_eq!(parse(&[]).unwrap(), (Mode::Backend, None));
        assert_eq!(parse(&["--mode", "bot"]).unwrap(), (Mode::Bot, None));
        assert_eq!(parse(&["--mode", "cron"]).unwrap(), (Mode::Worker, None));
        assert_eq!(parse(&["--mode=console"]).unwrap(), (Mode::Console, None));
        assert_eq!(parse(&["migrate"]).unwrap().1, Some(Command::Migrate));
        assert!(parse(&["--mode", "web"]).is_err());
        assert!(parse(&["--mode", "bot", "migrate"]).is_err());
    }
}
