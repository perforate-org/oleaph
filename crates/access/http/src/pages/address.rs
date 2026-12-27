//! Which page a request asks for.

use hyper::Method;
use hyper::header::{AUTHORIZATION, HOST, HeaderMap, HeaderName, HeaderValue};
use oleaph_client::Error;
use oleaph_shard::NamespaceId;
use oleaph_storage::{AppName, Call};
use oleaph_web::Unasked;

use crate::asked::{Domain, FORWARDED, Visit};
use crate::{Apps, Standing};

/// The header by which the proxy in front of a server says how it was
/// asked, `http` or `https`.
const SCHEME: HeaderName = HeaderName::from_static("x-forwarded-proto");

/// The address of a page: all that the request it is drawn from says.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Address {
    namespace: NamespaceId,
    visit: Visit,
    /// The host, and the scheme, as the request named them.
    origin: Vec<(HeaderName, HeaderValue)>,
}

/// What pages of one app have in common that are likely drawn alike: how
/// deep their paths lie, and what those begin with, as `/item/<id>` do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Kind<'address> {
    namespace: NamespaceId,
    app: &'address AppName,
    begins: &'address str,
    depth: usize,
}

impl Address {
    /// The address a request of `method` with `headers`, which is `visit`
    /// on `namespace`, asks for the page at. `None` when its answer is not
    /// to be kept, nor any kept to answer it: it is no `GET`, or it says who
    /// asks.
    pub(crate) fn of(
        (namespace, visit): (NamespaceId, &Visit),
        method: &Method,
        headers: &HeaderMap,
    ) -> Option<Self> {
        if method != Method::GET || headers.contains_key(AUTHORIZATION) {
            return None;
        }
        let known = |scheme: &&HeaderValue| *scheme == "https" || *scheme == "http";
        let scheme = headers.get(SCHEME).filter(known);
        let origin = [(HOST, headers.get(HOST)), (SCHEME, scheme)]
            .into_iter()
            .filter_map(|(name, value)| Some((name, value?.clone())))
            .collect();
        Some(Self {
            namespace,
            visit: visit.clone(),
            origin,
        })
    }

    /// The same page as the app's own `domain`, if the request came to one,
    /// shows it: with its own links.
    pub(crate) fn at(mut self, domain: Option<&Domain>) -> Self {
        let named = domain.map(|domain| (FORWARDED, domain.named().clone()));
        self.origin.extend(named);
        self
    }

    /// What kind of page it is.
    pub(super) fn kind(&self) -> Kind<'_> {
        let target = self.visit.target();
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        let mut parts = path.split('/').filter(|part| !part.is_empty());
        let begins = parts.next().unwrap_or_default();
        Kind {
            namespace: self.namespace,
            app: self.visit.app(),
            begins,
            depth: parts.count(),
        }
    }

    /// The namespace the page's app is on.
    pub(super) const fn namespace(&self) -> NamespaceId {
        self.namespace
    }

    /// What stands of the app that draws the page, as [`Visit::standing`].
    ///
    /// # Errors
    ///
    /// As [`Apps::standing`].
    pub(super) async fn standing(
        &self,
        apps: &impl Apps,
        keys: impl Iterator<Item = &[u8]> + Send,
    ) -> Result<Standing, Error> {
        self.visit.standing(apps, self.namespace, keys).await
    }

    /// The call that draws the page.
    ///
    /// # Errors
    ///
    /// As [`Visit::call`].
    pub(crate) fn call(&self) -> Result<Call, Unasked> {
        let headers = self.origin.iter().cloned().collect();
        self.visit.clone().call(&Method::GET, &headers, Vec::new())
    }

    /// About how many bytes it takes.
    pub(super) fn size(&self) -> usize {
        let origin = self.origin.iter().map(|(_, value)| value.len());
        origin.fold(self.visit.target().len(), usize::saturating_add)
    }
}
