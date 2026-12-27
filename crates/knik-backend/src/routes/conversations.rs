//! Stored conversations. The web app is the local owner's interface: it sees the conversations started in it and the
//! ones from before conversations recorded an owner, never a bot user's; those answer 404, as a missing one does.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use knik_core::db::{self, Conversation, ConversationScope};
use serde_json::json;

use super::{App, Reply};
use crate::error::ApiError;
use crate::input::{Body, Params};

pub const SOURCE: &str = "web";

fn not_found() -> ApiError {
    ApiError::not_found("Conversation not found")
}

async fn find(id: &str) -> Result<Conversation, ApiError> {
    db::conversations::get(id, &ConversationScope::local()).await?.ok_or_else(not_found)
}

/// Whether a chat may save its turn; a 404 when it asks to continue a conversation the web may not see.
///
/// An id no conversation has is fine: the chat starts a new one. When the database stops the check, the chat answers
/// without saving: it may neither continue an unchecked conversation nor move the turn into one nobody asked for.
pub async fn chat_may_save(conversation_id: Option<&str>) -> Result<bool, ApiError> {
    let Some(id) = conversation_id else {
        return Ok(true);
    };
    match db::conversations::in_scope(id, &ConversationScope::local()).await {
        Ok(Some(false)) => Err(not_found()),
        Ok(_) => Ok(true),
        Err(e) => {
            tracing::warn!("Chat not persisted, conversation {id} could not be checked: {e}");
            Ok(false)
        }
    }
}

/// Most recently updated first.
pub async fn list(params: Params) -> Reply {
    let limit = params.int("limit", 0..=i64::MAX)?.unwrap_or(20);
    let offset = params.int("offset", 0..=i64::MAX)?.unwrap_or(0);
    let conversations = db::conversations::list(&ConversationScope::local(), limit, offset).await?;
    let count = conversations.len();
    Ok(Json(json!({"conversations": conversations, "count": count, "limit": limit, "offset": offset})))
}

/// The body is optional.
pub async fn create(body: Bytes) -> Reply {
    let title: Option<String> = match &body[..] {
        b"" | b"null" => None,
        body => Body::parse(body)?.optional("title")?,
    };
    let id = db::conversations::create(title.as_deref(), None, Some(SOURCE)).await?;
    Ok(Json(json!({"id": id, "title": title, "status": "created"})))
}

pub async fn get(Path(id): Path<String>) -> Reply {
    Ok(Json(json!(find(&id).await?)))
}

pub async fn delete(State(state): App, Path(id): Path<String>) -> Reply {
    find(&id).await?;
    db::conversations::delete(&id).await?;
    state.remove_client(&id);
    Ok(Json(json!({"status": "deleted", "id": id})))
}

pub async fn rename(Path(id): Path<String>, mut body: Body) -> Reply {
    let title: String = body.required("title")?;
    find(&id).await?;
    db::conversations::update_title(&id, &title).await?;
    Ok(Json(json!({"status": "updated", "id": id, "title": title})))
}

/// Every message, or only the last `last_n`.
pub async fn messages(Path(id): Path<String>, params: Params) -> Reply {
    let last_n = params.int("last_n", 0..=usize::MAX)?.filter(|n| *n > 0);
    let mut messages = find(&id).await?.messages.0;
    if let Some(last_n) = last_n {
        messages.drain(..messages.len().saturating_sub(last_n));
    }
    Ok(Json(json!({"conversation_id": id, "messages": messages, "count": messages.len()})))
}
