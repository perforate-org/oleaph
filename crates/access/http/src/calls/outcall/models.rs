//! The models that a node reaches for its apps.
//!
//! An app asks them at one host, [`MODELS`](oleaph_storage::MODELS), as the
//! APIs of `OpenAI` and Anthropic have it, and names the model in the body. The
//! node sends the request on to the server that has that model, with the
//! key that the server wants: no app sees either.

use std::collections::BTreeMap;
use std::str::FromStr;

use hyper::Uri;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, HeaderValue};
use oleaph_storage::{Header, Method, Request, Response};
use serde::Deserialize;
use serde_json::json;

/// The models that a node reaches, by their names.
///
/// Its text has a model on each line, `<name> <url>` or `<name> <url> <key>`,
/// apart from blank lines and lines that start with `#`. The URL is where the
/// server's API begins, such as `http://10.0.0.5:8000/v1`:
///
/// ```
/// use oleaph_http::Models;
///
/// let models: Models = "# on our own machine\nqwen3-8b http://10.0.0.5:8000/v1\n".parse()?;
/// assert!("qwen3-8b".parse::<Models>().is_err());
/// # drop(models);
/// # Ok::<(), oleaph_http::BadModels>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Models(BTreeMap<Box<str>, Server>);

/// The server that has a model.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Server {
    /// Where its API begins, without a slash at its end.
    base: Box<str>,
    key: Option<Key>,
}

/// What a server wants to be shown.
#[derive(Clone, PartialEq, Eq)]
struct Key(Box<str>);

/// Nothing of it.
impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Why the text of [`Models`] does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadModels {
    /// A line is not `<name> <url>` or `<name> <url> <key>`.
    #[error("line {0} is not `<name> <url>` or `<name> <url> <key>`")]
    Line(usize),
    /// A URL is none of a server.
    #[error("line {0}: the URL is not as http://10.0.0.5:8000/v1")]
    Url(usize),
    /// Two lines name the same model.
    #[error("line {0} names a model that an earlier line names")]
    Twice(usize),
}

impl FromStr for Models {
    type Err = BadModels;

    fn from_str(text: &str) -> Result<Self, BadModels> {
        let mut models = BTreeMap::new();
        for (at, line) in (1_usize..).zip(text.lines()) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut words = line.split_whitespace();
            let (Some(name), Some(url), key, None) =
                (words.next(), words.next(), words.next(), words.next())
            else {
                return Err(BadModels::Line(at));
            };
            let server = Server {
                base: base(url).ok_or(BadModels::Url(at))?,
                key: key.map(|key| Key(key.into())),
            };
            if models.insert(name.into(), server).is_some() {
                return Err(BadModels::Twice(at));
            }
        }
        Ok(Self(models))
    }
}

/// `url` without a slash at its end, if an API can begin there.
fn base(url: &str) -> Option<Box<str>> {
    let uri: Uri = url.parse().ok()?;
    let speaks = matches!(uri.scheme_str(), Some("http" | "https"));
    let begins = speaks && uri.host().is_some() && uri.query().is_none();
    begins.then(|| url.trim_end_matches('/').into())
}

/// What an API asks a model for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Api {
    /// As `OpenAI` has it, below where its API begins.
    OpenAi(&'static str),
    /// As Anthropic has it.
    Messages,
}

impl Api {
    const ALL: [Self; 5] = [
        Self::OpenAi("/chat/completions"),
        Self::OpenAi("/responses"),
        Self::OpenAi("/completions"),
        Self::OpenAi("/embeddings"),
        Self::Messages,
    ];

    /// Its path below where the API begins.
    const fn path(self) -> &'static str {
        match self {
            Self::OpenAi(path) => path,
            Self::Messages => "/messages",
        }
    }

    /// The header that shows a server `key`.
    fn showing(self, key: &Key) -> Header {
        match self {
            Self::OpenAi(_) => {
                let bearer = format!("Bearer {}", key.0);
                (AUTHORIZATION.as_str().into(), bearer.into_bytes())
            }
            Self::Messages => (KEY.into(), key.0.as_bytes().to_vec()),
        }
    }
}

