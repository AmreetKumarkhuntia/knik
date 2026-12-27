//! What a failed request answers: a status and a `{"detail": ...}` body.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use knik_core::db::DbError;
use knik_workflows::WorkflowError;
use serde_json::{Map, Value};

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    body: Map<String, Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<Value>) -> Self {
        ApiError { status, body: Map::from_iter([("detail".to_string(), detail.into())]) }
    }

    pub fn not_found(detail: impl Into<Value>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }
}

/// 503, so clients can tell a database failure from a bug and retry later.
impl From<DbError> for ApiError {
    fn from(error: DbError) -> Self {
        tracing::warn!("Request failed, database error: {error}");
        let detail = match error {
            DbError::Unavailable(_) => "Database unavailable".to_string(),
            DbError::Query(_) => format!("Database error: {error}"),
        };
        Self::new(StatusCode::SERVICE_UNAVAILABLE, detail)
    }
}

impl From<WorkflowError> for ApiError {
    fn from(error: WorkflowError) -> Self {
        let message = error.to_string();
        match error {
            WorkflowError::NotFound { .. } => Self::not_found(message),
            // What the validator can point at ("details": the node, the available functions...) sits beside the message.
            WorkflowError::Invalid { extra, .. } => {
                let mut rejected = Self::new(StatusCode::BAD_REQUEST, message);
                rejected.body.extend(extra.into_iter().filter(|(_, value)| !value.is_null()));
                rejected
            }
            WorkflowError::Db(error) => error.into(),
            WorkflowError::Failed(_) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, message),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(self.body)).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            // A 401 must name a scheme and API keys have no standard one.
            response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("APIKey"));
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_rejected_definition_answers_400_with_its_details() {
        let extra =
            Map::from_iter([("details".to_string(), json!({"node_id": "a"})), ("hint".to_string(), Value::Null)]);
        let error = ApiError::from(WorkflowError::Invalid { message: "bad".into(), extra });
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(Value::Object(error.body), json!({"detail": "bad", "details": {"node_id": "a"}}));
    }

    #[test]
    fn an_outage_answers_503_without_the_connection_details() {
        let error = ApiError::from(WorkflowError::Db(DbError::Unavailable("Postgres unavailable: secret host".into())));
        assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(Value::Object(error.body), json!({"detail": "Database unavailable"}));
    }
}
