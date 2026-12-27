use std::collections::HashSet;
use std::fmt::Display;
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use knik_ai::ToolProvider;
use serde_json::{Map, Value, json};
use tracing::{info, warn};

use crate::args::{self, Args};
use crate::browser;
use crate::consent::{ConsentGate, ConsentReply, ConsentRequest};

/// A set of related tools. Each registry has its own instance, so a group can hold state (the browser).
#[async_trait]
pub trait ToolGroup: Send + Sync {
    fn name(&self) -> &'static str;

    /// Whether the user is asked before any of its tools runs.
    fn needs_consent(&self) -> bool;

    fn definitions(&self) -> Vec<Value>;

    async fn execute(&self, tool: &str, args: Args) -> Value;

    async fn cleanup(&self) {}
}

/// Every registry still in use, for `cleanup_all`.
static LIVE: Mutex<Vec<Weak<ToolRegistry>>> = Mutex::new(Vec::new());

/// The tools and consent state one AI client works with.
pub struct ToolRegistry {
    /// Each group with the definitions of its enabled tools.
    groups: Vec<(Box<dyn ToolGroup>, Vec<Value>)>,
    gate: Option<Arc<dyn ConsentGate>>,
    /// The tools the user answered "yes to all" for.
    approved: Mutex<HashSet<String>>,
}

impl ToolRegistry {
    /// A group with every tool disabled is not kept.
    pub(crate) fn new(
        groups: Vec<Box<dyn ToolGroup>>,
        gate: Option<Arc<dyn ConsentGate>>,
        disabled: &HashSet<String>,
    ) -> Arc<Self> {
        let offered = |tool: &str| tool != browser::NOT_OFFERED && !disabled.contains(tool);
        let groups = groups
            .into_iter()
            .map(|group| {
                let mut definitions = group.definitions();
                definitions.retain(|definition| offered(name_of(definition)));
                (group, definitions)
            })
            .filter(|(_, definitions)| !definitions.is_empty())
            .collect();
        let registry = Arc::new(ToolRegistry { groups, gate, approved: Mutex::default() });
        let mut live = LIVE.lock().unwrap();
        live.retain(|other| other.strong_count() > 0);
        live.push(Arc::downgrade(&registry));
        registry
    }

    fn find(&self, tool: &str) -> Option<(&dyn ToolGroup, &Value)> {
        self.groups.iter().find_map(|(group, definitions)| {
            let definition = definitions.iter().find(|definition| name_of(definition) == tool)?;
            Some((group.as_ref(), definition))
        })
    }

    async fn is_allowed(&self, tool: &str, args: &Map<String, Value>) -> bool {
        let Some(gate) = &self.gate else { return true };
        if self.approved.lock().unwrap().contains(tool) {
            return true;
        }
        info!("Consent required for {tool}, requesting approval...");
        match gate.request(ConsentRequest { tool_name: tool.to_string(), args: args.clone() }).await {
            ConsentReply::YesAll => {
                self.approved.lock().unwrap().insert(tool.to_string());
                info!("Consent granted for all future {tool} calls");
                true
            }
            ConsentReply::Yes => {
                info!("Consent granted for {tool} (this call only)");
                true
            }
            ConsentReply::No => {
                warn!("Consent denied for {tool}");
                false
            }
        }
    }
}

#[async_trait]
impl ToolProvider for ToolRegistry {
    fn definitions(&self) -> Vec<Value> {
        self.groups.iter().flat_map(|(_, definitions)| definitions).cloned().collect()
    }

    async fn execute(&self, name: &str, args: Map<String, Value>) -> Value {
        let Some((group, definition)) = self.find(name) else {
            warn!("Tool Error: there is no tool {name}");
            return no_implementation(name);
        };
        let schema = &definition["parameters"];
        let args = match args::check(schema, args) {
            Ok(args) => args,
            Err(problems) => {
                warn!("Tool Error: {name} -> {problems}");
                return error(format!("Invalid arguments for {name}: {problems}"));
            }
        };
        let shown = Value::Object(args.clone());
        info!("Tool Input: {name}({shown})");
        if group.needs_consent() && !self.is_allowed(name, &args).await {
            return error(format!("Permission denied for {name}"));
        }
        let result = group.execute(name, Args::new(schema, args)).await;
        info!("Tool Output: {name} -> {result}");
        result
    }

    async fn cleanup(&self) {
        for (group, _) in &self.groups {
            group.cleanup().await;
        }
        self.revoke_approvals();
    }

    fn revoke_approvals(&self) {
        let revoked = std::mem::take(&mut *self.approved.lock().unwrap());
        info!("Revoked tool approvals: {revoked:?}");
    }
}

/// Clean up every live registry, for app shutdown.
pub async fn cleanup_all() {
    let registries: Vec<_> = LIVE.lock().unwrap().iter().filter_map(Weak::upgrade).collect();
    futures::future::join_all(registries.iter().map(|registry| registry.cleanup())).await;
}

pub fn name_of(definition: &Value) -> &str {
    definition["name"].as_str().unwrap_or_default()
}

/// The result that tells the model a call failed.
pub fn error(message: impl Display) -> Value {
    json!({"error": message.to_string()})
}

