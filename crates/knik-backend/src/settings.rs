//! The settings the backend runs with: the env config with the stored overrides layered on top, and the tool groups
//! switched off in the admin panel. New AI clients are built from both.

use std::collections::HashSet;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use async_trait::async_trait;
use axum::http::StatusCode;
use knik_ai::providers::PROVIDERS;
use knik_ai::{AiClient, ClientSettings};
use knik_core::config::Config;
use knik_core::db;
use knik_tools::consent::{ConsentGate, ConsentReply, ConsentRequest};
use serde_json::{Map, Value, json};

use crate::error::ApiError;

/// What a secret setting reads back as; posting it back leaves the stored value alone.
const SECRET_MASK: &str = "••••••";

/// The web app has no way to ask the user yet, so a fixed policy answers instead.
struct WebConsentGate {
    allow: bool,
}

#[async_trait]
impl ConsentGate for WebConsentGate {
    async fn request(&self, request: ConsentRequest) -> ConsentReply {
        if self.allow {
            return ConsentReply::Yes;
        }
        tracing::warn!(
            "Refused {}: web chats cannot ask for consent (KNIK_WEB_TOOL_CONSENT=allow runs it unasked)",
            request.tool_name
        );
        ConsentReply::No
    }
}

pub struct Settings {
    env: Config,
    gate: Arc<WebConsentGate>,
    current: RwLock<Current>,
}

struct Current {
    overrides: Map<String, Value>,
    config: Arc<Config>,
    disabled_groups: HashSet<String>,
}

impl Settings {
    fn new(env: Config, allow_tools: bool) -> Self {
        // Library code (compaction, history size, browser) reads the same values.
        Config::install(env.clone());
        let current = Current { overrides: Map::new(), config: Arc::new(env.clone()), disabled_groups: HashSet::new() };
        Settings { env, gate: Arc::new(WebConsentGate { allow: allow_tools }), current: RwLock::new(current) }
    }

    /// With the stored settings and tool groups applied; without a database the env values stay.
    pub async fn load(allow_tools: bool) -> Self {
        let settings = Self::new(Config::from_env(), allow_tools);
        settings.apply(db::settings::load_or_warn().await);
        match db::tool_groups::get_overrides().await {
            Ok(overrides) => {
                settings.write().disabled_groups =
                    overrides.into_iter().filter(|(_, enabled)| !enabled).map(|(group, _)| group).collect();
            }
            Err(e) => tracing::warn!("Could not load tool overrides, every tool group is enabled: {e}"),
        }
        settings
    }

    fn read(&self) -> RwLockReadGuard<'_, Current> {
        self.current.read().unwrap()
    }

    fn write(&self) -> RwLockWriteGuard<'_, Current> {
        self.current.write().unwrap()
    }

    fn apply(&self, overrides: Map<String, Value>) {
        // Only rows that are still valid count as overrides, so a stale one does not read as set in the database.
        let overrides = Config::accept(&overrides);
        let config = self.env.with_overrides(&overrides);
        Config::install(config.clone());
        let mut current = self.write();
        current.overrides = overrides;
        current.config = Arc::new(config);
    }

    pub fn config(&self) -> Arc<Config> {
        self.read().config.clone()
    }

    /// Every user setting with its definition, the value in effect and where it comes from (db, env or default).
    pub fn view(&self) -> Value {
        let current = self.read();
        let values = current.config.to_map();
        let mut settings = Config::schema();
        for (setting, item) in Config::user_settings().zip(&mut settings) {
            let mut value = values[setting.key].clone();
            if setting.secret {
                let is_set = value.as_str().is_some_and(|secret| !secret.is_empty());
                value = if is_set { SECRET_MASK } else { "" }.into();
            }
            if setting.key == "ai_provider" {
                item.insert("options".into(), PROVIDERS.into());
            }
            let source = if current.overrides.contains_key(setting.key) {
                "db"
            } else if std::env::var_os(setting.env).is_some() {
                "env"
            } else {
                "default"
            };
            item.insert("value".into(), value);
            item.insert("source".into(), source.into());
        }
        json!({"settings": settings})
    }

    /// Validate, persist, then apply, so a refused or failed write changes nothing.
    pub async fn update(&self, changes: Map<String, Value>) -> Result<(), ApiError> {
        let valid = check_changes(&self.config(), changes)
            .map_err(|message| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message))?;
        db::settings::set_many(&valid).await?;
        let mut overrides = self.read().overrides.clone();
        overrides.extend(valid);
        self.apply(overrides);
        Ok(())
    }

    /// Forget the stored value, so the env or built-in default applies again. Takes any key, so a stale row can go.
    pub async fn reset(&self, key: &str) -> Result<(), ApiError> {
        db::settings::delete(key).await?;
        let mut overrides = self.read().overrides.clone();
        overrides.remove(key);
        self.apply(overrides);
        Ok(())
    }

    /// The names of the tools in the disabled groups.
    pub fn disabled_tools(&self) -> HashSet<String> {
        let current = self.read();
        let groups = knik_tools::tool_groups().into_iter();
        groups.filter(|(group, _)| current.disabled_groups.contains(*group)).flat_map(|(_, tools)| tools).collect()
    }

    /// Each built-in tool group with its tool count and whether it is enabled (the default).
    pub async fn tool_groups(&self) -> Vec<Value> {
        let enabled = db::tool_groups::get_overrides().await.unwrap_or_else(|e| {
            // Without a database the groups in effect are the ones loaded at startup or switched since.
            tracing::warn!("Tool overrides unavailable, showing the groups in effect: {e}");
            self.read().disabled_groups.iter().map(|group| (group.clone(), false)).collect()
        });
        let describe = |(group, tools): (&str, Vec<String>)| {
            json!({
                "name": group,
                "category": category(group),
                "count": tools.len(),
                "enabled": enabled.get(group).copied().unwrap_or(true),
            })
        };
        knik_tools::tool_groups().into_iter().map(describe).collect()
    }

    pub async fn set_tool_group_enabled(&self, group: &str, enabled: bool) -> Result<(), ApiError> {
        db::tool_groups::set_enabled(group, enabled).await?;
        let mut current = self.write();
        if enabled {
            current.disabled_groups.remove(group);
        } else {
            current.disabled_groups.insert(group.to_string());
        }
        Ok(())
    }

    /// A client with the current settings and every enabled tool group, behind the web consent gate.
    pub async fn build_client(&self) -> Arc<AiClient> {
        let tools = knik_tools::create_tool_registry(Some(self.gate.clone()), &self.disabled_tools());
        let settings = ClientSettings::from_config(&self.config());
        Arc::new(AiClient::new(settings, Some(tools)).await)
    }
}

