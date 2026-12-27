use std::num::NonZero;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use knik_core::config::SAMPLE_RATE;
use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, Player};

use super::Kokoro;

const MONO: NonZero<u16> = NonZero::new(1).unwrap();
const RATE: NonZero<u32> = NonZero::new(SAMPLE_RATE).unwrap();

/// Speaks queued text on the default audio device, in order, on background threads.
pub struct Speaker {
    kokoro: Arc<Kokoro>,
    texts: Sender<(String, Unspoken)>,
    unspoken: Unspoken,
}

/// Each queued text holds a clone until it is spoken or has failed, so the count says how many are left.
type Unspoken = Arc<()>;

impl Speaker {
    pub fn start(voice: &str) -> Arc<Self> {
        tracing::info!("Starting async TTS processing...");
        let kokoro = Arc::new(Kokoro::new(voice));
        let model = kokoro.clone();
        // Not fatal: every text tries again.
        let load = move || {
            if let Err(e) = model.load() {
                tracing::error!("Kokoro TTS model failed to load: {e:#}");
            }
        };
        let model = kokoro.clone();
        Arc::new(Self::with(kokoro, load, move |text| model.generate(text), play))
    }

    fn with(
        kokoro: Arc<Kokoro>,
        load: impl FnOnce() + Send + 'static,
        generate: impl Fn(&str) -> Result<Vec<f32>> + Send + 'static,
        play: impl Fn(Vec<f32>) -> Result<()> + Send + 'static,
    ) -> Self {
        let (texts, queued_texts) = channel::<(String, Unspoken)>();
        let (audio, queued_audio) = channel();
        thread::spawn(move || {
            load();
            generate_all(queued_texts, audio, generate);
        });
        thread::spawn(move || play_all(queued_audio, play));
        Speaker { kokoro, texts, unspoken: Unspoken::default() }
    }

    pub fn say(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        match self.texts.send((text.to_string(), self.unspoken.clone())) {
            Ok(()) => tracing::info!("Text added to queue"),
            Err(_) => tracing::error!("Text not spoken: the TTS thread has stopped"),
        }
    }

    pub fn set_voice(&self, voice: &str) {
        self.kokoro.set_voice(voice);
    }

    /// Whether everything queued has been spoken.
    pub fn is_idle(&self) -> bool {
        Arc::strong_count(&self.unspoken) == 1
    }
}

fn generate_all(
    texts: Receiver<(String, Unspoken)>,
    audio: Sender<(Vec<f32>, Unspoken)>,
    generate: impl Fn(&str) -> Result<Vec<f32>>,
) {
    for (text, unspoken) in texts {
        match generate(&text) {
            Ok(samples) => {
                if audio.send((samples, unspoken)).is_err() {
                    return;
                }
            }
            Err(e) => tracing::error!("Error processing text: {e:#}"),
        }
    }
}

fn play_all(audio: Receiver<(Vec<f32>, Unspoken)>, play: impl Fn(Vec<f32>) -> Result<()>) {
    for (samples, unspoken) in audio {
        if let Err(e) = play(samples) {
            tracing::error!("Error playing audio: {e:#}");
        }
        drop(unspoken);
    }
}

/// Blocks until the samples have been played. The device is opened each time, so a new default device is used.
fn play(samples: Vec<f32>) -> Result<()> {
    let mut device = DeviceSinkBuilder::open_default_sink()?;
    device.log_on_drop(false);
    let player = Player::connect_new(device.mixer());
    let length = Duration::from_secs_f64(samples.len() as f64 / f64::from(SAMPLE_RATE));
    player.append(SamplesBuffer::new(MONO, RATE, samples));

    // A device that is unplugged stops taking samples, so do not wait for it for ever.
    let deadline = Instant::now() + length + Duration::from_secs(2);
    while !player.empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    // The device still has the last samples in its buffer.
    thread::sleep(Duration::from_millis(100));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use std::sync::Mutex;

    #[test]
    fn speaks_in_order_and_goes_on_after_errors() {
        let played = Arc::new(Mutex::new(Vec::new()));
        let log = played.clone();
        let generate = |text: &str| if text == "bad" { bail!("no audio") } else { Ok(vec![0.0; text.len()]) };
        let play = move |samples: Vec<f32>| {
            thread::sleep(Duration::from_millis(50));
            log.lock().unwrap().push(samples.len());
            if samples.len() == 2 { bail!("no device") } else { Ok(()) }
        };
        let speaker = Speaker::with(Arc::new(Kokoro::new("af_heart")), || {}, generate, play);
        assert!(speaker.is_idle());

        for text in ["a", "bad", "", "bb", "ccc"] {
            speaker.say(text);
        }
        assert!(!speaker.is_idle());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !speaker.is_idle() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(speaker.is_idle());
        assert_eq!(*played.lock().unwrap(), [1, 2, 3]);
    }
}
