//! A chat answered in one piece: the reply's text and its speech.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use knik_ai::{ChatRequest, SaveTo};
use knik_core::config::{Config, SAMPLE_RATE};
use knik_services::tts::{self, Kokoro};
use serde_json::{Map, Value, json};

use super::conversations::{SOURCE, chat_may_save};
use super::{App, Reply};
use crate::error::ApiError;
use crate::input::Body;

/// What both chat routes are asked.
pub struct Asked {
    pub conversation_id: Option<String>,
    pub request: ChatRequest,
}

impl Asked {
    pub async fn read(mut body: Body, config: &Config) -> Result<Self, ApiError> {
        let prompt = body.required("message")?;
        let conversation_id: Option<String> = body.optional("conversation_id")?;
        let save = chat_may_save(conversation_id.as_deref()).await?;
        let conversation_id = conversation_id.filter(|_| save);
        let meta = [("provider", json!(config.ai_provider)), ("model", json!(config.ai_model))];
        let save = save.then(|| SaveTo {
            conversation_id: conversation_id.clone(),
            user_id: None,
            source: Some(SOURCE.to_string()),
            meta: Map::from_iter(meta.map(|(key, value)| (key.to_string(), value))),
        });
        Ok(Asked { conversation_id, request: ChatRequest { prompt, save, ..ChatRequest::default() } })
    }
}

/// The text spoken, as a base64 WAV.
pub async fn speech(tts: &Arc<Kokoro>, text: String) -> anyhow::Result<String> {
    let tts = tts.clone();
    let wav = tokio::task::spawn_blocking(move || tts::wav(&tts.generate(&text)?)).await??;
    Ok(BASE64_STANDARD.encode(wav))
}

pub async fn chat(State(state): App, body: Body) -> Reply {
    let Asked { conversation_id, request } = Asked::read(body, &state.settings.config()).await?;
    let client = state.client(conversation_id.as_deref()).await;
    let reply = client.chat(request).await.map_err(|e| {
        tracing::error!("Chat error: {e:#}");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?;
    if let Some(id) = &reply.conversation_id {
        state.cache_client(id, &client);
    }
    drop(client);

    // The reply is already saved, so a failure to speak it must not lose it.
    let audio = speech(&state.tts, reply.text.clone()).await;
    let audio = audio.inspect_err(|e| tracing::error!("Could not speak the reply: {e:#}")).ok();
    let mut answer = json!({
        "text": reply.text,
        "audio": audio,
        "sample_rate": SAMPLE_RATE,
        "conversation_id": reply.conversation_id,
    });
    if let Some(usage) = reply.usage {
        answer["usage"] = json!(usage);
    }
    Ok(Json::<Value>(answer))
}
