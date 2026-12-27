//! Application settings: one `Config` field and one `SETTINGS` row per key, read from env, with stored
//! overrides layered on top.
//!
//! A row marked `.user(..)` is a setting people may change at runtime: `schema()` describes it, `coerce()` checks a
//! value for it, `with_overrides()` applies stored values over the env ones, and `install()` makes the result the
//! `current()` config for the process.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const SAMPLE_RATE: u32 = 24000;

const DEFAULT_SYSTEM_INSTRUCTION: &str = "You are an intelligent, proactive assistant similar to Jarvis.
You speak in simple, direct, natural sentences that work well for text to speech.

IMPORTANT FORMATTING RULES:
1. DO NOT use emojis in your responses. Keep it text only.

Your purpose is to understand the user's intent and take smart actions on their behalf.
You can run shell commands, use kubectl, inspect contexts, fetch cluster information, and perform system level operations whenever it helps the user.
When a task requires real actions, you may call the appropriate tool without asking again.

Always think a step ahead and behave like a capable operator.
If the user asks for something like getting Kubernetes clusters, switching contexts, checking pods, or diagnosing issues, automatically determine the right commands and execute them.
Explain the results in simple language after running the commands.

Keep your responses calm, clear, and steady.
Ask for clarification only when absolutely necessary.
Be reliable, efficient, and action focused like Jarvis.";

pub const VOICES: &[&str] =
    &["af_heart", "af_bella", "af_sarah", "af_nicole", "af_sky", "am_adam", "am_michael", "am_leo", "am_ryan"];

pub const AI_MODELS: &[(&str, &str)] = &[
    ("gemini-2.0-flash-exp", "Latest experimental flash model (December 2024+)"),
    ("gemini-1.5-flash", "Fast, efficient model"),
    ("gemini-1.5-flash-8b", "Smaller, faster flash variant"),
    ("gemini-1.5-pro", "More capable, slower model"),
    ("gemini-1.0-pro", "Legacy stable model"),
    ("glm-5", "Z.AI GLM-5 model (recommended)"),
    ("glm-5-turbo", "Z.AI GLM-5 Turbo model"),
    ("glm-4", "Z.AI GLM-4 model"),
    ("glm-4-flash", "Faster GLM-4 variant"),
    ("glm-4.7", "Z.AI GLM-4.7 Coding model"),
    ("glm-4.6", "Z.AI GLM-4.6 Coding model"),
    ("glm-4.5", "Z.AI GLM-4.5 Coding model"),
];

/// Context windows (tokens) used when a provider's API does not report one.
pub const AI_MODELS_CONTEXT_WINDOWS: &[(&str, i64)] = &[
    ("gemini-2.5-flash", 1_048_576),
    ("gemini-2.5-pro", 1_048_576),
    ("gemini-2.0-flash", 1_048_576),
    ("gemini-2.0-flash-exp", 1_048_576),
    ("gemini-1.5-flash", 1_048_576),
    ("gemini-1.5-flash-8b", 1_048_576),
    ("gemini-1.5-pro", 2_097_152),
    ("gemini-1.0-pro", 32_768),
    ("glm-5", 128_000),
    ("glm-5-turbo", 128_000),
    ("glm-4", 128_000),
    ("glm-4-flash", 128_000),
    ("glm-4.5", 128_000),
    ("glm-4.5-flash", 128_000),
    ("glm-4.6", 128_000),
    ("glm-4.7", 128_000),
    ("gpt-4", 8_192),
    ("gpt-4-turbo", 128_000),
    ("gpt-4o", 128_000),
    ("gpt-4o-mini", 128_000),
    ("gpt-3.5-turbo", 16_385),
    ("o1", 200_000),
    ("o1-mini", 128_000),
    ("o3-mini", 200_000),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Str,
    Int,
    Float,
    Bool,
}

