//! Speech with the Kokoro model.

use std::sync::Arc;

use anyhow::Result;

/// The Kokoro voice model. Loading and generating block, so call them from `spawn_blocking`.
pub struct Kokoro {}

#[allow(unused_variables)]
impl Kokoro {
    pub fn new(voice: &str) -> Self {
        todo!()
    }

    /// Download the model if it is not on disk yet, and load it. `generate` does it when it has not been done.
    pub fn load(&self) -> Result<()> {
        todo!()
    }

    pub fn set_voice(&self, voice: &str) {
        todo!()
    }

    /// The text as mono samples at `knik_core::config::SAMPLE_RATE`.
    pub fn generate(&self, text: &str) -> Result<Vec<f32>> {
        todo!()
    }
}

/// Mono samples as a 16-bit WAV file.
#[allow(unused_variables)]
pub fn wav(samples: &[f32]) -> Result<Vec<u8>> {
    todo!()
}

/// Whether the text has anything to say once markup and symbols are gone.
#[allow(unused_variables)]
pub fn is_speakable(text: &str) -> bool {
    todo!()
}

/// Speaks queued text on the default audio device, in order, on background threads.
pub struct Speaker {}

#[allow(unused_variables)]
impl Speaker {
    pub fn start(voice: &str) -> Arc<Self> {
        todo!()
    }

    pub fn say(&self, text: &str) {
        todo!()
    }

    pub fn set_voice(&self, voice: &str) {
        todo!()
    }

    /// Whether everything queued has been spoken.
    pub fn is_idle(&self) -> bool {
        todo!()
    }
}
