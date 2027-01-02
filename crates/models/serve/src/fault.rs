//! What goes wrong with a request, as `OpenAI`'s API tells it.

use std::fmt::Display;

use hyper::StatusCode;
use serde_json::json;

/// Why a request is not answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fault {
    status: StatusCode,
    why: String,
}

impl Fault {
    pub(crate) const fn new(status: StatusCode, why: String) -> Self {
        Self { status, why }
    }

    /// The request is not as it should be.
    pub(crate) const fn wrong(why: String) -> Self {
        Self::new(StatusCode::BAD_REQUEST, why)
    }

    /// The request wants a `value` of `parameter` that this server does not know.
    pub(crate) fn cannot(parameter: &str, value: &str) -> Self {
        Self::wrong(format!("this server knows no {parameter} {value}"))
    }

    /// The server failed.
    pub(crate) fn broken(why: &dyn Display) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, why.to_string())
    }

    /// The HTTP status that says it.
    pub(crate) const fn status(&self) -> StatusCode {
        self.status
    }

    /// The same in JSON.
    pub(crate) fn told(&self) -> serde_json::Value {
        let kind = if self.status.is_client_error() {
            "invalid_request_error"
        } else {
            "server_error"
        };
        json!({ "error": { "message": self.why, "type": kind, "param": null, "code": null } })
    }
}
