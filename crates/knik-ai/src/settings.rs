use knik_core::config::Config;

/// What an `AiClient` is built from. A provider reads the settings it understands and ignores the rest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClientSettings {
    pub provider: String,
    pub model: Option<String>,
    pub system_instruction: Option<String>,
    pub project_id: Option<String>,
    pub location: Option<String>,
    pub api_base: Option<String>,
    pub api_key: Option<String>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<i64>,
}

impl ClientSettings {
    /// The client settings a config asks for; empty strings and 0 count as unset.
    pub fn from_config(config: &Config) -> Self {
        let set = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
        ClientSettings {
            provider: config.ai_provider.clone(),
            model: set(&config.ai_model),
            system_instruction: set(&Some(config.system_instruction.clone())),
            project_id: set(&config.ai_project_id),
            location: set(&Some(config.ai_location.clone())),
            api_base: set(&config.custom_api_base),
            api_key: set(&config.custom_api_key),
            temperature: Some(config.temperature),
            max_tokens: config.max_tokens.filter(|n| *n != 0),
        }
    }
}
