//! Log output for every app. Code logs with the `tracing` macros; `init()` decides what reaches the terminal.

use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::time::ChronoLocal;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::config::{env_bool, env_or};

/// Set up logging from KNIK_LOG_LEVEL, KNIK_SHOW_LOGS and KNIK_USE_COLORS. Call it once, after loading `.env`.
pub fn init() {
    if !env_bool("KNIK_SHOW_LOGS", true) {
        return;
    }
    let level = match env_or("KNIK_LOG_LEVEL", "INFO").to_uppercase().as_str() {
        "DEBUG" => LevelFilter::DEBUG,
        "WARNING" => LevelFilter::WARN,
        "ERROR" | "CRITICAL" => LevelFilter::ERROR,
        "SILENT" => LevelFilter::OFF,
        _ => LevelFilter::INFO,
    };
    let format = tracing_subscriber::fmt::layer()
        .with_timer(ChronoLocal::new("%H:%M:%S".into()))
        .with_ansi(env_bool("KNIK_USE_COLORS", true))
        .with_target(false)
        .with_file(true)
        .with_line_number(true);
    // Dependencies log their internals at info and debug; only their warnings matter here. Every Knik crate is
    // named knik or knik_*, and a target matches by prefix.
    let targets = Targets::new().with_default(level.min(LevelFilter::WARN)).with_target("knik", level);
    tracing_subscriber::registry().with(format).with(targets).init();
}
