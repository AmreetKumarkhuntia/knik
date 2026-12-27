use knik_core::db::DbError;
use serde_json::{Map, Value};

/// Why a workflow or schedule request could not be carried out. Callers branch on the kind, never on the message.
#[derive(Debug, thiserror::Error)]
pub enum WorkflowError {
    /// No workflow or schedule has the given id.
    #[error("{message}")]
    NotFound { message: String, extra: Map<String, Value> },
    /// The input is missing or invalid (a workflow definition, schedule description or timezone).
    #[error("{message}")]
    Invalid { message: String, extra: Map<String, Value> },
    #[error(transparent)]
    Db(#[from] DbError),
    /// A node of the workflow failed.
    #[error("{0}")]
    Failed(String),
}

impl WorkflowError {
    /// The `{"error": message, ...context}` object the AI tools return to the model.
    pub fn to_value(&self) -> Value {
        let mut value = Map::from_iter([("error".to_string(), Value::String(self.to_string()))]);
        if let WorkflowError::NotFound { extra, .. } | WorkflowError::Invalid { extra, .. } = self {
            value.extend(extra.clone());
        }
        value.into()
    }
}