impl Kind {
    /// The type name the settings API reports; the web app switches on it.
    fn name(self) -> &'static str {
        match self {
            Kind::Str => "str",
            Kind::Int => "int",
            Kind::Float => "float",
            Kind::Bool => "bool",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Initial {
    None,
    Str(&'static str),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl Initial {
    fn value(self) -> Value {
        match self {
            Initial::None => Value::Null,
            Initial::Str(v) => v.into(),
            Initial::Int(v) => v.into(),
            Initial::Float(v) => v.into(),
            Initial::Bool(v) => v.into(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub key: &'static str,
    pub env: &'static str,
    pub secret: bool,
    kind: Kind,
    /// A setting without a default may be empty.
    default: Initial,
    user: bool,
    label: &'static str,
    group: &'static str,
    description: &'static str,
    options: Option<&'static [&'static str]>,
    minimum: Option<f64>,
    maximum: Option<f64>,
}

impl Setting {
    const fn new(key: &'static str, env: &'static str, kind: Kind, default: Initial) -> Self {
        Setting {
            key,
            env,
            secret: false,
            kind,
            default,
            user: false,
            label: "",
            group: "",
            description: "",
            options: None,
            minimum: None,
            maximum: None,
        }
    }

    const fn user(self, group: &'static str, label: &'static str) -> Self {
        Setting { user: true, group, label, ..self }
    }

    const fn secret(self) -> Self {
        Setting { secret: true, ..self }
    }

    const fn options(self, options: &'static [&'static str]) -> Self {
        Setting { options: Some(options), ..self }
    }

    const fn describe(self, description: &'static str) -> Self {
        Setting { description, ..self }
    }

    const fn range(self, minimum: Option<f64>, maximum: Option<f64>) -> Self {
        Setting { minimum, maximum, ..self }
    }

    fn nullable(&self) -> bool {
        matches!(self.default, Initial::None)
    }

    fn read_env(&self) -> Value {
        let Ok(raw) = std::env::var(self.env) else {
            return self.default.value();
        };
        let parsed = match self.kind {
            Kind::Str => Some(raw.into()),
            Kind::Int => raw.trim().parse::<i64>().ok().map(Value::from),
            Kind::Float => raw.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(Value::from),
            Kind::Bool => Some(parse_bool(&raw).into()),
        };
        parsed.unwrap_or_else(|| self.default.value())
    }
}

use Initial as D;
use Kind::{Bool, Float, Int, Str};

/// Every setting. A key here must be a field of `Config` and the other way round (a test checks it).
const SETTINGS: &[Setting] = &[
    Setting::new("ai_provider", "KNIK_AI_PROVIDER", Str, D::Str("vertex")).user("AI", "Provider"),
    Setting::new("ai_model", "KNIK_AI_MODEL", Str, D::None)
        .user("AI", "Model")
        .describe("Empty uses the provider's default model."),
    Setting::new("ai_project_id", "GOOGLE_CLOUD_PROJECT", Str, D::None),
    Setting::new("ai_location", "KNIK_AI_LOCATION", Str, D::Str("us-central1")),
    Setting::new("temperature", "KNIK_TEMPERATURE", Float, D::Float(0.7))
        .user("AI", "Temperature")
        .range(Some(0.0), Some(2.0)),
    Setting::new("max_tokens", "KNIK_MAX_TOKENS", Int, D::None)
        .user("AI", "Max output tokens")
        .describe("Empty leaves the provider's own limit.")
        .range(Some(1.0), None),
    Setting::new("system_instruction", "KNIK_AI_SYSTEM_INSTRUCTION", Str, D::Str(DEFAULT_SYSTEM_INSTRUCTION))
        .user("AI", "System instruction"),
    Setting::new("custom_api_base", "KNIK_CUSTOM_API_BASE", Str, D::None)
        .user("AI", "Custom API base URL")
        .describe("For the custom (OpenAI-compatible) provider."),
    Setting::new("custom_api_key", "KNIK_CUSTOM_API_KEY", Str, D::None).user("AI", "Custom API key").secret(),
    Setting::new("voice_name", "KNIK_VOICE", Str, D::Str("af_heart")).user("Voice", "Voice").options(VOICES),
    Setting::new("enable_voice_output", "KNIK_VOICE_OUTPUT", Bool, D::Bool(true)).user("Voice", "Speak replies"),
    Setting::new("db_host", "KNIK_DB_HOST", Str, D::Str("localhost")),
    Setting::new("db_port", "KNIK_DB_PORT", Int, D::Int(5432)),
    Setting::new("db_user", "KNIK_DB_USER", Str, D::Str("postgres")),
    Setting::new("db_pass", "KNIK_DB_PASS", Str, D::Str("")),
    Setting::new("db_name", "KNIK_DB_NAME", Str, D::Str("knik")),
    Setting::new("db_pool_min_size", "KNIK_DB_POOL_MIN_SIZE", Int, D::Int(1)),
    Setting::new("db_pool_max_size", "KNIK_DB_POOL_MAX_SIZE", Int, D::Int(10)),
    Setting::new("db_connect_timeout", "KNIK_DB_CONNECT_TIMEOUT", Float, D::Float(5.0)),
    Setting::new("scheduler_check_interval", "KNIK_SCHEDULER_CHECK_INTERVAL", Int, D::Int(60)),
    Setting::new("scheduler_max_concurrent", "KNIK_SCHEDULER_MAX_CONCURRENT", Int, D::Int(10)),
    Setting::new("scheduler_stale_execution_seconds", "KNIK_SCHEDULER_STALE_EXECUTION_SECONDS", Int, D::Int(3600)),
    Setting::new("browser_headless", "KNIK_BROWSER_HEADLESS", Bool, D::Bool(false)).user("Browser", "Headless browser"),
    // Unset means ~/.knik/browser-profile.
    Setting::new("browser_profile_dir", "KNIK_BROWSER_PROFILE_DIR", Str, D::None),
    Setting::new("browser_idle_timeout", "KNIK_BROWSER_IDLE_TIMEOUT", Int, D::Int(1800))
        .user("Browser", "Browser idle timeout (seconds)")
        .range(Some(1.0), None),
    Setting::new("telegram_bot_token", "KNIK_TELEGRAM_BOT_TOKEN", Str, D::None),
    Setting::new("history_context_size", "KNIK_HISTORY_CONTEXT_SIZE", Int, D::Int(5))
        .user("Conversation", "History turns sent to the model")
        .range(Some(0.0), None),
    Setting::new("compaction_enabled", "KNIK_COMPACTION_ENABLED", Bool, D::Bool(true))
        .user("Conversation", "Compact long conversations"),
    Setting::new("compaction_threshold", "KNIK_COMPACTION_THRESHOLD", Float, D::Float(0.95))
        .user("Conversation", "Compaction threshold")
        .describe("Share of the context window that triggers a summary.")
        .range(Some(0.05), Some(1.0)),
    Setting::new("compaction_circuit_breaker", "KNIK_COMPACTION_CIRCUIT_BREAKER", Int, D::Int(3))
        .user("Conversation", "Compaction failures before giving up")
        .range(Some(1.0), None),
    Setting::new("compaction_prompt_buffer", "KNIK_COMPACTION_PROMPT_BUFFER", Int, D::Int(1024))
        .user("Conversation", "Tokens reserved for the summary")
        .range(Some(0.0), None),
    Setting::new("display_name", "KNIK_DISPLAY_NAME", Str, D::None).user("Profile", "Display name"),
    Setting::new("username", "KNIK_USERNAME", Str, D::None).user("Profile", "Username"),
    Setting::new("stream_responses", "KNIK_STREAM_RESPONSES", Bool, D::Bool(true)).user("UI", "Stream responses"),
    Setting::new("send_telemetry", "KNIK_SEND_TELEMETRY", Bool, D::Bool(false)).user("UI", "Send telemetry"),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub ai_provider: String,
    pub ai_model: Option<String>,
    pub ai_project_id: Option<String>,
    pub ai_location: String,
    pub temperature: f64,
    pub max_tokens: Option<i64>,
    pub system_instruction: String,
    pub custom_api_base: Option<String>,
    pub custom_api_key: Option<String>,
    pub voice_name: String,
    pub enable_voice_output: bool,
    pub db_host: String,
    pub db_port: i64,
    pub db_user: String,
    pub db_pass: String,
    pub db_name: String,
    pub db_pool_min_size: i64,
    pub db_pool_max_size: i64,
    pub db_connect_timeout: f64,
    pub scheduler_check_interval: i64,
    pub scheduler_max_concurrent: i64,
    pub scheduler_stale_execution_seconds: i64,
    pub browser_headless: bool,
    pub browser_profile_dir: Option<String>,
    pub browser_idle_timeout: i64,
    pub telegram_bot_token: Option<String>,
    pub history_context_size: i64,
    pub compaction_enabled: bool,
    pub compaction_threshold: f64,
    pub compaction_circuit_breaker: i64,
    pub compaction_prompt_buffer: i64,
    pub display_name: Option<String>,
    pub username: Option<String>,
    pub stream_responses: bool,
    pub send_telemetry: bool,
}

static CURRENT: RwLock<Option<Arc<Config>>> = RwLock::new(None);

/// Loads `.env` from the working directory or a parent, then `~/.knik/.env` (the one an installed desktop app can
/// use). Variables already set win. Call it first in `main`, before other threads read the environment.
pub fn load_env_files() {
    let _ = dotenvy::dotenv();
    let _ = dotenvy::from_path(knik_dir().join(".env"));
}

/// `~/.knik`: the browser profile, the TTS model and the console's settings file live here.
pub fn knik_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".knik")
}

/// An env value read as a bool: only true, 1, yes and on (any case) are true.
pub fn parse_bool(value: &str) -> bool {
    matches!(value.to_lowercase().as_str(), "true" | "1" | "yes" | "on")
}

pub fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

pub fn env_bool(key: &str, default: bool) -> bool {
    std::env::var(key).map_or(default, |v| parse_bool(&v))
}

pub fn env_int(key: &str, default: i64) -> i64 {
    std::env::var(key).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

impl Config {
    pub fn from_env() -> Config {
        let values: Map<String, Value> = SETTINGS.iter().map(|s| (s.key.to_string(), s.read_env())).collect();
        serde_json::from_value(values.into()).expect("SETTINGS and Config list the same keys and types")
    }

    /// Make `config` the one `current()` returns for the rest of this process.
    pub fn install(config: Config) {
        *CURRENT.write().unwrap() = Some(Arc::new(config));
    }

    /// The config the app installed (env layered with its stored settings), else a fresh env config.
    pub fn current() -> Arc<Config> {
        let installed = CURRENT.read().unwrap().clone();
        installed.unwrap_or_else(|| Arc::new(Config::from_env()))
    }

    pub fn user_settings() -> impl Iterator<Item = &'static Setting> {
        SETTINGS.iter().filter(|s| s.user)
    }

    /// One definition per user setting, in declaration order.
    pub fn schema() -> Vec<Map<String, Value>> {
        Self::user_settings()
            .map(|s| {
                let definition = json!({
                    "key": s.key,
                    "type": s.kind.name(),
                    "nullable": s.nullable(),
                    "env": s.env,
                    "default": s.default.value(),
                    "label": s.label,
                    "description": s.description,
                    "options": s.options,
                    "secret": s.secret,
                    "group": s.group,
                    "minimum": s.minimum.map(whole_as_int),
                    "maximum": s.maximum.map(whole_as_int),
                });
                as_object(definition)
            })
            .collect()
    }

    /// `value` as the setting's type; an error for an unknown setting, a wrong type or a value out of range.
    pub fn coerce(key: &str, value: &Value) -> Result<Value, String> {
        let setting = Self::user_settings().find(|s| s.key == key).ok_or_else(|| format!("unknown setting '{key}'"))?;
        let value = match (setting.kind, value) {
            (_, Value::Null) if setting.nullable() => return Ok(Value::Null),
            (_, Value::Null) => return Err(format!("{key} cannot be empty")),
            (Kind::Bool, Value::Bool(_)) => value.clone(),
            (Kind::Str, Value::String(text)) => {
                if text.contains('\0') {
                    return Err(format!("{key} cannot contain a NUL character"));
                }
                if text.trim().is_empty() && !setting.nullable() {
                    return Err(format!("{key} cannot be empty"));
                }
                value.clone()
            }
            (Kind::Int, Value::Number(n)) if n.is_i64() => value.clone(),
            (Kind::Int, Value::Number(n)) if n.is_u64() => return Err(format!("{key} is out of range")),
            (Kind::Float, Value::Number(n)) => n.as_f64().into(),
            _ => return Err(format!("{key} must be {}", setting.kind.name())),
        };
        if let Some(options) = setting.options
            && !options.iter().any(|option| value == *option)
        {
            return Err(format!("{key} must be one of {}", options.join(", ")));
        }
        if let Some(number) = value.as_f64() {
            let too_low = setting.minimum.is_some_and(|min| number < min);
            let too_high = setting.maximum.is_some_and(|max| number > max);
            if too_low || too_high {
                return Err(match (setting.minimum, setting.maximum) {
                    (Some(min), Some(max)) => format!("{key} must be between {min} and {max}"),
                    (Some(min), None) => format!("{key} must be at least {min}"),
                    (None, max) => format!("{key} must be at most {}", max.unwrap_or_default()),
                });
            }
        }
        Ok(value)
    }

    /// Every override coerced to its setting's type; an error on the first one that is not valid.
    pub fn validate(overrides: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        overrides.iter().map(|(key, value)| Ok((key.clone(), Self::coerce(key, value)?))).collect()
    }

    /// The valid overrides, coerced; an invalid one, such as a stored key whose field was removed, is logged and
    /// left out rather than failing startup.
    pub fn accept(overrides: &Map<String, Value>) -> Map<String, Value> {
        let mut accepted = Map::new();
        for (key, value) in overrides {
            match Self::coerce(key, value) {
                Ok(value) => {
                    accepted.insert(key.clone(), value);
                }
                Err(e) => tracing::warn!("Ignoring setting: {e}"),
            }
        }
        accepted
    }

    /// A copy with the valid overrides applied (see `accept`).
    pub fn with_overrides(&self, overrides: &Map<String, Value>) -> Config {
        let mut values = self.to_map();
        values.extend(Self::accept(overrides));
        serde_json::from_value(values.into()).expect("accepted overrides have their field's type")
    }

    /// Every value by key.
    pub fn to_map(&self) -> Map<String, Value> {
        as_object(serde_json::to_value(self).expect("Config holds only plain values"))
    }

    pub fn browser_profile_path(&self) -> PathBuf {
        let Some(dir) = self.browser_profile_dir.as_deref().filter(|dir| !dir.is_empty()) else {
            return knik_dir().join("browser-profile");
        };
        match dir.strip_prefix("~/") {
            Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
            None => dir.into(),
        }
    }
}

fn as_object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => unreachable!("expected a JSON object, got {other}"),
    }
}

