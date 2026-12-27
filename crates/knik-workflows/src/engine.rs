//! Runs a workflow and records it: one execution row per run, one node row per node that ran.

use std::collections::HashMap;
use std::time::Instant;

use futures::future::join_all;
use knik_core::db::Workflow;
use knik_core::db::executions::{self, Outcome};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::{AiClientFactory, WorkflowError, definition, nodes};

/// Run the workflow and return the output of every node that ran.
///
/// Cancelling the token ends the run and records it as failed with the error `cancelled`; do not drop the future
/// instead, or the record stays 'running'.
pub(crate) async fn execute(
    workflow: &Workflow,
    inputs: Map<String, Value>,
    ai_client_factory: &AiClientFactory,
    cancel: &CancellationToken,
) -> Result<Map<String, Value>, WorkflowError> {
    tracing::info!("Starting execution for Workflow: {}", workflow.id);
    let inputs = Value::Object(inputs);
    let run = Run { id: executions::create(&workflow.id, &inputs).await?, ai_client_factory, cancel };
    let started = Instant::now();

    let mut result = run.all_nodes(&workflow.definition, inputs).await;
    if let Ok(outputs) = &result {
        let outcome = Outcome { status: "success", outputs: Some(outputs.clone().into()), ..timed(started) };
        if let Err(e) = executions::complete(run.id, outcome).await {
            result = Err(e.into());
        }
    }
    if let Err(error) = &result {
        let message = error.to_string();
        let outcome = Outcome { status: "failed", error_message: Some(&message), ..timed(started) };
        if let Err(e) = executions::complete(run.id, outcome).await {
            tracing::error!("Could not record failed execution {}: {e}", run.id);
        }
    }
    result
}

fn timed(started: Instant) -> Outcome<'static> {
    Outcome { duration_ms: Some(started.elapsed().as_millis() as i64), ..Default::default() }
}

struct Run<'a> {
    id: i32,
    ai_client_factory: &'a AiClientFactory,
    cancel: &'a CancellationToken,
}

impl Run<'_> {
    /// Level by level: all nodes whose predecessors are done run at once. When one fails, the rest of its level still
    /// finishes and is recorded, then the run fails.
    async fn all_nodes(&self, definition: &Value, inputs: Value) -> Result<Map<String, Value>, WorkflowError> {
        let definition = definition::validate(definition)?;
        let mut graph = Graph::new(&definition);
        let mut outputs = Map::new();
        let mut ready = graph.roots(&definition);
        while !ready.is_empty() {
            tracing::info!("Executing {} node(s) in parallel: {ready:?}", ready.len());
            let level = ready.iter().map(|id| {
                let mut node_inputs = Map::from_iter([("input".to_string(), inputs.clone())]);
                for previous in graph.previous(id) {
                    if let Some(output) = outputs.get(*previous) {
                        node_inputs.insert(previous.to_string(), Value::clone(output));
                    }
                }
                self.node(id, &definition["nodes"][*id], node_inputs)
            });
            let results = join_all(level).await;
            if self.cancel.is_cancelled() {
                return Err(WorkflowError::Failed("cancelled".into()));
            }
            let failed: Vec<&str> =
                ready.iter().zip(&results).filter(|(_, r)| r.is_none()).map(|(id, _)| *id).collect();
            if !failed.is_empty() {
                return Err(WorkflowError::Failed(format!("Node(s) failed: {}", failed.join(", "))));
            }

            let mut next = Vec::new();
            for (id, output) in ready.into_iter().zip(results.into_iter().flatten()) {
                let is_branch = definition["nodes"][id]["type"] == "ConditionalBranchNode";
                let taken = is_branch.then(|| output.get("result") == Some(&Value::Bool(true)));
                next.extend(graph.finish(id, taken));
                outputs.insert(id.to_string(), output.into());
            }
            ready = next;
        }
        Ok(outputs)
    }

    /// Run one node and record it. `None` when it failed; the error is in its record.
    async fn node(&self, id: &str, node: &Value, inputs: Map<String, Value>) -> Option<Map<String, Value>> {
        tracing::debug!("[{id}] Executing node");
        let started = Instant::now();
        let node_type = node["type"].as_str().unwrap_or_default();
        let result = nodes::execute(id, node, &inputs, self.ai_client_factory, self.cancel).await;
        let inputs = Value::Object(inputs);
        let error = match result {
            Ok(output) => {
                let outcome = Outcome { status: "success", outputs: Some(output.clone().into()), ..timed(started) };
                match executions::log_node(self.id, id, node_type, &inputs, outcome).await {
                    Ok(()) => return Some(output),
                    Err(e) => e.to_string(),
                }
            }
            // The run is recorded as cancelled; the node did not fail.
            Err(_) if self.cancel.is_cancelled() => return None,
            Err(e) => e,
        };
        tracing::error!("[{id}] Node execution failed: {error}");
        let outcome = Outcome { status: "failed", error_message: Some(&error), ..timed(started) };
        if let Err(e) = executions::log_node(self.id, id, node_type, &inputs, outcome).await {
            tracing::error!("[{id}] Failed to log node failure to DB: {e}");
        }
        None
    }
}

/// Which nodes still wait for which.
struct Graph<'a>(HashMap<&'a str, Links<'a>>);

