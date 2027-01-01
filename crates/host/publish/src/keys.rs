//! The keys that CI services sign their jobs' tokens with, as each lists
//! them.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use hyper::body::Bytes;
use hyper::{Request, StatusCode};
use oleaph_fetch::{Authorities, Fetcher};
use oleaph_jobs::{InvalidConfiguration, InvalidKeys, Issuer, Keyring, ServiceKey};
use tokio::time::Instant;

/// How long a list is gone by. A key its service no longer lists is taken
/// for as long at most.
pub(crate) const FRESH: Duration = Duration::from_secs(600);
/// How long after a service was last asked for its list it is asked again,
/// whatever it said: anyone may send tokens that name keys of no list.
pub(crate) const AGAIN: Duration = Duration::from_secs(10);
/// The most bytes of a list, or of what says where it is.
const MOST: usize = 1_048_576;

/// What fetches pages of the web.
pub trait Pages: Send + Sync + 'static {
    /// The page at `url`, which is an `https://` one.
    ///
    /// # Errors
    ///
    /// When its server gives none.
    fn page(&self, url: String) -> impl Future<Output = io::Result<Vec<u8>>> + Send;
}

/// Fetches pages from their servers.
#[derive(Debug, Clone)]
pub struct Web(Arc<Fetcher>);

impl Web {
    /// It trusts the servers that the roots Mozilla trusts vouch for.
    ///
    /// # Errors
    ///
    /// As [`Fetcher::new`].
    pub fn new() -> io::Result<Self> {
        Self::vouched_by(Authorities::default(), MOST)
    }

    /// The same, that reads pages of up to `most` bytes.
    ///
    /// # Errors
    ///
    /// Those of [`Fetcher::new`].
    pub fn reading(most: usize) -> io::Result<Self> {
        Self::vouched_by(Authorities::default(), most)
    }

    /// It trusts the servers of [`new`](Self::new), and those that the
    /// certificates in `pem` vouch for, such as that of the authority of a
    /// GitLab of one's own.
    ///
    /// # Errors
    ///
    /// Those of [`Fetcher::new`], and when `pem` holds no such certificate.
    pub fn trusting(pem: &[u8]) -> io::Result<Self> {
        let authorities = Authorities::default().and(pem);
        let invalid = |error| io::Error::new(io::ErrorKind::InvalidData, error);
        Self::vouched_by(authorities.map_err(invalid)?, MOST)
    }

    fn vouched_by(authorities: Authorities, most: usize) -> io::Result<Self> {
        let fetcher = Fetcher::trusting("oleaph-issuers", authorities)?.reading(most);
        Ok(Self(Arc::new(fetcher)))
    }
}

impl Pages for Web {
    async fn page(&self, url: String) -> io::Result<Vec<u8>> {
        let fetcher = Arc::clone(&self.0);
        let asking = move || {
            fetcher.ask(|| {
                let request = Request::get(&url).header("accept", "application/json");
                request.body(Bytes::new()).map_err(io::Error::other)
            })
        };
        let asked = tokio::task::spawn_blocking(asking).await;
        let answer = asked.map_err(io::Error::other)??;
        match answer.status() {
            StatusCode::OK => Ok(answer.into_body()),
            other => Err(io::Error::other(format!("it answered {other}"))),
        }
    }
}

/// A service did not say what its keys are.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unlisted {
    /// It did not answer.
    #[error("the CI service could not be asked for its keys: {0}")]
    Unasked(#[from] io::Error),
    /// It names no list.
    #[error("the CI service does not say where its keys are: {0}")]
    Unplaced(#[from] InvalidConfiguration),
    /// What it names is none.
    #[error("the CI service lists no keys: {0}")]
    Unread(#[from] InvalidKeys),
    /// It was asked a moment ago, in vain.
    #[error("the CI service did not list its keys a moment ago")]
    Lately,
}

/// The keys of the services that were asked for them.
#[derive(Debug)]
pub struct Keys<P> {
    pages: P,
    /// Each service's by itself, so that one that takes long to answer keeps
    /// no other waiting. Only services of publishers are asked, so they are
    /// few.
    lists: parking_lot::Mutex<HashMap<Issuer, Arc<tokio::sync::Mutex<List>>>>,
}

/// What a service listed.
#[derive(Debug, Default)]
struct List {
    keys: Vec<ServiceKey>,
    /// When it did.
    listed: Option<Instant>,
    /// When it was last asked to.
    asked: Option<Instant>,
}

/// Whether `then` was, and less than `span` ago.
fn within(then: Option<Instant>, span: Duration) -> bool {
    then.is_some_and(|then| then.elapsed() < span)
}

impl List {
    /// The key called `id`, by a list still gone by.
    fn key(&self, id: &str) -> Option<ServiceKey> {
        let fresh = within(self.listed, FRESH);
        let mut keys = self.keys.iter().filter(|_| fresh);
        keys.find(|key| key.id() == id).cloned()
    }
}

impl<P: Pages> Keys<P> {
    /// Those listed in `pages`.
    #[must_use]
    pub fn listed_in(pages: P) -> Self {
        Self {
            pages,
            lists: parking_lot::Mutex::default(),
        }
    }

    /// What `issuer` lists, as of a few minutes ago at most.
    ///
    /// # Errors
    ///
    /// When it does not say so, or did not a moment ago.
    pub async fn current(&self, issuer: &Issuer) -> Result<Vec<ServiceKey>, Unlisted> {
        let list = self.list_of(issuer);
        let mut list = list.lock().await;
        if !within(list.listed, FRESH) {
            self.renew(issuer, &mut list).await?;
        }
        Ok(list.keys.clone())
    }

    fn list_of(&self, issuer: &Issuer) -> Arc<tokio::sync::Mutex<List>> {
        Arc::clone(self.lists.lock().entry(issuer.clone()).or_default())
    }

    /// Has `list` be what `issuer` lists now, if it was not asked lately.
    async fn renew(&self, issuer: &Issuer, list: &mut List) -> Result<(), Unlisted> {
        if within(list.asked, AGAIN) {
            return Err(Unlisted::Lately);
        }
        list.asked = Some(Instant::now());
        list.keys = self.list(issuer).await?;
        list.listed = Some(Instant::now());
        Ok(())
    }

    /// What `issuer` lists now.
    async fn list(&self, issuer: &Issuer) -> Result<Vec<ServiceKey>, Unlisted> {
        let configuration = self.pages.page(issuer.configuration()).await?;
        let listed = self.pages.page(issuer.keys_at(&configuration)?).await?;
        Ok(ServiceKey::read_list(&listed)?)
    }
}

impl<P: Pages> Keyring for Keys<P> {
    type Error = Unlisted;

    /// The service is asked for its list if it was not lately.
    async fn key(&self, issuer: &Issuer, id: &str) -> Result<Option<ServiceKey>, Unlisted> {
        let list = self.list_of(issuer);
        let mut list = list.lock().await;
        if let Some(key) = list.key(id) {
            return Ok(Some(key));
        }
        match self.renew(issuer, &mut list).await {
            // It listed others just now.
            Err(Unlisted::Lately) if within(list.listed, FRESH) => Ok(None),
            renewed => renewed.map(|()| list.key(id)),
        }
    }
}
