//! The certificates that nodes share, in a space that they all reach.

use std::io;
use std::sync::Arc;

use oleaph_acme::{Change, Next, Records, Told};
use oleaph_client::{Client, Direct, Shards as _};
use oleaph_meta::{Assurance, SpaceName};
use oleaph_net::{Near, Wall};
use oleaph_seal::Keyring;
use oleaph_shard::SpaceId;
use oleaph_storage::{End, Limit, Order, Span, Window};

use crate::client::known;

/// How many records are listed at once.
const AT_ONCE: u64 = 256;

/// Records below one key of a space, each sealed for its place: whoever
/// reads the space learns the names, and whoever writes to it can remove
/// records, or put older ones back, but neither read nor make them.
pub(in crate::client) struct Sealed {
    client: Arc<Client<Near, Wall>>,
    space: SpaceName,
    /// What their keys begin with.
    folder: String,
    ring: Keyring,
}

impl Sealed {
    /// Those in `folder` of `space`, which `client` reaches, sealed by
    /// `ring`.
    pub(in crate::client) fn new(
        client: Arc<Client<Near, Wall>>,
        (space, folder): (SpaceName, &str),
        ring: Keyring,
    ) -> Self {
        Self {
            client,
            space,
            folder: format!("acme/{folder}/"),
            ring,
        }
    }

    /// The space, which the nodes of one operator keep: a committee takes
    /// nothing from a node that no user signed.
    async fn found(&self) -> io::Result<SpaceId> {
        let refused = |why: &str| io::Error::other(format!("space {}: {why}", self.space));
        let found = known(&self.client, &self.space).await;
        let found = found.ok_or_else(|| refused("not found"))?;
        match self.client.assurance(found) {
            Some(Assurance::Cft) => Ok(found),
            _ => Err(refused("not crash fault tolerant")),
        }
    }

    /// What is `sealed` at `place`, if anything is.
    fn opened(&self, place: &str, sealed: Option<&[u8]>) -> io::Result<Option<Vec<u8>>> {
        let opened = sealed.map(|sealed| self.ring.open(place, sealed));
        let unopened = |error| io::Error::other(format!("{place}: {error}"));
        opened.transpose().map_err(unopened)
    }

    /// What `change` has of what is `sealed` at `place`.
    fn next(
        &self,
        place: &str,
        sealed: Option<&[u8]>,
        change: Change<'_>,
    ) -> io::Result<oleaph_client::Next> {
        match change(self.opened(place, sealed)?.as_deref()) {
            Next::Put(said) => {
                let put = self.ring.seal(place, &said).map_err(io::Error::other)?;
                Ok(oleaph_client::Next::Put(put))
            }
            Next::Delete => Ok(oleaph_client::Next::Delete),
            Next::Keep | _ => Ok(oleaph_client::Next::Keep),
        }
    }

    async fn changed(&self, name: &str, change: Change<'_>) -> io::Result<()> {
        let space = self.found().await?;
        let place = format!("{}{name}", self.folder);
        let changing =
            Direct::new(&self.client).change(space, place.as_bytes(), |sealed| {
                match self.next(&place, sealed, change) {
                    Ok(next) => (next, Ok(())),
                    Err(error) => (oleaph_client::Next::Keep, Err(error)),
                }
            });
        changing.await.map_err(io::Error::other)?
    }

    async fn found_at(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let space = self.found().await?;
        let place = format!("{}{name}", self.folder);
        let sealed = Direct::new(&self.client).get(space, place.as_bytes());
        let sealed = sealed.await.map_err(io::Error::other)?;
        let found = self.opened(&place, sealed.as_deref())?;
        // Once the first key seals all, the others can go.
        if sealed.is_some_and(|sealed| !self.ring.is_by_first(&place, &sealed)) {
            let mut same =
                |kept: Option<&[u8]>| kept.map_or(Next::Keep, |said| Next::Put(said.to_vec()));
            self.changed(name, &mut same).await?;
        }
        Ok(found)
    }

    async fn listed(&self) -> io::Result<Vec<String>> {
        let space = self.found().await?;
        let end = End::past_prefix(self.folder.as_bytes());
        let mut rest = Span::new(self.folder.as_bytes(), end.clone());
        let mut names = Vec::new();
        while let Some(span) = rest.take() {
            let window = Window::new(span, Order::Ascending, Limit::entries(AT_ONCE));
            let entries = Direct::new(&self.client).window(space, &window).await;
            let entries = entries.map_err(io::Error::other)?;
            if let Some((last, _)) = entries.last() {
                let next = [last.as_slice(), &[0]].concat();
                rest = Span::new(next, end.clone());
            }
            names.extend(entries.into_iter().filter_map(|(key, _)| {
                let key = String::from_utf8(key).ok()?;
                Some(key.strip_prefix(&self.folder)?.to_owned())
            }));
        }
        Ok(names)
    }
}

impl Records for Sealed {
    fn read<'asked>(&'asked self, name: &'asked str) -> Told<'asked, Option<Vec<u8>>> {
        Box::pin(self.found_at(name))
    }

    fn names(&self) -> Told<'_, Vec<String>> {
        Box::pin(self.listed())
    }

    fn change<'asked>(&'asked self, name: &'asked str, change: Change<'asked>) -> Told<'asked, ()> {
        Box::pin(self.changed(name, change))
    }
}
