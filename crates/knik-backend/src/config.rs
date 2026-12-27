//! The access settings of the web API, read from the environment once at startup.

use knik_core::config::env_or;

/// The React dev server and the desktop app's window (its origin differs between Windows and the other systems).
const DEFAULT_CORS_ORIGINS: &[&str] =
    &["http://localhost:8020", "http://127.0.0.1:8020", "http://tauri.localhost", "tauri://localhost"];

pub struct WebConfig {
    /// Origins whose pages may call the API from a browser; "*" lets any page in, but without credentials.
    pub cors_origins: Vec<String>,
    /// Whether web chats run the tools that need the user's approval. The web app cannot ask for it, so they are
    /// either refused or run unasked.
    pub allow_tools: bool,
    /// Whether every /api route needs a stored API key in the X-API-Key header.
    pub require_api_key: bool,
}

impl WebConfig {
    pub fn from_env() -> Self {
        WebConfig {
            cors_origins: cors_origins(std::env::var("KNIK_WEB_CORS_ORIGINS").ok()),
            allow_tools: allow_tools(&env_or("KNIK_WEB_TOOL_CONSENT", "deny")),
            require_api_key: require_api_key(&env_or("KNIK_WEB_REQUIRE_API_KEY", "")),
        }
    }
}

fn cors_origins(value: Option<String>) -> Vec<String> {
    match value {
        None => DEFAULT_CORS_ORIGINS.iter().map(|origin| origin.to_string()).collect(),
        Some(list) => list.split(',').map(str::trim).filter(|o| !o.is_empty()).map(str::to_string).collect(),
    }
}

/// Anything but an explicit "allow" refuses, so a typo never runs tools unasked.
fn allow_tools(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("allow")
}

/// Anything but a recognised "off" checks keys, so a typo never opens the API.
fn require_api_key(value: &str) -> bool {
    match value.trim().to_lowercase().as_str() {
        "" | "false" | "0" | "no" | "off" => false,
        "true" | "1" | "yes" | "on" => true,
        _ => {
            tracing::warn!("KNIK_WEB_REQUIRE_API_KEY={value:?} is not true or false; checking API keys");
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cors_origins_are_a_comma_separated_list() {
        assert_eq!(cors_origins(None), DEFAULT_CORS_ORIGINS);
        assert_eq!(cors_origins(Some(" https://a.example, http://b:1 ,,".into())), ["https://a.example", "http://b:1"]);
        assert!(cors_origins(Some(String::new())).is_empty());
    }

    #[test]
    fn a_typo_never_opens_anything() {
        for (value, allowed) in [("allow", true), (" ALLOW ", true), ("deny", false), ("yes", false), ("", false)] {
            assert_eq!(allow_tools(value), allowed, "{value}");
        }
        for (value, checked) in
            [("", false), (" Off ", false), ("0", false), (" TRUE ", true), ("1", true), ("ture", true)]
        {
            assert_eq!(require_api_key(value), checked, "{value}");
        }
    }
}
