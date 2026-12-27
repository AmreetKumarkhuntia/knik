//! Conversation titles generated from the first user message.

use knik_core::db::conversations;

use crate::model::Model;

/// Ask the model for a 3-6 word title and save it. When the call fails the conversation stays untitled.
pub async fn generate(model: Model, conversation_id: String, first_message: String) {
    let start: String = first_message.chars().take(200).collect();
    let prompt = format!(
        "Generate a short 3-6 word title for this conversation. Reply with ONLY the title, nothing else.\n\n\
         User message: {start}"
    );
    let title = match model.ask(prompt, Some(20), 0.3).await {
        Ok(answer) => clean(&answer),
        Err(e) => {
            tracing::warn!("Title generation failed for {conversation_id}, leaving it untitled: {e:#}");
            return;
        }
    };
    if let Err(e) = conversations::update_title(&conversation_id, &title).await {
        tracing::warn!("Title not saved for {conversation_id}, database unavailable: {e}");
    }
}

/// The answer without its quotes, or "New Chat (<date>)" when it is no title.
fn clean(answer: &str) -> String {
    let title = answer.trim().trim_matches('"').trim_matches('\'').trim();
    if title.is_empty() || title.chars().count() > 100 {
        return format!("New Chat ({})", chrono::Local::now().format("%b %d, %Y"));
    }
    title.to_string()
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn an_answer_that_is_no_title_is_replaced() {
        assert_eq!(clean(" \"'Trip to Rome'\" \n"), "Trip to Rome");
        assert_eq!(clean(&"é".repeat(100)), "é".repeat(100));
        for answer in ["", "\"\"", &"x".repeat(101)] {
            assert!(clean(answer).starts_with("New Chat ("), "{answer}");
        }
    }
}
