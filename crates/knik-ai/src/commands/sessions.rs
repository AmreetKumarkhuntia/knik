//! /resume and /sessions.

use knik_core::db::{Conversation, ConversationScope, DbResult, conversations};

use super::{CommandContext, CommandResult};

const PAGE_SIZE: i64 = 5;
/// How many recent conversations `#n` and an id prefix are looked up in.
const LOOKUP_SIZE: i64 = 20;
const DB_UNAVAILABLE: &str = "The conversation database is unavailable right now. Please try again later.";

pub async fn resume(context: &dyn CommandContext, reference: &str, user_id: &str) -> CommandResult {
    let scope = context.conversation_scope(user_id);
    if reference.is_empty() {
        let recent = recent(&scope, 0).await;
        if recent.is_empty() {
            return CommandResult::ok("No previous conversations found.");
        }
        let lines = session_lines(&recent, 1);
        return CommandResult::ok(format!("Recent conversations:\n\n{lines}Usage: /resume <id> or /resume #<number>"));
    }
    let found = async {
        let Some(id) = find(reference, &scope).await? else {
            return Ok(Err(format!("Could not find conversation: {reference}")));
        };
        let conversation = conversations::get(&id, &scope).await?;
        Ok(conversation.ok_or_else(|| format!("Conversation not found: {}...", id.chars().take(8).collect::<String>())))
    };
    let found: DbResult<Result<Conversation, String>> = found.await;
    match found {
        Ok(Ok(conversation)) => {
            context.set_conversation_id(user_id, &conversation.id);
            let title = title(&conversation);
            CommandResult::ok(format!("Resumed: {title} ({} messages)", conversation.message_count))
        }
        Ok(Err(message)) => CommandResult::failed(message),
        Err(e) => {
            tracing::warn!("Cannot resume {reference}, database unavailable: {e}");
            CommandResult::failed(DB_UNAVAILABLE)
        }
    }
}

pub async fn list(context: &dyn CommandContext, args: &str, user_id: &str) -> CommandResult {
    let page = match args {
        "" => 1,
        page => match page.parse::<i64>() {
            Ok(page) => page.max(1),
            Err(_) => return CommandResult::failed("Usage: /sessions [page]\nExample: /sessions 2"),
        },
    };
    let offset = (page - 1).saturating_mul(PAGE_SIZE);
    let sessions = recent(&context.conversation_scope(user_id), offset).await;
    if sessions.is_empty() {
        return CommandResult::ok(match page {
            1 => "No conversations found.".to_string(),
            _ => format!("No conversations on page {page}."),
        });
    }
    let lines = session_lines(&sessions, offset + 1);
    let mut message = format!("Conversations (page {page}):\n\n{lines}/resume #<number> or /resume <id> to continue");
    if sessions.len() as i64 == PAGE_SIZE {
        message += &format!("\n/sessions {} for next page", page + 1);
    }
    CommandResult::ok(message)
}

/// A page of the user's sessions, newest first; empty when the database is unavailable.
async fn recent(scope: &ConversationScope, offset: i64) -> Vec<Conversation> {
    conversations::list(scope, PAGE_SIZE, offset).await.unwrap_or_else(|e| {
        tracing::warn!("Cannot list sessions, database unavailable: {e}");
        Vec::new()
    })
}

/// The full id of the conversation in `scope` that an id, the start of one or `#<n>` from the session list names.
async fn find(reference: &str, scope: &ConversationScope) -> DbResult<Option<String>> {
    if let Some(number) = reference.strip_prefix('#') {
        let Some(index) = number.trim().parse::<usize>().ok().and_then(|n| n.checked_sub(1)) else {
            return Ok(None);
        };
        return Ok(conversations::list(scope, LOOKUP_SIZE, 0).await?.into_iter().nth(index).map(|c| c.id));
    }
    if conversations::in_scope(reference, scope).await? == Some(true) {
        return Ok(Some(reference.to_string()));
    }
    let recent = conversations::list(scope, LOOKUP_SIZE, 0).await?;
    Ok(recent.into_iter().map(|c| c.id).find(|id| id.starts_with(reference)))
}

fn title(conversation: &Conversation) -> &str {
    conversation.title.as_deref().filter(|title| !title.is_empty()).unwrap_or("Untitled")
}

/// Three lines per session and an empty one.
fn session_lines(sessions: &[Conversation], first_number: i64) -> String {
    let mut lines = String::new();
    for (number, session) in (first_number..).zip(sessions) {
        let updated = session
            .updated_at
            .map_or("unknown".to_string(), |at| at.with_timezone(&chrono::Local).format("%b %d %H:%M").to_string());
        lines += &format!(
            "  #{number} {}\n     {updated} | {} msgs\n     {}\n\n",
            title(session),
            session.message_count,
            session.id
        );
    }
    lines
}
