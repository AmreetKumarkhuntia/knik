//! File contents in the encoding a tool call names.

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};

/// The text, with every line break as `\n`.
pub fn decode(bytes: &[u8], name: &str) -> Result<String, String> {
    let encoding = find(name)?;
    // Any other mark stays in the text: switching to its encoding unasked would have the file written back in another.
    let (text, malformed) = if has_mark(name) {
        let (text, _, malformed) = encoding.decode(bytes);
        (text, malformed)
    } else {
        encoding.decode_without_bom_handling(bytes)
    };
    if malformed {
        return Err(format!("'{name}' codec can't decode the file, it is binary or in another encoding"));
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// The bytes to write for `text`, with the platform's line breaks and, at the start of a file, the byte order mark.
pub fn encode(text: &str, name: &str, starts_file: bool) -> Result<Vec<u8>, String> {
    let encoding = find(name)?;
    let mark = if starts_file && has_mark(name) { "\u{feff}" } else { "" };
    let mut text = format!("{mark}{text}");
    if cfg!(windows) {
        text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    // encoding_rs only reads UTF-16.
    if encoding == UTF_16LE {
        return Ok(text.encode_utf16().flat_map(u16::to_le_bytes).collect());
    }
    if encoding == UTF_16BE {
        return Ok(text.encode_utf16().flat_map(u16::to_be_bytes).collect());
    }
    let (bytes, _, unmappable) = encoding.encode(&text);
    if unmappable {
        return Err(format!("'{name}' codec can't encode every character of the content"));
    }
    Ok(bytes.into_owned())
}

fn find(name: &str) -> Result<&'static Encoding, String> {
    let label = label(name);
    // Python's spellings that are not web labels.
    let label = match label.as_str() {
        "utf-8-sig" => "utf-8",
        "utf-16-le" => "utf-16le",
        "utf-16-be" => "utf-16be",
        "latin-1" => "latin1",
        other => other,
    };
    Encoding::for_label_no_replacement(label.as_bytes()).ok_or_else(|| format!("unknown encoding: {name}"))
}

/// Whether files in the encoding start with a byte order mark that is not part of the text.
fn has_mark(name: &str) -> bool {
    matches!(label(name).as_str(), "utf-16" | "utf-8-sig")
}

fn label(name: &str) -> String {
    name.trim().to_lowercase().replace('_', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for name in ["utf-8", "UTF8", "utf_8_sig", "latin-1", "ISO-8859-1", "cp1252", "utf-16", "utf-16-be"] {
            assert_eq!(decode(&encode("café", name, true).unwrap(), name).unwrap(), "café", "{name}");
        }
        assert_eq!(decode(&encode("日本", "shift_jis", true).unwrap(), "shift_jis").unwrap(), "日本");
        assert_eq!(encode("é", "latin-1", true).unwrap(), [0xe9]);
        assert_eq!(encode("a", "utf-16", true).unwrap(), [0xff, 0xfe, b'a', 0]);
        assert_eq!(encode("a", "utf-16", false).unwrap(), [b'a', 0]);
    }

    #[test]
    fn byte_order_marks() {
        assert_eq!(decode(b"\xfe\xff\0a", "utf-16").unwrap(), "a");
        assert_eq!(decode(b"\xef\xbb\xbfa", "utf-8-sig").unwrap(), "a");
        assert_eq!(decode(b"\xef\xbb\xbfa", "utf-8").unwrap(), "\u{feff}a");
        assert!(decode(b"\xff\xfea\0", "utf-8").is_err());
    }

    #[test]
    fn line_breaks() {
        assert_eq!(decode(b"a\r\nb\rc\n", "utf-8").unwrap(), "a\nb\nc\n");
        let expected: &[u8] = if cfg!(windows) { b"a\r\nb\r\n" } else { b"a\r\nb\n" };
        assert_eq!(encode("a\r\nb\n", "utf-8", true).unwrap(), expected);
    }

    #[test]
    fn what_does_not_fit_is_an_error() {
        assert!(decode(b"\x80\x81", "utf-8").unwrap_err().contains("can't decode"));
        assert!(encode("日", "latin-1", true).unwrap_err().contains("can't encode"));
        assert_eq!(encode("a", "bogus", true).unwrap_err(), "unknown encoding: bogus");
    }
}
