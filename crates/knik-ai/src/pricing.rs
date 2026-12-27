//! What a chat costs, from the price list the LiteLLM project maintains.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::OnceCell;
use tracing::debug;

const PRICE_LIST_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const TIMEOUT: Duration = Duration::from_secs(5);

/// (model, input, output) in USD per million tokens, for the Gemini models the list no longer has.
const OLD_GEMINI_PRICES: &[(&str, f64, f64)] = &[
    ("gemini-1.5-flash", 0.075, 0.30),
    ("gemini-1.5-flash-8b", 0.0375, 0.15),
    ("gemini-1.5-pro", 1.25, 5.00),
    ("gemini-1.0-pro", 0.50, 1.50),
];

/// USD per input token and per output token, by model.
type Prices = HashMap<String, (f64, f64)>;

/// Fetched once per process; empty when that failed.
static PRICES: OnceCell<Prices> = OnceCell::const_new();

/// Estimated cost in USD, or `None` when the model's price is unknown.
pub async fn cost(model: &str, input_tokens: i64, output_tokens: i64) -> Option<f64> {
    // The mock and GLM models are never in the list.
    if model == "mock-model" || model.to_lowercase().starts_with("glm-") {
        return None;
    }
    let prices = PRICES
        .get_or_init(|| async {
            fetch().await.unwrap_or_else(|e| {
                debug!("Could not fetch remote pricing data: {e}");
                Prices::new()
            })
        })
        .await;
    let (input, output) = price(prices, model)?;
    Some(input_tokens as f64 * input + output_tokens as f64 * output)
}

fn price(prices: &Prices, model: &str) -> Option<(f64, f64)> {
    let old = || OLD_GEMINI_PRICES.iter().find(|(id, ..)| *id == model).map(|(_, i, o)| (i / 1e6, o / 1e6));
    prices.get(model).copied().or_else(old)
}

async fn fetch() -> reqwest::Result<Prices> {
    // Per read, not in total: the list is over a megabyte.
    let client = reqwest::Client::builder().connect_timeout(TIMEOUT).read_timeout(TIMEOUT).build()?;
    let list = client.get(PRICE_LIST_URL).send().await?.error_for_status()?.json().await?;
    Ok(parse(list))
}

fn parse(list: Map<String, Value>) -> Prices {
    let per_token = |entry: &Value| {
        Some((entry.get("input_cost_per_token")?.as_f64()?, entry.get("output_cost_per_token")?.as_f64()?))
    };
    list.into_iter().filter_map(|(model, entry)| Some((model, per_token(&entry)?))).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_list_comes_first_and_the_old_gemini_prices_second() {
        let list = json!({
            "gemini-1.5-pro": {"input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6},
            "image-model": {"output_cost_per_image": 0.04},
            "embedding": {"input_cost_per_token": 1e-7, "output_cost_per_token": null},
        });
        let Value::Object(list) = list else { unreachable!() };
        let prices = parse(list);
        assert_eq!(price(&prices, "gemini-1.5-pro"), Some((1e-6, 2e-6)));
        assert_eq!(price(&prices, "gemini-1.0-pro"), Some((0.5 / 1e6, 1.5 / 1e6)));
        assert_eq!(price(&prices, "image-model"), None);
        assert_eq!(price(&prices, "embedding"), None);
    }

    #[tokio::test]
    async fn models_without_prices_are_not_looked_up() {
        assert_eq!(cost("mock-model", 1, 1).await, None);
        assert_eq!(cost("GLM-5", 1, 1).await, None);
    }
}
