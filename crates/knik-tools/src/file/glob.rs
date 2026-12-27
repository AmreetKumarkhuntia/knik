//! Finding the entries of a directory that match a glob pattern.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use regex::{Regex, RegexBuilder};

/// The entries below `root` (only its own ones unless `recursive`) that match, each with its path from `root`. Links to
/// directories are not followed, and directories below `root` that cannot be read are left out.
pub fn find(
    root: &Path,
    pattern: &str,
    recursive: bool,
) -> Result<impl Iterator<Item = (PathBuf, PathBuf)>, io::Error> {
    let pattern = compile(pattern, recursive).map_err(io::Error::other)?;
    let root = root.to_path_buf();
    let mut open = vec![fs::read_dir(&root)?];
    let entries = std::iter::from_fn(move || {
        while let Some(directory) = open.last_mut() {
            let Some(entry) = directory.next() else {
                open.pop();
                continue;
            };
            let Ok(entry) = entry else { continue };
            if recursive && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                open.extend(fs::read_dir(entry.path()));
            }
            return Some(entry.path());
        }
        None
    });
    Ok(entries.filter_map(move |path| {
        let relative = path.strip_prefix(&root).ok()?.to_path_buf();
        let names: Vec<_> = relative.iter().map(|name| name.to_string_lossy()).collect();
        pattern.is_match(&names.join("/")).then_some((path, relative))
    }))
}

/// The glob as a regex over a `/`-separated path: `*`, `?` and `[...]` stay within one name, `**` is any number of
/// directories. `any_depth` lets it start in any directory. Case counts, except on Windows.
fn compile(pattern: &str, any_depth: bool) -> Result<Regex, String> {
    let pattern = if cfg!(windows) { pattern.replace('\\', "/") } else { pattern.to_string() };
    if Path::new(&pattern).has_root() || Path::new(&pattern).is_absolute() {
        return Err("Non-relative patterns are unsupported".into());
    }
    const DIRECTORIES: &str = "(?:[^/]+/)*";
    let mut regex = String::from("^");
    if any_depth {
        regex.push_str(DIRECTORIES);
    }
    let mut parts = pattern.split('/').filter(|part| !part.is_empty() && *part != ".").peekable();
    while let Some(part) = parts.next() {
        match (part, parts.peek()) {
            ("**", Some(_)) => regex.push_str(DIRECTORIES),
            ("**", None) => regex.push_str(".+"),
            (name, following) => {
                push_name(name, &mut regex);
                if following.is_some() {
                    regex.push('/');
                }
            }
        }
    }
    regex.push('$');
    RegexBuilder::new(&regex)
        .case_insensitive(cfg!(windows))
        .dot_matches_new_line(true)
        .build()
        .map_err(|_| format!("Invalid glob pattern: {pattern}"))
}

fn push_name(mut name: &str, regex: &mut String) {
    while let Some(c) = name.chars().next() {
        name = &name[c.len_utf8()..];
        match (c, if c == '[' { character_set(name) } else { None }) {
            (_, Some((set, rest))) => {
                regex.push_str(&set);
                name = rest;
            }
            ('*', _) => regex.push_str("[^/]*"),
            ('?', _) => regex.push_str("[^/]"),
            _ => regex.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
}

/// The regex for the set `text` starts with (its `[` already taken) and what follows it. `None` when it is not closed.
fn character_set(text: &str) -> Option<(String, &str)> {
    let (negation, members) = text.strip_prefix('!').map_or(("", text), |members| ("^", members));
    // A `]` in first place is a member.
    let (end, _) = members.char_indices().skip(1).find(|(_, c)| *c == ']')?;
    let mut set = format!("[[{negation}");
    for c in members[..end].chars() {
        if c.is_ascii_punctuation() && c != '-' {
            set.push('\\');
        }
        set.push(c);
    }
    set.push_str("]&&[^/]]");
    Some((set, &members[end + 1..]))
}

#[cfg(test)]
mod tests {
    use super::compile;

    fn matches(pattern: &str, any_depth: bool, path: &str) -> bool {
        compile(pattern, any_depth).unwrap().is_match(path)
    }

    #[test]
    fn wildcards_stay_within_a_name() {
        assert!(matches("*.py", false, "app.py"));
        assert!(!matches("*.py", false, "app.pyc"));
        assert!(!matches("*.py", false, "src/app.py"));
        assert!(matches("*.py", true, "src/lib/app.py"));
        assert!(matches("src/*.p?", true, "a/src/app.py"));
        assert!(!matches("src/*.py", true, "src/lib/app.py"));
        assert!(matches("a+(b).txt", false, "a+(b).txt"));
        assert_eq!(matches("*.PY", false, "app.py"), cfg!(windows));
    }

    #[test]
    fn double_star_spans_directories() {
        for path in ["app.py", "a/app.py", "a/b/app.py"] {
            assert!(matches("**/*.py", false, path), "{path}");
        }
        assert!(matches("src/**/test_*", false, "src/test_a"));
        assert!(matches("src/**", false, "src/a/b"));
        assert!(!matches("src/**", false, "lib/a"));
    }

    #[test]
    fn character_sets() {
        assert!(matches("[a-c]1", false, "b1") && !matches("[a-c]1", false, "d1"));
        assert!(matches("[!a-c]1", false, "d1") && !matches("[!a-c]1", false, "b1"));
        assert!(!matches("a[!b]c", false, "a/c"));
        assert!(matches("[]-]x", false, "]x") && matches("[]-]x", false, "-x"));
        assert!(matches("[^&]x", false, "^x") && matches("[^&]x", false, "&x"));
        assert!(matches("[ab", false, "[ab"));
    }

    #[test]
    fn absolute_and_broken_patterns_are_errors() {
        assert_eq!(compile("/etc/*", true).unwrap_err(), "Non-relative patterns are unsupported");
        assert!(compile("[z-a]", true).is_err());
    }
}
