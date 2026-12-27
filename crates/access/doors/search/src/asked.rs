//! What a request asks.

use std::net::IpAddr;

use hyper::header::{HOST, ORIGIN};
use hyper::http::uri::Authority;
use hyper::{HeaderMap, Method};
use oleaph_web::unescaped_text;
use serde::Deserialize;
use serde_json::Value;

use crate::MOST_BODY;
use crate::document::{BadId, Document, Id, Undocumented};
use crate::name::{BadIndexName, IndexName};
use crate::shelf::Search;

/// What a request asks of the indexes.
#[derive(Debug)]
pub(crate) enum Asked {
    /// Whether the server answers.
    Health,
    /// The names of the indexes.
    Names,
    /// To remove an index.
    Drop(IndexName),
    /// To put documents into an index.
    Put(IndexName, Vec<Document>),
    /// A document.
    Get(IndexName, Id),
    /// To remove documents.
    Remove(IndexName, Vec<Id>),
    /// A search.
    Search(IndexName, Search),
}

/// Why a request asks for nothing.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unasked {
    #[error("requests from web pages, and to another host than this machine, are not answered")]
    Elsewhere,
    #[error("the body is longer than {MOST_BODY} bytes")]
    TooLong,
    #[error("there is nothing at this path")]
    Path,
    #[error("this path does not take this method")]
    Method,
    #[error(transparent)]
    Name(#[from] BadIndexName),
    #[error(transparent)]
    Id(#[from] BadId),
    #[error(transparent)]
    Documents(#[from] Undocumented),
    #[error("the body does not read: {0}")]
    Body(#[from] serde_json::Error),
    #[error("limit is 1 to {}", Search::MOST)]
    Limit,
}

/// The body of a search.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Searching {
    q: String,
    #[serde(default = "Searching::limit")]
    limit: u16,
}

impl Searching {
    const fn limit() -> u16 {
        Search::DEFAULT_LIMIT
    }
}

/// The body that names documents to remove.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Removing {
    ids: Vec<Value>,
}

impl Asked {
    /// What a request of `method` to `path` with `body` asks for.
    pub(crate) fn new(method: &Method, path: &str, body: &[u8]) -> Result<Self, Unasked> {
        let parts: Vec<&str> = path.split('/').skip(1).collect();
        match parts.as_slice() {
            ["health"] => on(method, &Method::GET, || Ok(Self::Health)),
            ["indexes"] => on(method, &Method::GET, || Ok(Self::Names)),
            ["indexes", index] => on(method, &Method::DELETE, || Ok(Self::Drop(index.parse()?))),
            ["indexes", index, "documents"] => on(method, &Method::POST, || {
                Ok(Self::Put(index.parse()?, Document::all(body)?))
            }),
            ["indexes", index, "documents", "delete"] if method == Method::POST => {
                let removing: Removing = serde_json::from_slice(body)?;
                let ids = removing.ids.iter().map(Id::of).collect::<Result<_, _>>()?;
                Ok(Self::Remove(index.parse()?, ids))
            }
            ["indexes", index, "documents", id] => {
                let id: Id = unescaped_text(id).ok_or(BadId)?.parse()?;
                match *method {
                    Method::GET => Ok(Self::Get(index.parse()?, id)),
                    Method::DELETE => Ok(Self::Remove(index.parse()?, vec![id])),
                    _ => Err(Unasked::Method),
                }
            }
            ["indexes", index, "search"] => on(method, &Method::POST, || {
                let searching: Searching = serde_json::from_slice(body)?;
                if !(1..=Search::MOST).contains(&searching.limit) {
                    return Err(Unasked::Limit);
                }
                let search = Search::new(searching.q, searching.limit);
                Ok(Self::Search(index.parse()?, search))
            }),
            _ => Err(Unasked::Path),
        }
    }
}

/// What `asked` makes of a request of `method`, if it is the `one` its path
/// takes.
fn on(
    method: &Method,
    one: &Method,
    asked: impl FnOnce() -> Result<Asked, Unasked>,
) -> Result<Asked, Unasked> {
    if method == one {
        asked()
    } else {
        Err(Unasked::Method)
    }
}

/// Whether a request with `headers` comes from a program on this machine,
/// not from a page in its browser: a page's own requests name its `Origin`
/// or, where a page had its name lead here, that name as the `Host`.
pub(crate) fn is_local(headers: &HeaderMap) -> bool {
    let is_here = headers.get(HOST).is_none_or(|host| {
        let host = host.to_str().ok().and_then(|host| host.parse().ok());
        host.is_some_and(|host: Authority| is_loopback(host.host()))
    });
    is_here && !headers.contains_key(ORIGIN)
}

/// Whether `host` names the machine itself.
fn is_loopback(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || bare.parse().is_ok_and(|addr: IpAddr| addr.is_loopback())
}
