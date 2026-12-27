use serde_json::Value;

/// The longest a command may run, in seconds.
pub const MAX_TIMEOUT: u64 = 30;

/// Run a shell command: `{"result", "stderr", "return_code", "duration_ms"}`, or `{"error"}` when it is blocked, times
/// out (`timeout` is capped at `MAX_TIMEOUT`) or cannot start.
#[allow(unused_variables)]
pub async fn run(command: &str, timeout: u64) -> Value {
    todo!()
}
