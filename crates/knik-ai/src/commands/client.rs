//! /model, /provider and /status.

use anyhow::Result;
use knik_core::db::{ConversationTokenUsage, conversations};

use super::{CommandContext, CommandResult};
use crate::providers::{ModelInfo, PROVIDERS};
use crate::{pricing, tokens};

pub async fn model(context: &dyn CommandContext, name: &str, user_id: &str) -> Result<CommandResult> {
    let client = context.client(user_id).await?;
    let current = client.model_name();
    if name.is_empty() {
        return Ok(CommandResult::ok(model_list(&current, &client.list_models().await)));
    }
    Ok(match client.set_model(name).await {
        Ok(()) => {
            tracing::info!("Switched model: {current} -> {name}");
            CommandResult::ok(format!("Model switched to {name}"))
        }
        Err(e) => {
            tracing::error!("Failed to switch model: {e:#}");
            CommandResult::failed(format!("Failed to switch model: {e:#}"))
        }
    })
}

/// Lists the ids, which are what /model takes, with the description or else the display name.
fn model_list(current: &str, models: &[ModelInfo]) -> String {
    let mut lines = vec![format!("Current model: {current}"), String::new(), "Available models:".to_string()];
    for model in models {
        let mark = if model.id == current { " -> " } else { "    " };
        let about = if model.description.is_empty() { &model.name } else { &model.description };
        let about = if about.is_empty() || *about == model.id { String::new() } else { format!(" - {about}") };
        lines.push(format!("{mark}{}{about}", model.id));
    }
    lines.extend([String::new(), "Usage: /model <name>".to_string()]);
    lines.join("\n")
}

pub async fn provider(context: &dyn CommandContext, name: &str, user_id: &str) -> Result<CommandResult> {
    if !name.is_empty() && !PROVIDERS.contains(&name.to_lowercase().as_str()) {
        return Ok(CommandResult::failed(format!("Unknown provider: {name}. Available: {}", PROVIDERS.join(", "))));
    }
    let client = context.client(user_id).await?;
    let current = client.provider_name();
    if name.is_empty() {
        let mut lines = vec![format!("Current provider: {current}"), String::new(), "Available providers:".to_string()];
        lines.extend(PROVIDERS.iter().map(|p| format!("{}{p}", if *p == current { " -> " } else { "    " })));
        lines.extend([String::new(), "Usage: /provider <name>".to_string()]);
        return Ok(CommandResult::ok(lines.join("\n")));
    }
    // The user keeps their model, except the mock provider's, which no other provider has.
    let model = (current != "mock").then(|| client.model_name());
    Ok(match client.set_provider(name, model.as_deref()).await {
        Ok(()) => {
            tracing::info!("Switched provider: {current} -> {name}");
            CommandResult::ok(format!("Provider switched to {name}"))
        }
        Err(e) => {
            tracing::error!("Failed to switch provider: {e:#}");
            CommandResult::failed(format!("Failed to switch provider: {e:#}"))
        }
    })
}

pub async fn status(context: &dyn CommandContext, user_id: &str) -> Result<CommandResult> {
    let client = context.client(user_id).await?;
    let (provider, model) = (client.provider_name(), client.model_name());
    let conversation_id = context.conversation_id(user_id);
    let usage = match &conversation_id {
        Some(id) => conversations::token_usage(id).await.unwrap_or_else(|e| {
            tracing::warn!("Token usage unavailable for {id}, database unavailable: {e}");
            ConversationTokenUsage::default()
        }),
        None => ConversationTokenUsage::default(),
    };
    let cost = pricing::cost(&model, usage.total_input, usage.total_output).await;
    let window = tokens::context_window(&model);
    Ok(CommandResult::ok(status_text(&provider, &model, conversation_id.as_deref(), &usage, cost, window)))
}

fn status_text(
    provider: &str,
    model: &str,
    conversation_id: Option<&str>,
    usage: &ConversationTokenUsage,
    cost: Option<f64>,
    context_window: i64,
) -> String {
    let session = conversation_id.unwrap_or("None (new session)");
    let breakdown_note = match (usage.partial_data, usage.has_estimates) {
        (true, _) => " (partial)",
        (false, true) => " (estimated)",
        (false, false) => "",
    };
    // The total covers the whole conversation, compacted turns included.
    let total_note = if usage.has_estimates || usage.partial_data { " (estimated)" } else { "" };
    let mut text = format!(
        "Status:\n  Provider: {provider}\n  Model:    {model}\n  Session:  {session}\
         \n  Tokens:   {} in / {} out{breakdown_note} / {} total{total_note}",
        thousands(usage.total_input),
        thousands(usage.total_output),
        thousands(usage.db_total)
    );
    if usage.last_input_tokens > 0 && context_window > 0 {
        let percent = usage.last_input_tokens as f64 / context_window as f64 * 100.0;
        let warning = if percent >= 80.0 { "  ⚠ approaching limit" } else { "" };
        text += &format!(
            "\n  Context:  {} / {} ({percent:.1}%){warning}",
            thousands(usage.last_input_tokens),
            thousands(context_window)
        );
    }
    if usage.total_context_tokens > 0 {
        text += &format!("\n  History:  ~{} ctx tokens", thousands(usage.total_context_tokens));
    }
    if let Some(cost) = cost {
        text += &format!("\n  Cost:     ~${cost:.6}");
    }
    text
}

/// 1234567 as 1,234,567; token counts are never negative.
fn thousands(number: i64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_shows_what_is_known() {
        let mut usage = ConversationTokenUsage::default();
        assert_eq!(
            status_text("mock", "gemini-2.5-flash", None, &usage, Some(0.0), 100_000),
            "Status:
  Provider: mock
  Model:    gemini-2.5-flash
  Session:  None (new session)
  Tokens:   0 in / 0 out / 0 total
  Cost:     ~$0.000000"
        );

        usage = ConversationTokenUsage {
            db_total: 1_012_345,
            total_input: 10_000,
            total_output: 345,
            has_estimates: true,
            total_context_tokens: 4321,
            last_input_tokens: 85_000,
            ..usage
        };
        assert_eq!(
            status_text("mock", "gemini-2.5-flash", Some("1111-aaaa"), &usage, Some(0.01469), 100_000),
            "Status:
  Provider: mock
  Model:    gemini-2.5-flash
  Session:  1111-aaaa
  Tokens:   10,000 in / 345 out (estimated) / 1,012,345 total (estimated)
  Context:  85,000 / 100,000 (85.0%)  ⚠ approaching limit
  History:  ~4,321 ctx tokens
  Cost:     ~$0.014690"
        );

        usage.partial_data = true;
        let text = status_text("mock", "unpriced", None, &usage, None, 0);
        assert!(text.ends_with("345 out (partial) / 1,012,345 total (estimated)\n  History:  ~4,321 ctx tokens"));
    }

    #[test]
    fn models_are_listed_by_the_id_the_command_takes() {
        let model = |id: &str, name: &str, description: &str| ModelInfo {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            context_window: None,
        };
        let models = [model("a", "Model A", "Fast"), model("b", "Model B", ""), model("c", "c", "")];
        assert_eq!(
            model_list("b", &models),
            "Current model: b\n\nAvailable models:\n    a - Fast\n -> b - Model B\n    c\n\nUsage: /model <name>"
        );
    }
}
