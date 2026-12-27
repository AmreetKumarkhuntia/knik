//! Speech with the Kokoro model.

mod download;
mod kokoro;
mod phonemes;
mod speaker;

use std::io::Cursor;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use anyhow::Result;
use hound::{SampleFormat, WavSpec, WavWriter};
use knik_core::config::SAMPLE_RATE;
use regex::Regex;

pub use kokoro::Kokoro;
pub use speaker::Speaker;

/// Links, emoji and other symbols, and Markdown markup: nothing a voice can say.
static SILENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https?://\S+|[\u{2600}-\u{27BF}\u{10000}-\u{10FFFF}]|[*_`#~>\[\]()]").expect("the pattern is valid")
});

/// Mono samples as a 16-bit WAV file.
pub fn wav(samples: &[f32]) -> Result<Vec<u8>> {
    let spec = WavSpec { channels: 1, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: SampleFormat::Int };
    let mut file = Cursor::new(Vec::new());
    let mut writer = WavWriter::new(&mut file, spec)?;
    for sample in samples {
        writer.write_sample((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16)?;
    }
    writer.finalize()?;
    Ok(file.into_inner())
}

/// Whether the text has anything to say once markup and symbols are gone.
pub fn is_speakable(text: &str) -> bool {
    speakable_text(text).chars().any(char::is_alphanumeric)
}

/// The text without links, emoji and Markdown markup, on one line.
fn speakable_text(text: &str) -> String {
    SILENT.replace_all(text, "").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The voice and the model stay usable after a panic in another thread.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_links_and_emoji_are_not_spoken() {
        let text = "# **Hello**\n\nsee [docs](https://example.com/a?b=c) \u{1F600}\u{2728} `now`";
        assert_eq!(speakable_text(text), "Hello see docs now");
        assert!(is_speakable("**Hi**") && is_speakable("42") && is_speakable("привет"));
        for silent in ["", "**", " ...!? ", "https://example.com", "\u{1F600}", "___"] {
            assert!(!is_speakable(silent), "{silent:?}");
        }
    }

    #[test]
    fn wav_is_16_bit_mono_and_clips() {
        let file = wav(&[0.0, 0.5, -2.0, 2.0]).unwrap();
        let reader = hound::WavReader::new(Cursor::new(file)).unwrap();
        assert_eq!((reader.spec().channels, reader.spec().sample_rate), (1, SAMPLE_RATE));
        let samples: Vec<i16> = reader.into_samples().map(Result::unwrap).collect();
        assert_eq!(samples, [0, 16384, -32767, 32767]);
    }
}
