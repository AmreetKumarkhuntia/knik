use std::io;
use std::process::{ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::process::{Child, Command};

/// The longest a command may run, in seconds.
pub const MAX_TIMEOUT: u64 = 30;

const BLOCKED_COMMANDS: &[&str] = &["rm -rf", "mkfs", "dd if=", ":(){", "fork", ">(", "sudo rm"];

/// Run a shell command: `{"result", "stderr", "return_code", "duration_ms"}`, or `{"error"}` when it is blocked, times
/// out (`timeout` is capped at `MAX_TIMEOUT`) or cannot start.
pub async fn run(command: &str, timeout: u64) -> Value {
    let lowercase = command.to_lowercase();
    if let Some(blocked) = BLOCKED_COMMANDS.iter().find(|blocked| lowercase.contains(**blocked)) {
        let error = format!("Command blocked for safety reasons. Cannot execute commands containing '{blocked}'");
        return json!({ "error": error });
    }

    let timeout = timeout.min(MAX_TIMEOUT);
    let started = Instant::now();
    match tokio::time::timeout(Duration::from_secs(timeout), output(command)).await {
        Ok(Ok(output)) => json!({
            "result": String::from_utf8_lossy(&output.stdout).trim(),
            "stderr": String::from_utf8_lossy(&output.stderr).trim(),
            "return_code": return_code(output.status),
            "duration_ms": started.elapsed().as_millis() as u64,
        }),
        Ok(Err(e)) => json!({ "error": format!("Shell command failed: {e}") }),
        Err(_) => json!({ "error": format!("Command timed out after {timeout}s: {command}") }),
    }
}

/// Dropping the future before it is done kills the command.
async fn output(command: &str) -> io::Result<Output> {
    let child =
        shell(command).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
    let mut tree = ProcessTree::of(&child)?;
    let output = child.wait_with_output().await?;
    tree.finished = true;
    Ok(output)
}

#[cfg(windows)]
fn shell(command: &str) -> Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut shell = Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
    // cmd has its own quoting rules, so the command must reach it unescaped.
    shell.raw_arg(format!("/c \"{command}\"")).creation_flags(CREATE_NO_WINDOW);
    shell
}

#[cfg(unix)]
fn shell(command: &str) -> Command {
    let mut shell = Command::new("/bin/sh");
    shell.arg("-c").arg(command).process_group(0);
    shell
}

#[cfg(windows)]
fn return_code(status: ExitStatus) -> Option<i64> {
    // Windows codes are unsigned; a crash such as 0xC0000005 must not turn negative.
    status.code().map(|code| i64::from(code as u32))
}

#[cfg(unix)]
fn return_code(status: ExitStatus) -> Option<i64> {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|signal| -signal)).map(i64::from)
}

/// The shell and everything it starts, killed on drop unless `finished`.
struct ProcessTree {
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
    #[cfg(unix)]
    group: i32,
    finished: bool,
}

#[cfg(windows)]
impl ProcessTree {
    fn of(child: &Child) -> io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};

        // SAFETY: both arguments may be null; the handle is checked before it is owned.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `job` is a valid handle nothing else owns.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        if let Some(process) = child.raw_handle() {
            // SAFETY: both handles are open for the whole call.
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } == 0 {
                // Usually the shell has ended already, and there is nothing left to kill.
                tracing::debug!("Shell command is not in a job: {}", io::Error::last_os_error());
            }
        }
        Ok(ProcessTree { job, finished: false })
    }

    fn kill(&self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        // SAFETY: the job handle is open as long as `self`.
        unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
    }
}

#[cfg(unix)]
impl ProcessTree {
    fn of(child: &Child) -> io::Result<Self> {
        let group = child.id().and_then(|pid| i32::try_from(pid).ok()).filter(|pid| *pid > 1);
        let group = group.ok_or_else(|| io::Error::other("the shell has no process id"))?;
        Ok(ProcessTree { group, finished: false })
    }

    fn kill(&self) {
        // SAFETY: kill has no memory effects; the negative id addresses the shell's own process group.
        unsafe { libc::kill(-self.group, libc::SIGKILL) };
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        if !self.finished {
            self.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reports_output_and_exit_code() {
        let result = run("echo out& echo err 1>&2& exit 3", 10).await;
        assert_eq!(result["result"], "out");
        assert_eq!(result["stderr"], "err");
        assert_eq!(result["return_code"], 3);
        assert!(result["duration_ms"].is_u64());
        assert_eq!(run("echo \"a b\"", 10).await["result"].as_str().map(|out| out.trim_matches('"')), Some("a b"));
    }

    #[tokio::test]
    async fn blocks_dangerous_commands_in_any_case() {
        let result = run("echo hi && RM -RF /tmp/x", 10).await;
        let expected = "Command blocked for safety reasons. Cannot execute commands containing 'rm -rf'";
        assert_eq!(result, json!({ "error": expected }));
    }

    #[tokio::test]
    async fn a_timeout_kills_what_the_shell_started_in_the_background() {
        let marker = std::env::temp_dir().join(format!("knik-shell-{}", std::process::id()));
        let path = marker.display();
        // The shell itself exits at once; the background process holds the pipes and would write the marker.
        let command = if cfg!(windows) {
            format!("start /b cmd /c \"ping -n 4 127.0.0.1 >nul & echo late>\"{path}\"\"")
        } else {
            format!("(sleep 3; echo late > '{path}') &")
        };

        let started = Instant::now();
        let result = run(&command, 1).await;

        assert_eq!(result, json!({ "error": format!("Command timed out after 1s: {command}") }));
        assert!(started.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!marker.exists());
    }
}
