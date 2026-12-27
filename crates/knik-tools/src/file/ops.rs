//! The file tools themselves. They block, so they run on a blocking thread.

use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use tracing::warn;

use super::{encoding, glob};
use crate::args::Args;
use crate::registry::{error, no_implementation};
use crate::text::count_lines;

enum Failure {
    /// The call cannot be answered; the model reads the message as it is.
    Rejected(String),
    /// The work itself failed; the model also reads what was being done.
    Broken(String),
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Broken(e.to_string())
    }
}

type Outcome = Result<Value, Failure>;

pub fn run(tool: &str, args: &Args) -> Value {
    let (operation, doing): (fn(&Args) -> Outcome, &str) = match tool {
        "read_file" => (read_file, "reading file"),
        "list_directory" => (list_directory, "listing directory"),
        "search_in_files" => (search_in_files, "searching files"),
        "file_info" => (file_info, "getting file info"),
        "write_file" => (write_file, "writing file"),
        "append_to_file" => (append_to_file, "appending to file"),
        "find_in_file" => (find_in_file, "searching file"),
        "count_in_file" => (count_in_file, "counting in file"),
        _ => return no_implementation(tool),
    };
    match operation(args) {
        Ok(result) => result,
        Err(Failure::Rejected(message)) => error(message),
        Err(Failure::Broken(reason)) => error(format!("Error {doing}: {reason}")),
    }
}

fn read_file(args: &Args) -> Outcome {
    let path = existing_file(args.text("file_path"))?;
    let bytes = fs::read(&path)?;
    let text = encoding::decode(&bytes, args.text("encoding")).map_err(Failure::Broken)?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total = lines.len() as i64;

    let mut result = json!({
        "success": true,
        "file_path": absolute(&path)?,
        "content": text,
        "size_bytes": bytes.len(),
    });
    let (start_line, end_line) = (args.non_zero("start_line"), args.non_zero("end_line"));
    if start_line.is_none() && end_line.is_none() {
        result["lines"] = total.into();
        return Ok(result);
    }
    let (first, last) = (start_line.unwrap_or(1), end_line.unwrap_or(total));
    if first < 1 || first > total {
        return Err(Failure::Rejected(format!("Invalid start_line: {first} (file has {total} lines)")));
    }
    if last < first || last > total {
        return Err(Failure::Rejected(format!("Invalid end_line: {last} (must be between {first} and {total})")));
    }
    let wanted = &lines[first as usize - 1..last as usize];
    result["content"] = wanted.concat().into();
    result["start_line"] = first.into();
    result["end_line"] = last.into();
    result["lines_read"] = wanted.len().into();
    result["total_lines"] = total.into();
    Ok(result)
}

fn list_directory(args: &Args) -> Outcome {
    let root = existing_directory(args.text("directory_path"))?;
    let mut files = Vec::new();
    let mut directories = Vec::new();
    for (path, relative) in glob::find(&root, args.non_empty("pattern").unwrap_or("*"), args.flag("recursive"))? {
        let name = relative.display().to_string();
        match fs::metadata(&path) {
            Ok(info) if info.is_file() => {
                files.push(json!({"name": name, "size": info.len(), "modified": local_time(info.modified()?)}));
            }
            Ok(info) if info.is_dir() => directories.push(name),
            // A link to nothing, or neither a file nor a directory.
            _ => {}
        }
    }
    let (total_files, total_directories) = (files.len(), directories.len());
    Ok(json!({
        "success": true,
        "directory": absolute(&root)?,
        "files": files,
        "directories": directories,
        "total_files": total_files,
        "total_directories": total_directories,
    }))
}

fn search_in_files(args: &Args) -> Outcome {
    let root = existing_directory(args.text("directory_path"))?;
    let regex = matcher(args)?;
    let max_results = args.amount("max_results");
    let mut matches = Vec::new();
    let found = |matches: Vec<Value>, max_reached: bool| {
        let total = matches.len();
        Ok(json!({
            "success": true, "matches": matches, "total_matches": total, "max_results_reached": max_reached,
        }))
    };
    for (path, relative) in glob::find(&root, args.non_empty("file_pattern").unwrap_or("*"), true)? {
        if !path.is_file() {
            continue;
        }
        let skipped = |e: io::Error| warn!("search_in_files skipped {}: {e}", path.display());
        let lines = match lines(&path) {
            Ok(lines) => lines,
            Err(e) => {
                skipped(e);
                continue;
            }
        };
        for (number, line) in (1..).zip(lines) {
            let line = match line {
                Ok(line) => valid_text(&line),
                Err(e) => {
                    skipped(e);
                    break;
                }
            };
            if regex.is_match(&line) {
                let file = relative.display().to_string();
                matches.push(json!({"file": file, "line": number, "content": line.trim()}));
            }
            if matches.len() as u64 >= max_results {
                return found(matches, true);
            }
        }
    }
    found(matches, false)
}

fn file_info(args: &Args) -> Outcome {
    let path = to_path(args.text("path"));
    let info = metadata(&path, args.text("path"), "Path")?;
    let mut result = json!({
        "success": true,
        "path": absolute(&path)?,
        "name": path.file_name().unwrap_or_default().to_string_lossy(),
        "type": if info.is_file() { "file" } else { "directory" },
        "size_bytes": info.len(),
        "modified": local_time(info.modified()?),
        // Not every file system records it.
        "created": info.created().ok().map(local_time),
    });
    if info.is_file() {
        match count_text_lines(&path) {
            Ok(count) => result["lines"] = count.into(),
            Err(e) => warn!("file_info could not count the lines of {}: {e}", path.display()),
        }
    }
    Ok(result)
}

