//! A cluster joined.

mod key;
#[cfg(target_arch = "wasm32")]
mod letters;
#[cfg(not(target_arch = "wasm32"))]
mod url;

use std::future::Future;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;
use std::sync::Arc;

use oleaph_client::{Client, Shards as _};
#[cfg(not(target_arch = "wasm32"))]
use oleaph_join::ClusterUrl;
use oleaph_join::resolve;
#[cfg(target_arch = "wasm32")]
use oleaph_letters::Carrier;
use oleaph_meta::{Assurance, SpaceName};
use oleaph_query::{Known, Room};

use crate::cluster::key::unfit;
use crate::failure::Failure;
use crate::ground::{Wall, Way};
use crate::link::Link;
use crate::link::asker::Names;
use crate::link::near::USUAL;
use crate::space::Space;

pub use key::{GivenKey, new_key};

/// A cluster joined, until it is left: what is under way finishes first.
#[derive(Debug, Clone)]
pub struct Cluster {
    link: Link,
    /// The space meant when none is named.
    usual: SpaceName,
}

impl Cluster {
    /// Joins the cluster at `url` as the client that holds `key`, believing
    /// the charters in the files `charters`. Without a URL it is the
    /// environment's `OLEAPH_URL`. It has room for `cache` bytes of copies of
    /// what the program reads by [`Space::cached`], or for 16 MiB.
    ///
    /// # Errors
    ///
    /// When the URL, the key or a charter does not read, no socket opens, or
    /// no node answers.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn join(
        url: Option<String>,
        key: GivenKey,
        charters: Vec<PathBuf>,
        cache: Option<usize>,
    ) -> Result<Self, Failure> {
        let (url, endpoint, client) = url::joined(url, key, charters).await?;
        let usual = url.as_ref().and_then(ClusterUrl::space).cloned();
        let reached = (Arc::new(client), Names::own());
        Ok(Self {
            link: Link::new(Some(endpoint), reached, cache.unwrap_or(USUAL)),
            usual: usual.unwrap_or_else(SpaceName::default_name),
        })
    }

    /// Joins the cluster that the charters `texts` lead into, as the client
    /// that holds `key`, by letters that `carrier` takes to a node: see
    /// [`oleaph_letters`].
    ///
    /// # Errors
    ///
    /// When the key or a charter does not read, or there is no charter.
    #[cfg(target_arch = "wasm32")]
    pub async fn by_letters(
        carrier: Arc<dyn Carrier>,
        key: &str,
        texts: &[String],
    ) -> Result<Self, Failure> {
        let client = letters::joined(carrier, key, texts).await?;
        Ok(Self {
            link: Link::new(None, (Arc::new(client), Names::own()), USUAL),
            usual: SpaceName::default_name(),
        })
    }

    /// The cluster that `client` reaches from inside one of its nodes, by the
    /// names that are `known`. Each of its queries has the memory of one of
    /// the `rooms`.
    #[must_use]
    pub fn beside(client: Arc<Client<Way, Wall>>, known: Known, rooms: fn() -> Room) -> Self {
        Self {
            link: Link::new(None, (client, Names::shared(known, rooms)), 0),
            usual: SpaceName::default_name(),
        }
    }

    /// The crash fault tolerant space named `name`, for somebody who takes the
    /// word of whoever asks here.
    ///
    /// # Errors
    ///
    /// When the cluster has none, or it is Byzantine fault tolerant: who uses
    /// one checks what its members sign.
    pub async fn trusting(&self, name: &str) -> Result<Space, Failure> {
        let name: SpaceName = name.parse().map_err(|error| unfit(&error))?;
        let joined = self.link.joined()?;
        let id = match joined.client().usable(&name) {
            Some(id) => id,
            None => resolve(joined.client(), &name).await?,
        };
        if joined.client().assurance(id) != Some(Assurance::Cft) {
            let why = "a `bft` space is not used over HTTP, where a node could change what is \
                       asked and answered: give its charter in `charters`, or connect by an `oleaph://` URL";
            return Err(unfit(&why));
        }
        Ok(Space::new(self.link.clone(), id, name))
    }

    /// The space named `name`, or else the one that the URL names, or else
    /// `default`.
    ///
    /// # Errors
    ///
    /// When the cluster has none, or no charter given leads to it.
    pub fn space(
        &self,
        name: Option<String>,
    ) -> impl Future<Output = Result<Space, Failure>> + Send + use<> {
        let (link, joined) = (self.link.clone(), self.link.joined());
        let usual = self.usual.clone();
        async move {
            let name = name.map_or(Ok(usual), |name| name.parse());
            let name = name.map_err(|error| unfit(&error))?;
            let id = resolve(joined?.client(), &name).await?;
            Ok(Space::new(link, id, name))
        }
    }

    /// Leaves the cluster once what is under way is done: later calls fail
    /// as `closed`. Whether it was joined until now.
    #[expect(clippy::must_use_candidate, reason = "leaving is what it is for")]
    pub fn leave(&self) -> bool {
        self.link.cut()
    }
}