/// The header in which Anthropic's API takes a key.
const KEY: &str = "x-api-key";

/// What a body says of the model it asks.
#[derive(Deserialize)]
struct Asking {
    model: String,
}

/// What becomes of a request for a model.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Routed {
    /// A server answers this.
    To(Request),
    /// The node answers so itself.
    Here(Response),
}

impl Models {
    /// What becomes of `request`, which asks for `path`.
    pub(super) fn route(&self, request: &Request, path: &str) -> Routed {
        self.routed(request, path)
            .unwrap_or_else(|refused| Routed::Here(refused.response()))
    }

    fn routed(&self, request: &Request, path: &str) -> Result<Routed, Refused> {
        let path = path.split_once('?').map_or(path, |(path, _)| path);
        let asked = path.strip_prefix("/v1").ok_or(Refused::Path)?;
        if request.method() == Method::Get && asked == "/models" {
            return Ok(Routed::Here(self.listed()));
        }
        let mut apis = Api::ALL.into_iter();
        let api = apis.find(|api| api.path() == asked).ok_or(Refused::Path)?;
        if request.method() != Method::Post {
            return Err(Refused::Path);
        }
        let asking: Asking =
            serde_json::from_slice(request.body()).map_err(|_| Refused::Modelless)?;
        let server = self.0.get(asking.model.as_str());
        let server = server.ok_or(Refused::Unknown(asking.model))?;
        // What the app says of itself is not for the server, and the key that a
        // library insists on is no key of it.
        let own = [AUTHORIZATION.as_str(), KEY, COOKIE.as_str()];
        let headers = request.headers().iter();
        let headers =
            headers.filter(|(name, _)| !own.iter().any(|own| name.eq_ignore_ascii_case(own)));
        let key = server.key.as_ref().map(|key| api.showing(key));
        let headers = headers.cloned().chain(key).collect();
        let url = format!("{}{asked}", server.base);
        let sent = Request::new(Method::Post, &url, request.limit());
        Ok(Routed::To(
            sent.with_headers(headers)
                .with_body(request.body().to_vec()),
        ))
    }

    /// Their names, as `OpenAI`'s API lists them.
    fn listed(&self) -> Response {
        let models = self.0.keys().map(
            |name| json!({ "id": name, "object": "model", "created": 0, "owned_by": "oleaph" }),
        );
        let models: Vec<_> = models.collect();
        told(200, &json!({ "object": "list", "data": models }))
    }
}

/// Why no server is asked.
#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error(
        "ask for /v1/chat/completions, /v1/responses, /v1/completions, /v1/embeddings or \
         /v1/messages with POST, or for /v1/models with GET"
    )]
    Path,
    #[error("the body is not JSON that names a `model`")]
    Modelless,
    #[error("the node that sends this reaches no model called `{0}`: its `--models` lists them")]
    Unknown(String),
}

impl Refused {
    /// As the APIs say it.
    fn response(&self) -> Response {
        let (status, code) = match self {
            Self::Path => (404, "not_found"),
            Self::Modelless => (400, "invalid_body"),
            Self::Unknown(_) => (404, "model_not_found"),
        };
        let error = json!({
            "message": self.to_string(),
            "type": "invalid_request_error",
            "param": null,
            "code": code,
        });
        told(status, &json!({ "type": "error", "error": error }))
    }
}

/// An answer of `status` that says `body`.
fn told(status: u16, body: &serde_json::Value) -> Response {
    let json = HeaderValue::from_static("application/json");
    let headers = vec![(CONTENT_TYPE.as_str().into(), json.as_bytes().to_vec())];
    Response::new(status, headers, body.to_string().into_bytes())
}

#[cfg(test)]
mod tests;
