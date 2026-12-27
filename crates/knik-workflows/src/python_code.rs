//! Runs the Python a workflow's author wrote in a function node, in a Python of its own.

use std::process::Stdio;

use serde_json::{Map, Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::OnceCell;

/// Reads `{"code", "params", "inputs"}` from stdin and writes `{"output"}` or `{"error"}` to the stdout it was started
/// with; what the code and its child processes print goes to stderr.
const WRAPPER: &str = r#"
import json, os, sys

reply = os.fdopen(os.dup(1), "w", encoding="utf-8")
try:
    os.dup2(2, 1)
except OSError:  # Knik has no stderr when it was started without a console.
    os.dup2(os.open(os.devnull, os.O_WRONLY), 1)
sys.stdout = sys.stderr
request = json.load(sys.stdin.buffer)
names = {**request["params"], "inputs": request["inputs"]}
try:
    exec(request["code"], names)
    text = json.dumps({"output": names.get("output", names.get("result"))}, default=str)
except BaseException as e:
    text = json.dumps({"error": str(e) or type(e).__name__})
reply.write(text)
reply.close()
"#;

const INTERPRETERS: &[&[&str]] =
    if cfg!(windows) { &[&["python"], &["python3"], &["py", "-3"]] } else { &[&["python"], &["python3"]] };

static INTERPRETER: OnceCell<&[&str]> = OnceCell::const_new();

/// The `output`, else the `result`, variable the code leaves behind. It sees each param and `inputs` as variables.
/// Dropping the future kills the process.
pub(crate) async fn run(code: &str, params: &Map<String, Value>, inputs: &Map<String, Value>) -> Result<Value, String> {
    let interpreter = INTERPRETER.get_or_try_init(find_interpreter).await?;
    let mut child = python(interpreter, WRAPPER)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start Python: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let request = json!({"code": code, "params": params, "inputs": inputs}).to_string();
        // It fails only when Python has already ended, which the missing reply reports.
        let _ = stdin.write_all(request.as_bytes()).await;
    }
    let done = child.wait_with_output().await.map_err(|e| format!("could not run Python: {e}"))?;
    if done.stdout.is_empty() {
        return Err(format!("Python ended without a result ({})", done.status));
    }
    let mut reply: Value =
        serde_json::from_slice(&done.stdout).map_err(|e| format!("the result is not valid JSON: {e}"))?;
    match reply.get("error") {
        Some(error) => Err(error.as_str().unwrap_or_default().to_string()),
        None => Ok(reply["output"].take()),
    }
}

fn python(interpreter: &[&str], script: &str) -> Command {
    let mut command = Command::new(interpreter[0]);
    command.args(&interpreter[1..]).args(["-c", script]).kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The first command on the PATH that is a Python 3. Windows has a `python` that only offers to install one.
async fn find_interpreter() -> Result<&'static [&'static str], String> {
    for interpreter in INTERPRETERS {
        let mut check = python(interpreter, "import sys; sys.exit(sys.version_info[0] != 3)");
        let status = check.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().await;
        if status.is_ok_and(|status| status.success()) {
            return Ok(interpreter);
        }
    }
    Err("Python is not installed: a node with code needs Python 3 on the PATH".into())
}

#[cfg(test)]
mod tests {
    use super::{find_interpreter, run};
    use serde_json::{Value, json};

    async fn python(code: &str) -> Result<Value, String> {
        let (params, inputs) = (json!({"n": 21}), json!({"input": {"name": "é"}}));
        run(code, params.as_object().unwrap(), inputs.as_object().unwrap()).await
    }

    #[tokio::test]
    async fn runs_code_with_its_params_and_inputs() {
        if find_interpreter().await.is_err() {
            eprintln!("skipped: Python is not installed");
            return;
        }
        assert_eq!(python("output = n * 2").await, Ok(json!(42)));
        assert_eq!(python("result = inputs['input']['name']").await, Ok(json!("é")));
        assert_eq!(python("x = 1").await, Ok(json!(null)));
        // A function sees the imports and names around it, and what is printed stays out of the result.
        let code = "import os\nprint('é')\nos.system('echo noise')\ndef f():\n    return [os.sep and n]\noutput = f()";
        assert_eq!(python(code).await, Ok(json!([21])));
        assert_eq!(python("import datetime\noutput = datetime.date(2026, 1, 2)").await, Ok(json!("2026-01-02")));

        assert_eq!(python("raise ValueError('boom')").await, Err("boom".into()));
        assert_eq!(python("import sys\nsys.exit()").await, Err("SystemExit".into()));
        assert!(python("output = (").await.unwrap_err().contains("never closed"));
        assert!(python("import os\nos._exit(3)").await.unwrap_err().starts_with("Python ended without a result"));
        assert!(python("output = float('nan')").await.unwrap_err().starts_with("the result is not valid JSON"));
    }
}