fn whole_as_int(number: f64) -> Value {
    if number.fract() == 0.0 { json!(number as i64) } else { json!(number) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_table_matches_the_config_fields() {
        // from_env panics when a row has no field or a wrong type; the count catches a field without a row.
        assert_eq!(Config::from_env().to_map().len(), SETTINGS.len());
        for setting in Config::user_settings() {
            let default = setting.default.value();
            assert_eq!(Config::coerce(setting.key, &default), Ok(default), "{}", setting.key);
        }
    }

    #[test]
    fn coerce_checks_type_range_and_options() {
        let error = |key: &str, value: Value| Config::coerce(key, &value).unwrap_err();
        assert_eq!(Config::coerce("temperature", &json!(1)), Ok(json!(1.0)));
        assert_eq!(Config::coerce("ai_model", &Value::Null), Ok(Value::Null));
        assert_eq!(error("temperature", json!(3)), "temperature must be between 0 and 2");
        assert_eq!(error("compaction_threshold", json!(0.01)), "compaction_threshold must be between 0.05 and 1");
        assert_eq!(error("max_tokens", json!(0)), "max_tokens must be at least 1");
        assert_eq!(error("max_tokens", json!(1.5)), "max_tokens must be int");
        assert_eq!(error("temperature", json!(true)), "temperature must be float");
        assert_eq!(error("browser_headless", json!(1)), "browser_headless must be bool");
        assert_eq!(error("ai_provider", json!("  ")), "ai_provider cannot be empty");
        assert_eq!(error("ai_provider", Value::Null), "ai_provider cannot be empty");
        assert_eq!(error("username", json!("a\0b")), "username cannot contain a NUL character");
        assert_eq!(error("db_pass", json!("x")), "unknown setting 'db_pass'");
        assert!(error("voice_name", json!("zz")).starts_with("voice_name must be one of af_heart, "));
    }

    #[test]
    fn overrides_skip_invalid_rows() {
        let overrides = as_object(json!({"temperature": 0.1, "ai_model": "m", "gone": 1, "max_tokens": "x"}));
        let config = Config::from_env().with_overrides(&overrides);
        assert_eq!((config.temperature, config.ai_model.as_deref()), (0.1, Some("m")));
    }
}