fn write_file(args: &Args) -> Outcome {
    let path = to_path(args.text("file_path"));
    let content = args.text("content");
    // Encoded before the file is touched, so a failure leaves what is there alone.
    let bytes = encoding::encode(content, args.text("encoding"), true).map_err(Failure::Broken)?;
    create_parent(&path)?;
    fs::write(&path, &bytes)?;
    Ok(json!({
        "success": true,
        "file_path": absolute(&path)?,
        "bytes_written": bytes.len(),
        "lines_written": count_lines(content),
    }))
}

fn append_to_file(args: &Args) -> Outcome {
    let path = to_path(args.text("file_path"));
    let starts_file = fs::metadata(&path).map_or(true, |info| info.len() == 0);
    let bytes = encoding::encode(args.text("content"), args.text("encoding"), starts_file).map_err(Failure::Broken)?;
    create_parent(&path)?;
    File::options().append(true).create(true).open(&path)?.write_all(&bytes)?;
    Ok(json!({"success": true, "file_path": absolute(&path)?, "bytes_written": bytes.len()}))
}

fn find_in_file(args: &Args) -> Outcome {
    let path = existing_file(args.text("file_path"))?;
    let regex = matcher(args)?;
    let lines: Vec<String> = lines(&path)?.map(|line| Ok(valid_text(&line?))).collect::<io::Result<_>>()?;
    let numbered = |range: Range<usize>| -> Vec<Value> {
        range.map(|i| json!({"line": i + 1, "content": lines[i].trim_end()})).collect()
    };
    let context = if args.flag("show_context") { args.amount("context_lines") as usize } else { 0 };

    let mut matches = Vec::new();
    let mut max_reached = false;
    for (i, line) in lines.iter().enumerate().filter(|(_, line)| regex.is_match(line)) {
        let mut found = json!({"line": i + 1, "content": line.trim_end()});
        if context > 0 {
            found["context_before"] = numbered(i.saturating_sub(context)..i).into();
            found["context_after"] = numbered(i + 1..(i + 1).saturating_add(context).min(lines.len())).into();
        }
        matches.push(found);
        if matches.len() as u64 >= args.amount("max_results") {
            max_reached = true;
            break;
        }
    }
    let total = matches.len();
    Ok(json!({
        "success": true,
        "file_path": absolute(&path)?,
        "pattern": args.text("pattern"),
        "matches": matches,
        "total_matches": total,
        "max_results_reached": max_reached,
    }))
}

fn count_in_file(args: &Args) -> Outcome {
    let path = existing_file(args.text("file_path"))?;
    let regex = matcher(args)?;
    let mut total = 0;
    let mut details = Vec::new();
    for (number, line) in (1..).zip(lines(&path)?) {
        let count = regex.find_iter(&valid_text(&line?)).count();
        if count > 0 {
            total += count;
            details.push(json!({"line": number, "count": count}));
        }
    }
    let lines_with_matches = details.len();
    details.truncate(50);
    Ok(json!({
        "success": true,
        "file_path": absolute(&path)?,
        "pattern": args.text("pattern"),
        "total_occurrences": total,
        "lines_with_matches": lines_with_matches,
        "line_details": details,
    }))
}

/// An empty path is the current directory.
fn to_path(path: &str) -> PathBuf {
    PathBuf::from(if path.is_empty() { "." } else { path })
}

fn existing_file(shown: &str) -> Result<PathBuf, Failure> {
    let path = to_path(shown);
    if !metadata(&path, shown, "File")?.is_file() {
        return Err(Failure::Rejected(format!("Path is not a file: {shown}")));
    }
    Ok(path)
}

fn existing_directory(shown: &str) -> Result<PathBuf, Failure> {
    let path = to_path(shown);
    if !metadata(&path, shown, "Directory")?.is_dir() {
        return Err(Failure::Rejected(format!("Path is not a directory: {shown}")));
    }
    Ok(path)
}

fn metadata(path: &Path, shown: &str, what: &str) -> Result<Metadata, Failure> {
    fs::metadata(path).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Failure::Rejected(format!("{what} not found: {shown}")),
        _ => e.into(),
    })
}

fn absolute(path: &Path) -> io::Result<String> {
    Ok(std::path::absolute(path)?.display().to_string())
}

fn create_parent(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
}

fn local_time(time: SystemTime) -> String {
    DateTime::<Local>::from(time).format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
}

fn matcher(args: &Args) -> Result<Regex, Failure> {
    let pattern = args.text("pattern");
    let pattern = if args.flag("is_regex") { pattern.to_string() } else { regex::escape(pattern) };
    RegexBuilder::new(&pattern)
        .case_insensitive(!args.flag("case_sensitive"))
        .build()
        .map_err(|e| Failure::Rejected(format!("Invalid regex pattern: {e}")))
}

/// The lines of a file without their breaks (`\n`, `\r\n` or `\r`), read as they are asked for.
fn lines(path: &Path) -> io::Result<impl Iterator<Item = io::Result<Vec<u8>>> + use<>> {
    Ok(BufReader::new(File::open(path)?).split(b'\n').flat_map(|chunk| match chunk {
        Ok(chunk) => {
            let chunk = chunk.strip_suffix(b"\r").unwrap_or(&chunk);
            chunk.split(|byte| *byte == b'\r').map(|line| Ok(line.to_vec())).collect()
        }
        Err(e) => vec![Err(e)],
    }))
}

/// The text without the bytes that are not UTF-8.
fn valid_text(bytes: &[u8]) -> String {
    bytes.utf8_chunks().map(|chunk| chunk.valid()).collect()
}

/// An error when the file is not UTF-8 text.
fn count_text_lines(path: &Path) -> io::Result<u64> {
    let mut count = 0;
    for line in lines(path)? {
        std::str::from_utf8(&line?).map_err(io::Error::other)?;
        count += 1;
    }
    Ok(count)
}
