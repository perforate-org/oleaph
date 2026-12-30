//! What a request says of how it came, and whom it comes from.

use std::net::IpAddr;

use hyper::Request;
use hyper::header::{COOKIE, FORWARDED, HOST, HeaderMap, HeaderName, HeaderValue};
use hyper::http::Uri;
use oleaph_doors::{Network, Proxies};

use crate::{host, target_of};

/// The headers by which a proxy says whom a request comes from, and how it
/// came: what a client says there itself is not to be believed.
const ADDRESS: HeaderName = HeaderName::from_static("x-forwarded-for");
/// See [`ADDRESS`].
const SCHEME: HeaderName = HeaderName::from_static("x-forwarded-proto");
/// See [`ADDRESS`].
const REAL: HeaderName = HeaderName::from_static("x-real-ip");

/// How the requests of a connection come.
#[derive(Debug, Clone)]
pub(crate) struct Coming {
    /// Whoever sends them, for itself or for others.
    peer: IpAddr,
    way: Way,
    /// Who is believed to send them for others.
    proxies: Proxies,
}

/// How a client comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// As it is.
    Plain,
    /// Over TLS.
    Edge,
}

impl Coming {
    pub(crate) const fn from(peer: IpAddr, way: Way, proxies: Proxies) -> Self {
        Self { peer, way, proxies }
    }

    /// `request` as an answer is to see it, and the network it comes from:
    /// none, for this machine.
    ///
    /// It says whom it comes from as one proxy would, which is not what the
    /// client says of that. Without TLS it is let be where no proxy is known:
    /// one may have said it.
    pub(crate) fn settled<B>(&self, mut request: Request<B>) -> (Request<B>, Option<Network>) {
        let whom = self.whom(request.headers());
        if self.way == Way::Edge {
            as_in_http_1(&mut request);
        }
        if self.way == Way::Edge || !self.proxies.is_empty() {
            self.tell(request.headers_mut(), whom);
        }
        (request, Network::of(whom))
    }

    /// Whom a request with `headers` comes from.
    fn whom(&self, headers: &HeaderMap) -> IpAddr {
        // One that is no text names no address either.
        let said = headers.get_all(ADDRESS).iter();
        let said = said.flat_map(|said| said.to_str().unwrap_or_default().split(','));
        self.proxies.sender(self.peer, said)
    }

    /// Has `headers` say that a request comes from `whom`, and nothing of it
    /// that only a client may have said.
    fn tell(&self, headers: &mut HeaderMap, whom: IpAddr) {
        for claimed in [FORWARDED, REAL, ADDRESS] {
            let _claimed = headers.remove(claimed);
        }
        if let Ok(whom) = HeaderValue::from_str(&whom.to_string()) {
            let _none = headers.insert(ADDRESS, whom);
        }
        if self.way == Way::Edge {
            let _claimed = headers.insert(SCHEME, HeaderValue::from_static("https"));
        } else if !self.proxies.have(self.peer) {
            let _claimed = headers.remove(SCHEME);
        }
    }
}

/// Gives `request` the shape it has in HTTP/1.1: its host in the header, its
/// target alone in the URI, and its cookies in one header (RFC 9113, 8.2.3 and
/// 8.3.1).
fn as_in_http_1<B>(request: &mut Request<B>) {
    let named = host(request.uri(), request.headers()).map(HeaderValue::from_str);
    let named = named.and_then(Result::ok);
    let target = target_of(request.uri()).parse::<Uri>();
    if let (Some(authority), Ok(target)) = (named, target) {
        // The URI's goes before a header that says otherwise.
        let _header = request.headers_mut().insert(HOST, authority);
        *request.uri_mut() = target;
    }
    join_cookies(request.headers_mut());
}

/// Puts the cookies of `headers` in one, if they came in several.
fn join_cookies(headers: &mut HeaderMap) {
    let crumbs = headers.get_all(COOKIE).iter().map(HeaderValue::as_bytes);
    let crumbs: Vec<_> = crumbs.collect();
    if crumbs.is_empty() {
        return;
    }
    if let Ok(joined) = HeaderValue::from_bytes(&crumbs.join(b"; ".as_slice())) {
        let _crumbs = headers.insert(COOKIE, joined);
    }
}