/// The changes to store, or the message naming the setting that is not valid.
fn check_changes(current: &Config, mut changes: Map<String, Value>) -> Result<Map<String, Value>, String> {
    let is_secret = |key: &str| Config::user_settings().any(|setting| setting.secret && setting.key == key);
    changes.retain(|key, value| *value != SECRET_MASK || !is_secret(key));
    let mut valid = Config::validate(&changes)?;
    if let Some(provider) = valid.get("ai_provider").and_then(Value::as_str)
        && !PROVIDERS.contains(&provider)
    {
        return Err(format!("ai_provider must be one of {}", PROVIDERS.join(", ")));
    }
    // A new API base never inherits the stored key: otherwise anyone who can write settings could point the key at a
    // host they choose and read it there.
    let new_base = valid.get("custom_api_base").is_some_and(|base| base.as_str() != current.custom_api_base.as_deref());
    if new_base && !valid.contains_key("custom_api_key") {
        valid.insert("custom_api_key".into(), Value::Null);
    }
    Ok(valid)
}

fn category(group: &str) -> &'static str {
    match group {
        "file" | "shell" => "System",
        "text" | "utils" => "Dev",
        "cron" | "workflow" => "Automation",
        "browser" => "Web",
        _ => "Tools",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn checked(current: &Config, changes: Value) -> Result<Value, String> {
        check_changes(current, object(changes)).map(Value::Object)
    }

    #[test]
    fn posting_the_mask_back_leaves_the_secret_alone() {
        let config = Config::from_env();
        let changes = json!({"custom_api_key": SECRET_MASK, "temperature": 0.4});
        assert_eq!(checked(&config, changes), Ok(json!({"temperature": 0.4})));
        // Only a secret reads back as the mask, so on any other key it is an ordinary value.
        let name = json!({"display_name": SECRET_MASK});
        assert_eq!(checked(&config, name.clone()), Ok(name));
    }

    #[test]
    fn a_new_api_base_never_inherits_the_stored_key() {
        let config = Config { custom_api_base: Some("http://a/v1".into()), ..Config::from_env() };
        let cleared = Ok(json!({"custom_api_base": "http://b/v1", "custom_api_key": null}));
        assert_eq!(checked(&config, json!({"custom_api_base": "http://b/v1"})), cleared);
        assert_eq!(checked(&config, json!({"custom_api_base": "http://b/v1", "custom_api_key": SECRET_MASK})), cleared);
        for kept in [
            json!({"custom_api_base": "http://a/v1"}),
            json!({"custom_api_base": "http://b/v1", "custom_api_key": "sk"}),
        ] {
            assert_eq!(checked(&config, kept.clone()), Ok(kept));
        }
    }

    #[test]
    fn an_invalid_change_is_refused_as_a_whole() {
        let config = Config::from_env();
        let error = checked(&config, json!({"voice_name": "am_adam", "temperature": "hot"})).unwrap_err();
        assert_eq!(error, "temperature must be float");
        let error = checked(&config, json!({"ai_provider": "nope"})).unwrap_err();
        assert!(error.starts_with("ai_provider must be one of custom, gemini, mock"), "{error}");
        assert_eq!(checked(&config, json!({"db_host": "x"})).unwrap_err(), "unknown setting 'db_host'");
    }

    #[test]
    fn the_view_masks_secrets_and_names_the_source() {
        let settings = Settings::new(Config { custom_api_key: None, ..Config::from_env() }, false);
        let item = |key: &str| {
            let view = settings.view();
            view["settings"].as_array().unwrap().iter().find(|item| item["key"] == key).unwrap().clone()
        };
        assert_eq!(item("custom_api_key")["value"], "");
        assert_eq!(item("ai_provider")["options"], json!(PROVIDERS));

        settings.apply(object(json!({"custom_api_key": "sk-1", "temperature": 0.3, "gone": 1})));
        assert_eq!(
            (&item("custom_api_key")["value"], &item("custom_api_key")["source"]),
            (&json!(SECRET_MASK), &json!("db"))
        );
        assert_eq!((&item("temperature")["value"], &item("temperature")["source"]), (&json!(0.3), &json!("db")));
        assert_ne!(item("voice_name")["source"], "db");
        assert!(!settings.read().overrides.contains_key("gone"));
    }

    #[tokio::test]
    async fn tools_are_refused_unless_allowed() {
        let request = ConsentRequest { tool_name: "run_shell_command".into(), args: Map::new() };
        assert_eq!(WebConsentGate { allow: false }.request(request.clone()).await, ConsentReply::No);
        assert_eq!(WebConsentGate { allow: true }.request(request).await, ConsentReply::Yes);
    }
}
