//! Where the clients of a node's servers for HTTP, `PostgreSQL` and Redis come in,
//! and what it shows them that it is who they mean.

mod certified;
mod engine;
mod guarding;
mod names;
mod sealed;
mod sql;
mod words;

use std::fmt;
use std::io::{self, Write as _};
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::future::OptionFuture;
use oleaph_acme::{Error, Issuer, Serves};
use oleaph_edge::{Entrance, Moved};
use oleaph_http::Apps as _;
use oleaph_logs::wrong;
use oleaph_tls::{Certificates, Tls};
use tokio::net::TcpListener;

use super::Apps;
use crate::args::{Entrances, Identity, Issued, Kept};

use self::certified::Certified;
pub use self::engine::{Engine, Indexed};
pub(super) use self::guarding::guarded;
pub(super) use self::names::Names;
pub(super) use self::sealed::Sealed;
pub use self::sql::Sql;
pub(super) use self::words::Words;

/// Where the clients of a node's HTTP server come in.
#[derive(Debug)]
pub struct Doors {
    listener: TcpListener,
    /// What it encrypts with, if it does.
    secure: Option<Secure>,
}

/// Whether HTTP requests come over TLS, as a URL says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Http,
    Https,
}

impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Http => "http",
            Self::Https => "https",
        })
    }
}

/// What a server encrypts with.
#[derive(Debug)]
struct Secure {
    identity: Identity,
    /// Where the certificates are kept that it has made.
    kept: Option<Kept>,
    /// Where those come in who do not encrypt, to be sent to the other door.
    plain: Option<TcpListener>,
}

/// Keeps the certificates of a server as they are to be, and sends those on
/// who came in by the other door, for good.
type Changing = Pin<Box<dyn Future<Output = ()> + Send>>;

impl Doors {
    /// Those that `entrances` say, of a node that keeps the certificates it
    /// has made in `dir`.
    ///
    /// # Errors
    ///
    /// When another listens there, `dir` cannot be made, or the keys that are
    /// to seal the certificates cannot be read.
    pub async fn at(entrances: &Entrances, dir: &Path) -> io::Result<Self> {
        let (addr, secure) = match entrances {
            Entrances::Plain(addr) => (addr, None),
            Entrances::Edge {
                addr,
                identity,
                plain,
            } => {
                let plain = match plain {
                    Some(plain) => Some(TcpListener::bind(plain).await?),
                    None => None,
                };
                let kept = |issued: &Issued| issued.kept(dir);
                let secure = Secure {
                    identity: identity.clone(),
                    kept: identity.issued().map(kept).transpose()?,
                    plain,
                };
                (addr, Some(secure))
            }
        };
        let listener = TcpListener::bind(addr).await?;
        Ok(Self { listener, secure })
    }

    /// The origin that a server answers at who comes in here, by its address,
    /// and that whose visitors it sends there, if there is one.
    pub(super) fn origin(&self) -> io::Result<String> {
        let (scheme, addr) = self.door()?;
        let mut origin = format!("{scheme}://{addr}");
        if let Some(plain) = self.secure.as_ref().and_then(|own| own.plain.as_ref()) {
            let sent = plain.local_addr()?;
            origin = format!("{origin}, and sending those there who ask http://{sent}");
        }
        Ok(origin)
    }

    /// The scheme of that origin, and where the server listens.
    pub(super) fn door(&self) -> io::Result<(Scheme, SocketAddr)> {
        let scheme = match self.secure {
            Some(_) => Scheme::Https,
            None => Scheme::Http,
        };
        Ok((scheme, self.listener.local_addr()?))
    }

    /// Where the clients come in of a server that begins to serve `apps`, and
    /// what it has to do for them meanwhile.
    pub(super) fn opened(self, apps: &Arc<Apps>) -> io::Result<(Entrance, Changing)> {
        let Some(secure) = self.secure else {
            let entrance = Entrance::plain(self.listener);
            return Ok((entrance, Box::pin(std::future::pending())));
        };
        let (tls, renewing) = encrypting(&secure.identity, secure.kept, apps)?;
        let port = match apps.hosting() {
            Some(hosting) => hosting.port(),
            None => Some(self.listener.local_addr()?.port()),
        };
        let moving = secure.plain.map(|plain| Moved::to(port).serve(plain));
        let changing = async move {
            tokio::select! {
                () = renewing => {}
                Some(never) = OptionFuture::from(moving) => match never {},
            }
        };
        Ok((Entrance::edge(self.listener, tls), Box::pin(changing)))
    }
}

/// How a server of `apps` encrypts by `identity`, where `kept` are the
/// certificates that are made for it; and what renews them, for good.
fn encrypting(
    identity: &Identity,
    kept: Option<Kept>,
    apps: &Arc<Apps>,
) -> io::Result<(Tls, Changing)> {
    let held = match identity.held() {
        Some(held) => Some(Certified::of(held.clone(), ("HTTP", Entrance::SPOKEN))?),
        None => None,
    };
    let mut tls = match &held {
        Some(held) => held.tls().clone(),
        None => {
            Tls::showing(Certificates::default(), Entrance::SPOKEN).map_err(io::Error::other)?
        }
    };
    let issuer = match (identity.issued(), kept) {
        (Some(issued), Some(kept)) => {
            let served = Served(oleaph_http::Names::of(Arc::clone(apps)));
            let shown = tls.certificates().clone();
            let authority = issued.trusted()?;
            Some(match kept {
                Kept::Alone(files) => Issuer::new(authority, files, shown, served)?,
                Kept::Shared {
                    space,
                    folder,
                    ring,
                } => {
                    let sealed = apps.sealed((space, &folder), ring);
                    Issuer::new(authority, sealed, shown, served)?
                }
            })
        }
        _ => None,
    };
    if let Some(issuer) = &issuer {
        tls = tls.certified_by(Arc::new(issuer.clone()));
    }
    let renewing = async move {
        tokio::select! {
            Some(()) = OptionFuture::from(held.map(Certified::renew)) => {}
            Some(()) = OptionFuture::from(issuer.map(Issuer::renew)) => {}
            else => {}
        }
    };
    Ok((tls, Box::pin(renewing)))
}

/// The names of a node's apps, which certificates are made for.
struct Served(oleaph_http::Names<Apps>);

impl Serves for Served {
    fn serves<'asked>(
        &'asked self,
        name: &'asked str,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'asked>> {
        Box::pin(self.0.is_served(name))
    }

    fn failed(&self, name: &str, error: &Error) {
        let said = format!("no new certificate for {name} for now: {error}\n");
        wrong(said.trim_end());
        // Nothing is left to tell when the node cannot write either.
        drop(io::stderr().write_all(said.as_bytes()));
    }
}