pub fn no_implementation(tool: &str) -> Value {
    error(format!("No implementation found for tool: {tool}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_tool_registry;

    /// Gives the scripted answers in order, then "no", and records what it was asked.
    #[derive(Default)]
    struct Gate {
        replies: Mutex<Vec<ConsentReply>>,
        asked: Mutex<Vec<ConsentRequest>>,
    }

    #[async_trait]
    impl ConsentGate for Gate {
        async fn request(&self, request: ConsentRequest) -> ConsentReply {
            self.asked.lock().unwrap().push(request);
            self.replies.lock().unwrap().pop().unwrap_or(ConsentReply::No)
        }
    }

    impl Gate {
        fn times_asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }
    }

    fn gated(mut replies: Vec<ConsentReply>) -> (Arc<ToolRegistry>, Arc<Gate>) {
        replies.reverse();
        let gate = Arc::new(Gate { replies: Mutex::new(replies), asked: Mutex::default() });
        (create_tool_registry(Some(gate.clone()), &HashSet::new()), gate)
    }

    async fn call(registry: &ToolRegistry, tool: &str, args: Value) -> Value {
        registry.execute(tool, args.as_object().unwrap().clone()).await
    }

    fn names(registry: &ToolRegistry) -> Vec<String> {
        registry.definitions().iter().map(|definition| name_of(definition).to_string()).collect()
    }

    #[tokio::test]
    async fn yes_is_for_one_call_and_no_denies_it() {
        let (registry, gate) = gated(vec![ConsentReply::Yes, ConsentReply::No, ConsentReply::Yes]);
        let here = json!({"path": "."});
        assert_eq!(call(&registry, "file_info", here.clone()).await["success"], true);
        let denied = json!({"error": "Permission denied for file_info"});
        assert_eq!(call(&registry, "file_info", here.clone()).await, denied);
        assert_eq!(call(&registry, "file_info", here).await["success"], true);
        assert_eq!(gate.times_asked(), 3);
    }

    // cleanup_all() revokes the approvals of every registry in the process, so no other test may rely on them.
    #[tokio::test]
    async fn yes_to_all_lasts_until_it_is_revoked() {
        use ConsentReply::{No, YesAll};
        let (registry, gate) = gated(vec![YesAll, No, YesAll, YesAll]);
        let here = json!({"path": "."});
        for _ in 0..3 {
            assert_eq!(call(&registry, "file_info", here.clone()).await["success"], true);
        }
        assert_eq!(gate.times_asked(), 1);
        // Another tool is not covered.
        assert!(call(&registry, "list_directory", json!({"directory_path": "."})).await["error"].is_string());
        assert_eq!(gate.times_asked(), 2);

        registry.revoke_approvals();
        call(&registry, "file_info", here.clone()).await;
        assert_eq!(gate.times_asked(), 3);
        cleanup_all().await;
        call(&registry, "file_info", here.clone()).await;
        assert_eq!(gate.times_asked(), 4);
        registry.cleanup().await;
        call(&registry, "file_info", here).await;
        assert_eq!(gate.times_asked(), 5);
    }

    #[tokio::test]
    async fn asks_only_for_calls_that_can_run_and_need_it() {
        let (registry, gate) = gated(vec![]);
        assert_eq!(call(&registry, "reverse_string", json!({"text": "aé"})).await, "éa");
        let missing = call(&registry, "run_shell_command", json!({"timeout": "soon"})).await;
        assert_eq!(
            missing["error"],
            "Invalid arguments for run_shell_command: command: Field required; timeout: Input should be a valid integer"
        );
        for tool in ["nope", "browser_screenshot"] {
            let expected = format!("No implementation found for tool: {tool}");
            assert_eq!(call(&registry, tool, json!({})).await["error"], expected);
        }
        assert_eq!(gate.times_asked(), 0);
    }

    #[tokio::test]
    async fn the_gate_sees_the_checked_arguments() {
        let (registry, gate) = gated(vec![]);
        call(&registry, "run_shell_command", json!({"timeout": "5", "note": "hidden", "command": "ls"})).await;
        let asked = gate.asked.lock().unwrap();
        assert_eq!(Value::Object(asked[0].args.clone()).to_string(), r#"{"command":"ls","timeout":5}"#);
    }

    #[test]
    fn disabled_tools_are_left_out() {
        let all = create_tool_registry(None, &HashSet::new());
        assert_eq!(names(&all).len(), 30);
        assert!(!names(&all).contains(&browser::NOT_OFFERED.to_string()));

        let disabled = HashSet::from(["run_shell_command", "word_count"].map(String::from));
        let some = create_tool_registry(None, &disabled);
        assert_eq!(names(&some).len(), 28);
        assert!(names(&some).contains(&"extract_emails".to_string()));
        assert!(some.groups.iter().all(|(group, _)| group.name() != "shell"));
    }

    #[test]
    fn a_registry_nobody_holds_is_dropped() {
        let registry = create_tool_registry(None, &HashSet::new());
        let weak = Arc::downgrade(&registry);
        drop(registry);
        assert!(weak.upgrade().is_none());
    }
}
