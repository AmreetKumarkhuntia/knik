//! The file tools called through a registry, in a temporary directory.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use knik_ai::ToolProvider;
use serde_json::{Value, json};

use crate::{ToolRegistry, create_tool_registry};

/// A directory of its own for one test, removed when dropped, and a registry to call the tools through.
struct Sandbox(PathBuf, Arc<ToolRegistry>);

impl Sandbox {
    fn new(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("knik-tools-{}-{test}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        Sandbox(root, create_tool_registry(None, &HashSet::new()))
    }

    fn path(&self, name: &str) -> String {
        std::path::absolute(self.0.join(name)).unwrap().display().to_string()
    }

    fn file(&self, name: &str, content: impl AsRef<[u8]>) -> String {
        fs::create_dir_all(self.0.join(name).parent().unwrap()).unwrap();
        fs::write(self.0.join(name), content).unwrap();
        self.path(name)
    }

    async fn call(&self, tool: &str, args: Value) -> Value {
        self.1.execute(tool, args.as_object().unwrap().clone()).await
    }

    async fn error(&self, tool: &str, args: Value) -> String {
        self.call(tool, args).await["error"].as_str().unwrap().to_string()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sorted(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut names: Vec<_> = names.into_iter().map(|name| name.replace('\\', "/")).collect();
    names.sort();
    names
}

fn texts(items: &Value, field: &str) -> Vec<String> {
    sorted(items.as_array().unwrap().iter().map(|item| item[field].as_str().unwrap().to_string()))
}

#[tokio::test]
async fn reads_a_file_or_some_of_its_lines() {
    let sandbox = Sandbox::new("read");
    let path = sandbox.file("a.txt", "one\r\ntwo\nthree");
    let whole = sandbox.call("read_file", json!({"file_path": path})).await;
    assert_eq!(
        whole,
        json!({
            "success": true, "file_path": path, "content": "one\ntwo\nthree", "size_bytes": 14, "lines": 3,
        })
    );
    let part = sandbox.call("read_file", json!({"file_path": path, "start_line": "2", "end_line": 2})).await;
    assert_eq!(
        part,
        json!({
            "success": true, "file_path": path, "content": "two\n", "size_bytes": 14, "start_line": 2, "end_line": 2,
            "lines_read": 1, "total_lines": 3,
        })
    );
    let rest = sandbox.call("read_file", json!({"file_path": path, "start_line": 2})).await;
    assert_eq!((&rest["content"], &rest["end_line"]), (&json!("two\nthree"), &json!(3)));

    for (range, message) in [
        (json!({"start_line": 9}), "Invalid start_line: 9 (file has 3 lines)"),
        (json!({"start_line": -1}), "Invalid start_line: -1 (file has 3 lines)"),
        (json!({"start_line": 2, "end_line": 1}), "Invalid end_line: 1 (must be between 2 and 3)"),
        (json!({"end_line": 4}), "Invalid end_line: 4 (must be between 1 and 3)"),
    ] {
        let mut args = range;
        args["file_path"] = path.clone().into();
        assert_eq!(sandbox.error("read_file", args).await, message);
    }
    let empty = sandbox.file("empty.txt", "");
    assert_eq!(sandbox.call("read_file", json!({"file_path": empty})).await["lines"], 0);
}

#[tokio::test]
async fn says_what_is_wrong_with_a_path_or_a_file() {
    let sandbox = Sandbox::new("wrong");
    let (missing, here) = (sandbox.path("missing"), sandbox.path(""));
    let binary = sandbox.file("binary", b"\x80\x81\xff");
    for (tool, args, message) in [
        ("read_file", json!({"file_path": missing}), format!("File not found: {missing}")),
        ("find_in_file", json!({"file_path": here, "pattern": "x"}), format!("Path is not a file: {here}")),
        ("list_directory", json!({"directory_path": missing}), format!("Directory not found: {missing}")),
        ("list_directory", json!({"directory_path": binary}), format!("Path is not a directory: {binary}")),
        ("file_info", json!({"path": missing}), format!("Path not found: {missing}")),
    ] {
        assert_eq!(sandbox.error(tool, args).await, message);
    }
    let error = sandbox.error("read_file", json!({"file_path": binary})).await;
    assert!(error.starts_with("Error reading file: 'utf-8' codec can't decode"), "{error}");
    let latin = sandbox.call("read_file", json!({"file_path": binary, "encoding": "latin-1"})).await;
    assert_eq!(latin["success"], true);

    let info = sandbox.call("file_info", json!({"path": binary})).await;
    assert_eq!((&info["type"], &info["name"], &info["size_bytes"]), (&json!("file"), &json!("binary"), &json!(3)));
    assert!(info.get("lines").is_none());
    let info = sandbox.call("file_info", json!({"path": sandbox.file("t", "a\rb\r\nc")})).await;
    assert_eq!(info["lines"], 3);
    assert_eq!(sandbox.call("file_info", json!({"path": here})).await["type"], "directory");
}

#[tokio::test]
async fn lists_directories() {
    let sandbox = Sandbox::new("list");
    for name in ["a.py", "b.md", "sub/c.py", "sub/deep/d.py"] {
        sandbox.file(name, "x");
    }
    let root = sandbox.path("");
    let flat = sandbox.call("list_directory", json!({"directory_path": root})).await;
    assert_eq!(texts(&flat["files"], "name"), ["a.py", "b.md"]);
    assert_eq!((&flat["directories"], &flat["total_files"]), (&json!(["sub"]), &json!(2)));
    let python = sandbox.call("list_directory", json!({"directory_path": root, "pattern": "**/*.py"})).await;
    assert_eq!(texts(&python["files"], "name"), ["a.py"]);
    for pattern in ["*.py", "**/*.py"] {
        let args = json!({"directory_path": root, "recursive": true, "pattern": pattern});
        let nested = sandbox.call("list_directory", args).await;
        assert_eq!(texts(&nested["files"], "name"), ["a.py", "sub/c.py", "sub/deep/d.py"]);
    }
    let all = sandbox.call("list_directory", json!({"directory_path": root, "recursive": true})).await;
    assert_eq!((&all["total_files"], &all["total_directories"]), (&json!(4), &json!(2)));
    let absolute = json!({"directory_path": root, "pattern": "/etc/*"});
    let message = "Error listing directory: Non-relative patterns are unsupported";
    assert_eq!(sandbox.error("list_directory", absolute).await, message);
}

#[tokio::test]
async fn searches_directories() {
    let sandbox = Sandbox::new("search");
    sandbox.file("a.txt", "Hello world\n  hello 123  \nnothing\n");
    sandbox.file("sub/b.py", b"hello \xff456\n");
    let root = sandbox.path("");
    let search = async |extra: Value| {
        let mut args = extra;
        args["directory_path"] = root.clone().into();
        sandbox.call("search_in_files", args).await
    };
    let plain = search(json!({"pattern": "hello"})).await;
    assert_eq!(texts(&plain["matches"], "content"), ["hello 123", "hello 456"]);
    assert_eq!(plain["max_results_reached"], false);
    let python = search(json!({"pattern": "hello", "file_pattern": "*.py"})).await;
    assert_eq!(texts(&python["matches"], "file"), ["sub/b.py"]);
    assert_eq!(search(json!({"pattern": "HELLO", "case_sensitive": false})).await["total_matches"], 3);
    assert_eq!(search(json!({"pattern": r"\d{3}$", "is_regex": true})).await["total_matches"], 1);
    assert_eq!(search(json!({"pattern": r"\d", "is_regex": false})).await["total_matches"], 0);
    let limited = search(json!({"pattern": "l", "max_results": 1})).await;
    assert_eq!((&limited["total_matches"], &limited["max_results_reached"]), (&json!(1), &json!(true)));
    let broken = search(json!({"pattern": "[bad", "is_regex": true})).await;
    assert!(broken["error"].as_str().unwrap().starts_with("Invalid regex pattern: "));
}

#[tokio::test]
async fn finds_and_counts_in_one_file() {
    let sandbox = Sandbox::new("find");
    let path = sandbox.file("a.txt", "a\nb\nX X\nd\nx");
    let args = json!({
        "file_path": path, "pattern": "x", "case_sensitive": false, "show_context": true, "context_lines": 1,
    });
    let found = sandbox.call("find_in_file", args).await;
    assert_eq!(
        found["matches"],
        json!([
            {"line": 3, "content": "X X", "context_before": [{"line": 2, "content": "b"}],
             "context_after": [{"line": 4, "content": "d"}]},
            {"line": 5, "content": "x", "context_before": [{"line": 4, "content": "d"}], "context_after": []},
        ])
    );
    let first = sandbox.call("find_in_file", json!({"file_path": path, "pattern": "", "max_results": 1})).await;
    assert_eq!((&first["total_matches"], &first["max_results_reached"]), (&json!(1), &json!(true)));

    let args = json!({"file_path": path, "pattern": "x", "case_sensitive": false});
    assert_eq!(
        sandbox.call("count_in_file", args).await,
        json!({
            "success": true, "file_path": path, "pattern": "x", "total_occurrences": 3, "lines_with_matches": 2,
            "line_details": [{"line": 3, "count": 2}, {"line": 5, "count": 1}],
        })
    );
    let many = sandbox.file("many.txt", "m\n".repeat(60));
    let counted = sandbox.call("count_in_file", json!({"file_path": many, "pattern": "m"})).await;
    assert_eq!((&counted["lines_with_matches"], counted["line_details"].as_array().unwrap().len()), (&json!(60), 50));
}

#[tokio::test]
async fn writes_and_appends() {
    let sandbox = Sandbox::new("write");
    let path = sandbox.path("new/deep/a.txt");
    let written = sandbox.call("write_file", json!({"file_path": path, "content": "é\nb"})).await;
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    assert_eq!(
        written,
        json!({
            "success": true, "file_path": path, "bytes_written": 3 + newline.len(), "lines_written": 2,
        })
    );
    let appended = sandbox.call("append_to_file", json!({"file_path": path, "content": "c"})).await;
    assert_eq!(appended, json!({"success": true, "file_path": path, "bytes_written": 1}));
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("é{newline}bc"));

    // A failed write leaves the file as it was.
    for (content, encoding) in [("x", "bogus"), ("日", "latin-1")] {
        let args = json!({"file_path": path, "content": content, "encoding": encoding});
        assert!(sandbox.error("write_file", args).await.starts_with("Error writing file: "));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("é{newline}bc"));
    let created = sandbox.path("made/by/append.txt");
    sandbox.call("append_to_file", json!({"file_path": created, "content": "x"})).await;
    assert_eq!(fs::read_to_string(created).unwrap(), "x");
}
