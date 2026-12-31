//! Which page a request asks for.

use std::hash::{Hash as _, Hasher};

use hyper::Method;
use hyper::header::{AUTHORIZATION, HOST, HeaderMap, HeaderName, HeaderValue};
use oleaph_client::Error;
use oleaph_shard::SpaceId;
use oleaph_storage::{AppName, Call};
use oleaph_web::Unasked;

use crate::asked::{Domain, FORWARDED, Kind, Visit};
use crate::{Apps, Standing};

/// The key derivation context of a [`Name`].
const NAMING: &str = "oleaph 2026-12 page name";

/// The header by which the proxy in front of a server says how it was
/// asked, `http` or `https`.
const SCHEME: HeaderName = HeaderName::from_static("x-forwarded-proto");

/// What tells a page from every other: the hash of its app, and that of its
/// address. It is the same on every run of a server, though not of every
/// build: pages kept under other names are drawn again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Name {
    app: u128,
    page: u128,
}

impl Name {
    pub(super) const fn new(app: u128, page: u128) -> Self {
        Self { app, page }
    }

    pub(super) const fn app(&self) -> u128 {
        self.app
    }

    pub(super) const fn page(&self) -> u128 {
        self.page
    }
}

/// A BLAKE3 hash of what is written. Whoever asks for pages chooses their
/// addresses, and is not to find two of one name.
struct Naming(blake3::Hasher);

impl Naming {
    /// The name of what `tell` tells.
    fn of(tell: impl FnOnce(&mut Self)) -> u128 {
        let mut naming = Self(blake3::Hasher::new_derive_key(NAMING));
        tell(&mut naming);
        let hash = naming.0.finalize();
        let first = hash.as_bytes().first_chunk().copied();
        u128::from_le_bytes(first.unwrap_or_default())
    }
}

impl Hasher for Naming {
    fn write(&mut self, bytes: &[u8]) {
        let _self = self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        let hash = self.0.finalize();
        u64::from_le_bytes(hash.as_bytes().first_chunk().copied().unwrap_or_default())
    }
}

/// The address of a page: all that the request it is drawn from says, and of
/// which version of the app it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Address {
    space: SpaceId,
    visit: Visit,
    /// The host, and the scheme, as the request named them.
    origin: Vec<(HeaderName, HeaderValue)>,
}

impl Address {
    /// The address a request of `method` with `headers`, which is `visit`
    /// on `space`, asks for the page at. `None` when its answer is not
    /// to be kept, nor any kept to answer it: it is no `GET`, or it says who
    /// asks.
    pub(crate) fn of(
        (space, visit): (SpaceId, &Visit),
        method: &Method,
        headers: &HeaderMap,
    ) -> Option<Self> {
        if method != Method::GET || headers.contains_key(AUTHORIZATION) {
            return None;
        }
        Some(Self {
            space,
            visit: visit.clone(),
            origin: named(headers).collect(),
        })
    }

    /// The same page as the app's own `domain`, if the request came to one,
    /// shows it: with its own links.
    pub(crate) fn at(mut self, domain: Option<&Domain>) -> Self {
        let named = domain.map(|domain| (FORWARDED, domain.named().clone()));
        self.origin.extend(named);
        self
    }

    /// What the page is kept under. Whoever asked is no part of it: they had
    /// the version drawn that all of its pages are of.
    pub(super) fn name(&self) -> Name {
        Name {
            app: Naming::of(|naming| {
                self.space.hash(naming);
                self.visit.hash_app(naming);
            }),
            page: Naming::of(|naming| {
                self.space.hash(naming);
                self.visit.hash_page(naming);
                self.origin.hash(naming);
            }),
        }
    }

    /// What kind of page it is, and of which space.
    pub(super) fn kind(&self) -> (SpaceId, Kind<'_>) {
        (self.space, self.visit.kind())
    }

    /// The space the page's app is on.
    pub(super) const fn space(&self) -> SpaceId {
        self.space
    }

    /// The app that draws the page.
    pub(super) const fn app(&self) -> &AppName {
        self.visit.app()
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
        self.visit.standing(apps, self.space, keys).await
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
}

/// The host and the scheme that `headers` name.
fn named(headers: &HeaderMap) -> impl Iterator<Item = (HeaderName, HeaderValue)> {
    let known = |scheme: &&HeaderValue| *scheme == "https" || *scheme == "http";
    let scheme = headers.get(SCHEME).filter(known);
    [(HOST, headers.get(HOST)), (SCHEME, scheme)]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?.clone())))
}

/// All that a request with `headers` says that is not of whoever sent it:
/// what the page is asked for with that everybody gets.
pub(crate) fn origin(headers: &HeaderMap) -> HeaderMap {
    let domain = headers.get(FORWARDED).cloned();
    let domain = domain.map(|domain| (FORWARDED, domain));
    named(headers).chain(domain).collect()
}

#[cfg(test)]
mod tests {
    use super::{Hasher as _, Naming};

    #[test]
    fn what_a_hasher_comes_to_is_the_first_of_the_name() {
        let mut naming = Naming(blake3::Hasher::new_derive_key(super::NAMING));
        naming.write_u8(7);
        let name = Naming::of(|told| told.write_u8(7)).to_le_bytes();
        assert_eq!(naming.finish().to_le_bytes(), name[..8]);
    }
}
