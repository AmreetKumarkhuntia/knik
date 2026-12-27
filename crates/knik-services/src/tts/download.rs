use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use reqwest::StatusCode;

/// A fixed revision, so the files cannot change under an installed app.
const REPOSITORY: &str =
    "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231";

/// The path of a file of the voice model, downloaded on first use. Blocks.
pub fn model_file(name: &str) -> Result<PathBuf> {
    let folder = knik_core::config::knik_dir().join("models/kokoro");
    // One message, because callers show only the outermost one.
    fetch(REPOSITORY, name, &folder).map_err(|e| anyhow!("Cannot get {name} of the Kokoro voice model: {e:#}"))
}

fn fetch(repository: &str, name: &str, folder: &Path) -> Result<PathBuf> {
    let path = folder.join(name);
    if path.exists() {
        return Ok(path);
    }
    fs::create_dir_all(path.parent().unwrap_or(folder))?;

    // Another Knik process may be downloading the same file: wait for it instead of doing it twice.
    let lock = File::create(folder.join("download.lock"))?;
    lock.lock()?;
    if path.exists() {
        return Ok(path);
    }

    tracing::info!("Downloading {name} of the Kokoro voice model (first use only)...");
    let mut response = reqwest::blocking::get(format!("{repository}/{name}"))
        .context("the download failed, check the internet connection")?;
    match response.status() {
        StatusCode::NOT_FOUND => bail!("the model has no such file"),
        status if !status.is_success() => bail!("the download failed with HTTP {status}"),
        _ => {}
    }
    let partial = path.with_extension("part");
    let mut file = File::create(&partial)?;
    io::copy(&mut response, &mut file).context("the download was interrupted")?;
    file.sync_all()?;
    drop(file);
    fs::rename(&partial, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn a_file_appears_only_when_it_is_complete() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let repository = format!("http://{}", listener.local_addr().unwrap());
        // The second answer stops before its end.
        let answers = ["404 X\r\ncontent-length: 0\r\n\r\n", "200 X\r\ncontent-length: 9\r\n\r\nabc"];
        let last = "200 X\r\ncontent-length: 3\r\n\r\nabc";
        std::thread::spawn(move || {
            for answer in answers.into_iter().chain([last]) {
                let (mut socket, _) = listener.accept().unwrap();
                let _ = socket.read(&mut [0; 4096]).unwrap();
                socket.write_all(format!("HTTP/1.1 {answer}").as_bytes()).unwrap();
            }
        });
        let folder = std::env::temp_dir().join(format!("knik-download-{}", std::process::id()));

        let missing = fetch(&repository, "voices/x.bin", &folder).unwrap_err();
        assert_eq!(missing.to_string(), "the model has no such file");
        assert!(fetch(&repository, "voices/x.bin", &folder).is_err());
        assert!(!folder.join("voices/x.bin").exists());
        let path = fetch(&repository, "voices/x.bin", &folder).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        // Now that it is there, nothing is downloaded.
        assert_eq!(fetch("http://127.0.0.1:1", "voices/x.bin", &folder).unwrap(), path);
        fs::remove_dir_all(folder).unwrap();
    }
}