#[derive(Default)]
struct Links<'a> {
    previous: Vec<&'a str>,
    /// The nodes after this one, each with the branch result its connection asks for.
    next: Vec<(&'a str, Option<&'a str>)>,
    /// How many connections into this node are not settled yet.
    waiting: usize,
    /// Whether something came through one of the settled ones; without that the node is skipped.
    reached: bool,
}

impl<'a> Graph<'a> {
    /// The graph of a valid definition.
    fn new(definition: &'a Value) -> Self {
        let mut links: HashMap<&str, Links> = HashMap::new();
        for connection in definition["connections"].as_array().into_iter().flatten() {
            let (Some(from), Some(to)) = (connection["from_id"].as_str(), connection["to_id"].as_str()) else {
                continue;
            };
            let condition = connection["condition"].as_str().filter(|condition| !condition.is_empty());
            links.entry(from).or_default().next.push((to, condition));
            let target = links.entry(to).or_default();
            target.previous.push(from);
            target.waiting += 1;
        }
        Graph(links)
    }

    fn roots(&self, definition: &'a Value) -> Vec<&'a str> {
        let ids = definition["nodes"].as_object().into_iter().flatten().map(|(id, _)| id.as_str());
        ids.filter(|id| self.0.get(id).is_none_or(|links| links.waiting == 0)).collect()
    }

    fn previous(&self, id: &str) -> &[&'a str] {
        self.0.get(id).map_or(&[], |links| &links.previous)
    }

    /// Settle the connections out of a node that ran and return the nodes that can run now. `taken` is the result of a
    /// branch node: a connection asking for the other one is not followed, and nodes reachable only through such
    /// connections are skipped.
    fn finish(&mut self, id: &str, taken: Option<bool>) -> Vec<&'a str> {
        let follows = |condition: Option<&str>| match (taken, condition) {
            (Some(taken), Some(condition)) => condition == if taken { "true" } else { "false" },
            _ => true,
        };
        let next = |graph: &Self, id: &str| graph.0.get(id).map(|links| links.next.clone()).unwrap_or_default();
        let mut settled: Vec<(&str, bool)> = next(self, id).into_iter().map(|(to, c)| (to, follows(c))).collect();
        let mut ready = Vec::new();
        let mut i = 0;
        while let Some(&(to, followed)) = settled.get(i) {
            i += 1;
            let links = self.0.entry(to).or_default();
            links.waiting -= 1;
            links.reached |= followed;
            if links.waiting > 0 {
                continue;
            }
            if links.reached {
                ready.push(to);
            } else {
                settled.extend(links.next.iter().map(|(after, _)| (*after, false)));
            }
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::Graph;
    use serde_json::{Value, json};

    /// `from>to` or `from>to:condition`, separated by spaces.
    fn definition(connections: &str) -> Value {
        let mut nodes = json!({});
        let mut edges = Vec::new();
        for connection in connections.split(' ') {
            let (from, to) = connection.split_once('>').unwrap();
            let (to, condition) = to.split_once(':').map_or((to, Value::Null), |(to, c)| (to, c.into()));
            nodes[from] = json!({"type": "StartNode"});
            nodes[to] = json!({"type": "StartNode"});
            edges.push(json!({"from_id": from, "to_id": to, "condition": condition}));
        }
        json!({"nodes": nodes, "connections": edges})
    }

    #[test]
    fn a_node_waits_for_all_its_predecessors() {
        let definition = definition("a>c b>c c>d");
        let mut graph = Graph::new(&definition);
        assert_eq!(graph.roots(&definition), ["a", "b"]);
        assert_eq!(graph.previous("c"), ["a", "b"]);
        assert!(graph.finish("a", None).is_empty());
        assert_eq!(graph.finish("b", None), ["c"]);
        assert_eq!(graph.finish("c", None), ["d"]);
        assert!(graph.finish("d", None).is_empty());
    }

    #[test]
    fn what_only_an_untaken_branch_reaches_is_skipped() {
        // The merge after both branches still runs; so does what an unconditional connection leads to.
        let definition = definition("if>yes:true if>no:false no>no2 yes>merge no2>merge no2>dead if>always");
        for (taken, ready) in [(true, ["yes", "always"]), (false, ["no", "always"])] {
            let mut graph = Graph::new(&definition);
            assert_eq!(graph.finish("if", Some(taken)), ready);
            if taken {
                assert_eq!(graph.finish("yes", None), ["merge"]);
            } else {
                assert_eq!(graph.finish("no", None), ["no2"]);
                assert_eq!(graph.finish("no2", None), ["merge", "dead"]);
            }
        }
    }

    #[test]
    fn a_skipped_node_can_settle_the_last_connection_of_a_merge() {
        let definition = definition("a>if a>merge if>x:true x>merge");
        let mut graph = Graph::new(&definition);
        assert_eq!(graph.finish("a", None), ["if"]);
        assert_eq!(graph.finish("if", Some(false)), ["merge"]);
    }

    #[test]
    fn both_branches_may_lead_to_the_same_node() {
        let definition = definition("if>end:true if>end:false");
        for taken in [true, false] {
            assert_eq!(Graph::new(&definition).finish("if", Some(taken)), ["end"]);
        }
    }
}
