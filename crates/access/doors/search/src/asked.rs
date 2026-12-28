//! What a request asks.

use std::net::IpAddr;

use hyper::header::{HOST, ORIGIN};
use hyper::http::uri::Authority;
use hyper::{HeaderMap, Method};
use oleaph_index::{Filter, Query};
use oleaph_web::unescaped_text;
use serde::Deserialize;
use serde_json::Value;

use crate::MOST_BODY;
use crate::access::Barred;
use crate::document::{BadId, Document, Id, Undocumented};
use crate::grant::{Right, Terms, Unmeant};
use crate::key::{BadKey, KeyId, Names};
use crate::name::{BadIndexName, IndexName};
use crate::searching::{Searching, Unsearched};
use crate::showing::Showing;

/// What a request asks of the indexes.
#[derive(Debug)]
pub(crate) enum Asked {
    /// Whether the server answers.
    Health,
    /// The names of the indexes, those that each of these has.
    Names(Vec<Names>),
    /// To remove an index.
    Drop(IndexName),
    /// To put documents into an index.
    Put(IndexName, Vec<Document>),
    /// A document.
    Get(IndexName, Id),
    /// To remove documents.
    Remove(IndexName, Vec<Id>),
    /// A search.
    Search(Search),
    /// Several searches.
    Searches(Vec<Search>),
    /// The indexes whose documents come from elsewhere.
    Sources,
    /// The keys there are.
    Keys,
    /// To make a key.
    Make(Terms),
    /// To have a key open nothing any more.
    Forget(KeyId),
}

/// A search of an index.
#[derive(Debug)]
pub(crate) struct Search {
    index: IndexName,
    query: Query,
    showing: Option<Showing>,
}

/// The most searches of one request.
const MOST_SEARCHES: usize = 50;

/// The body of several searches.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Several {
    searches: Vec<serde_json::Map<String, Value>>,
}

/// Why a request asks for nothing.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unasked {
    #[error(transparent)]
    Barred(#[from] Barred),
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
    #[error(transparent)]
    Search(#[from] Unsearched),
    #[error("searches holds at most {MOST_SEARCHES}")]
    Searches,
    #[error(transparent)]
    Terms(#[from] Unmeant),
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
            ["indexes"] => on(method, &Method::GET, || Ok(Self::Names(Vec::new()))),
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
                Ok(Self::Search(Search::new(index.parse()?, searching)?))
            }),
            ["search"] => on(method, &Method::POST, || {
                let Several { searches } = serde_json::from_slice(body)?;
                if searches.len() > MOST_SEARCHES {
                    return Err(Unasked::Searches);
                }
                let searches = searches.into_iter().map(Search::read);
                Ok(Self::Searches(searches.collect::<Result<_, _>>()?))
            }),
            ["sources"] => on(method, &Method::GET, || Ok(Self::Sources)),
            ["keys"] => match *method {
                Method::GET => Ok(Self::Keys),
                Method::POST => {
                    let terms: Terms = serde_json::from_slice(body)?;
                    Ok(Self::Make(terms.meant()?))
                }
                _ => Err(Unasked::Method),
            },
            ["keys", id] => on(method, &Method::DELETE, || {
                let id = id.parse().map_err(|BadKey| Unasked::Path)?;
                Ok(Self::Forget(id))
            }),
            _ => Err(Unasked::Path),
        }
    }

    /// What it takes to be let through: a right, and to be let see indexes.
    pub(crate) fn needs(&self) -> (Option<Right>, Vec<&IndexName>) {
        match self {
            Self::Health | Self::Names(_) => (None, Vec::new()),
            Self::Drop(index) => (Some(Right::Admin), vec![index]),
            Self::Put(index, _) | Self::Get(index, _) | Self::Remove(index, _) => {
                (Some(Right::Documents), vec![index])
            }
            Self::Search(search) => (Some(Right::Search), vec![&search.index]),
            Self::Searches(searches) => {
                let indexes = searches.iter().map(|search| &search.index);
                (Some(Right::Search), indexes.collect())
            }
            Self::Sources | Self::Keys | Self::Make(_) | Self::Forget(_) => {
                (Some(Right::Admin), Vec::new())
            }
        }
    }
}

impl Search {
    fn new(index: IndexName, searching: Searching) -> Result<Self, Unasked> {
        let (query, showing) = searching.read()?;
        Ok(Self {
            index,
            query,
            showing,
        })
    }

    /// The search that `body` says, with its `index`.
    fn read(mut body: serde_json::Map<String, Value>) -> Result<Self, Unasked> {
        let index = body.remove("index").ok_or(BadIndexName)?;
        let index = index.as_str().ok_or(BadIndexName)?.parse()?;
        Self::new(index, serde_json::from_value(body.into())?)
    }

    /// The same, among the documents that every one of `filters` holds of.
    pub(crate) fn among(mut self, filters: &[Filter]) -> Self {
        self.query = filters.iter().cloned().fold(self.query, Query::among);
        self
    }

    /// Its index, what it looks for there, and what to show of what it finds.
    pub(crate) fn into_parts(self) -> (IndexName, Query, Option<Showing>) {
        (self.index, self.query, self.showing)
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
