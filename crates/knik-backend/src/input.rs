//! Reading request bodies and parameters. Invalid input answers 422 with `{"detail": [{"loc", "msg", "type"}]}`.

use std::collections::HashMap;
use std::fmt::Display;
use std::ops::RangeInclusive;
use std::str::FromStr;

use axum::body::Bytes;
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::error::ApiError;

fn invalid(loc: Value, kind: &str, message: impl Display) -> ApiError {
    let detail = json!([{"loc": loc, "msg": message.to_string(), "type": kind}]);
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

/// A JSON object. Its fields are read one at a time, so an error names the field that is wrong.
#[derive(Debug)]
pub struct Body(pub Map<String, Value>);

impl Body {
    pub fn parse(bytes: &[u8]) -> Result<Self, ApiError> {
        if bytes.is_empty() {
            return Err(invalid(json!(["body"]), "missing", "Field required"));
        }
        match serde_json::from_slice(bytes) {
            Ok(Value::Object(fields)) => Ok(Body(fields)),
            Ok(_) => Err(invalid(json!(["body"]), "dict_type", "Input should be a valid dictionary")),
            Err(e) => Err(invalid(json!(["body", e.column()]), "json_invalid", format!("JSON decode error: {e}"))),
        }
    }

    pub fn required<T: DeserializeOwned>(&mut self, field: &str) -> Result<T, ApiError> {
        self.optional(field)?.ok_or_else(|| invalid(json!(["body", field]), "missing", "Field required"))
    }

    /// `None` when the field is left out or null.
    pub fn optional<T: DeserializeOwned>(&mut self, field: &str) -> Result<Option<T>, ApiError> {
        let Some(value) = self.0.remove(field) else {
            return Ok(None);
        };
        serde_json::from_value(value).map_err(|e| invalid(json!(["body", field]), "type_error", e))
    }
}

impl<S: Send + Sync> FromRequest<S> for Body {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        let bytes = Bytes::from_request(request, state).await;
        Self::parse(&bytes.map_err(|e| ApiError::new(e.status(), e.body_text()))?)
    }
}

/// The query string.
pub struct Params(pub HashMap<String, String>);

impl Params {
    pub fn text(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn int<T>(&self, name: &str, range: RangeInclusive<T>) -> Result<Option<T>, ApiError>
    where
        T: FromStr + PartialOrd + Display,
    {
        self.text(name).map(|raw| int("query", name, raw, range)).transpose()
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Params {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        match Query::from_request_parts(parts, state).await {
            Ok(Query(params)) => Ok(Params(params)),
            Err(e) => Err(invalid(json!(["query"]), "query_invalid", e.body_text())),
        }
    }
}

/// An id in the path; ids are Postgres integers.
pub fn path_id(name: &str, raw: &str) -> Result<i32, ApiError> {
    int("path", name, raw, i32::MIN..=i32::MAX)
}

fn int<T>(source: &str, name: &str, raw: &str, range: RangeInclusive<T>) -> Result<T, ApiError>
where
    T: FromStr + PartialOrd + Display,
{
    let loc = json!([source, name]);
    let Ok(number) = raw.trim().parse::<T>() else {
        return Err(invalid(loc, "int_parsing", "Input should be a valid integer"));
    };
    if number < *range.start() {
        let message = format!("Input should be greater than or equal to {}", range.start());
        return Err(invalid(loc, "greater_than_equal", message));
    }
    if number > *range.end() {
        let message = format!("Input should be less than or equal to {}", range.end());
        return Err(invalid(loc, "less_than_equal", message));
    }
    Ok(number)
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::response::IntoResponse;

    use super::*;

    async fn detail<T: std::fmt::Debug>(result: Result<T, ApiError>) -> (Value, Value) {
        let response = result.unwrap_err().into_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 10_000).await.unwrap()).unwrap();
        (body["detail"][0]["loc"].clone(), body["detail"][0]["type"].clone())
    }

    #[tokio::test]
    async fn a_bad_body_names_what_is_wrong() {
        assert_eq!(detail(Body::parse(b"")).await, (json!(["body"]), json!("missing")));
        assert_eq!(detail(Body::parse(b"[1]")).await, (json!(["body"]), json!("dict_type")));
        assert_eq!(detail(Body::parse(b"{\"a\"")).await.1, "json_invalid");

        let mut body = Body::parse(br#"{"title": null, "message": 3}"#).unwrap();
        assert_eq!(body.optional::<String>("title").unwrap(), None);
        assert_eq!(detail(body.required::<String>("message")).await, (json!(["body", "message"]), json!("type_error")));
        assert_eq!(detail(body.required::<String>("message")).await, (json!(["body", "message"]), json!("missing")));
    }

    #[tokio::test]
    async fn numbers_are_bounded() {
        let params = Params(HashMap::from([("limit".to_string(), "20".to_string())]));
        assert_eq!(params.int("limit", 1..=100).unwrap(), Some(20));
        assert_eq!(params.int("offset", 0..=100).unwrap(), None);
        assert_eq!(detail(params.int("limit", 1..=10)).await, (json!(["query", "limit"]), json!("less_than_equal")));
        assert_eq!(detail(params.int("limit", 30..=40)).await.1, "greater_than_equal");
        assert_eq!(detail(path_id("schedule_id", "99999999999")).await.1, "int_parsing");
    }
}
