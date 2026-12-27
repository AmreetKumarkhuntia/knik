//! The desktop app: the web frontend in a window, with the backend and the workflow scheduler in the same process.

// Release builds open no console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::time::Duration;

use anyhow::Result;
use tauri::{RunEvent, WebviewWindowBuilder, async_runtime};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Where the window's page comes from: the first on Windows, the second elsewhere.
const WINDOW_ORIGINS: &[&str] = &["http://tauri.localhost", "tauri://localhost"];

fn main() -> Result<()> {
    knik_core::config::load_env_files();
    knik_core::logging::init();

    // A port of its own, so it does not clash with a backend started separately. Bound before the window opens: the
    // page's first requests then wait for the server instead of failing.
    let listener = async_runtime::block_on(TcpListener::bind(("127.0.0.1", 0)))?;
    let api_url = format!("window.__KNIK_API_URL__ = 'http://{}'", listener.local_addr()?);

    let shutdown = CancellationToken::new();
    let mut services = Some(async_runtime::spawn(run_services(listener, shutdown.clone())));

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            WebviewWindowBuilder::from_config(app.handle(), &app.config().app.windows[0])?
                .initialization_script(api_url)
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())?
        .run(move |_, event| {
            if let RunEvent::Exit = event
                && let Some(services) = services.take()
            {
                shutdown.cancel();
                // Long enough for cancelled workflow runs to be recorded, never so long that the app seems to hang.
                let _ =
                    async_runtime::block_on(async { tokio::time::timeout(Duration::from_secs(15), services).await });
            }
        });
    Ok(())
}

/// Bring the schema up to date, since an installed app has no `knik migrate` to run. True when Postgres cannot be
/// reached, which the services log.
async fn migrate() -> bool {
    let Err(e) = knik_core::db::migrations::run().await else { return false };
    if !e.is_outage() {
        tracing::error!("Database not migrated: {e}");
    }
    e.is_outage()
}

async fn run_services(listener: TcpListener, shutdown: CancellationToken) {
    let mut unreachable = migrate().await;
    // Postgres may start after the app.
    let migrations = shutdown.run_until_cancelled(async {
        while unreachable {
            tokio::time::sleep(Duration::from_secs(30)).await;
            unreachable = migrate().await;
        }
    });
    let (api, worker, _) = tokio::join!(
        knik_backend::serve(listener, WINDOW_ORIGINS, shutdown.clone()),
        knik_worker::run(shutdown.clone()),
        migrations
    );
    for (name, result) in [("backend", api), ("scheduler", worker)] {
        if let Err(e) = result {
            tracing::error!("The {name} stopped: {e:#}");
        }
    }
    knik_core::db::close().await;
}
