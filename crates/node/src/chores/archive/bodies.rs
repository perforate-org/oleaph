//! Sending the chunks that lie beside the shards to the archive: the bodies
//! of large objects, which the shards' logs only name. See
//! [`oleaph_raft::Held`].

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_client::{ChunkName, Client};
use oleaph_net::{Quic, Wall};
use oleaph_objects::{Catalog, Depot, Keys, Marking};
use oleaph_raft::{Archive, Broken, Held};
use oleaph_shard::NamespaceId;

/// How often a node looks for chunks it keeps that the archive lacks,
/// whether it saw them come or not.
const WHOLE: Duration = Duration::from_secs(24 * 60 * 60);

/// The chunks a node keeps, and what names them.
#[derive(Debug, Clone)]
pub struct Bodies {
    depot: Arc<Depot>,
    /// Reads the catalogs that name them.
    client: Arc<Client<Quic, Wall>>,
}

/// Which of the chunks a node keeps a round sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reach {
    /// Those it got since the last round.
    Fresh,
    /// Every one the archive lacks.
    Whole,
}

impl Reach {
    /// That of a round at `now`, when the last [`Reach::Whole`] one was at
    /// `whole`.
    #[must_use]
    pub fn since(whole: Option<SystemTime>, now: SystemTime) -> Self {
        let lately = |last| now.duration_since(last).is_ok_and(|since| since < WHOLE);
        if whole.is_some_and(lately) {
            Self::Fresh
        } else {
            Self::Whole
        }
    }
}

impl Bodies {
    /// The chunks in `depot`, named by the catalogs `client` reaches.
    #[must_use]
    pub const fn new(depot: Arc<Depot>, client: Arc<Client<Quic, Wall>>) -> Self {
        Self { depot, client }
    }

    /// Sends the chunks of `namespaces` to `archive`. What failed goes with
    /// the next round.
    ///
    /// # Errors
    ///
    /// When they cannot be read, or the archive cannot be written.
    pub fn send(
        &self,
        archive: Archive,
        namespaces: &BTreeSet<NamespaceId>,
        reach: Reach,
    ) -> Result<(), Broken> {
        let held = Held::of(archive);
        let mut due = self.depot.fresh();
        let sent = self.lacking(&held, reach).and_then(|lacking| {
            due.extend(lacking);
            due.retain(|(namespace, _)| namespaces.contains(namespace));
            self.each(&held, &mut due)
        });
        self.depot.renew(due);
        sent
    }

    /// Sends each of `due` to `held`, and takes it out.
    fn each(
        &self,
        held: &Held,
        due: &mut BTreeSet<(NamespaceId, ChunkName)>,
    ) -> Result<(), Broken> {
        while let Some((namespace, name)) = due.first().copied() {
            // One swept since is named by nothing.
            if let Some(chunk) = self.depot.chunk(namespace, name)? {
                held.put(namespace, chunk.as_bytes())?;
            }
            let _sent = due.pop_first();
        }
        Ok(())
    }

    /// The chunks to send beside the fresh ones.
    fn lacking(
        &self,
        held: &Held,
        reach: Reach,
    ) -> Result<BTreeSet<(NamespaceId, ChunkName)>, Broken> {
        let mut lacking = BTreeSet::new();
        if reach == Reach::Fresh {
            return Ok(lacking);
        }
        let there = held.hashes()?;
        for namespace in self.depot.namespaces()? {
            let there = there.get(&namespace);
            let names = self.depot.names(namespace)?.into_iter();
            lacking.extend(
                names
                    .filter(|name| !there.is_some_and(|there| there.contains(name.as_bytes())))
                    .map(|name| (namespace, name)),
            );
        }
        Ok(lacking)
    }

    /// Removes the chunks of `archive` that no catalog named since `kept`,
    /// marking those that none names now. Those of a namespace whose catalog
    /// cannot be read whole stay as they are.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or changed.
    pub async fn trim(self, archive: Archive, kept: SystemTime) -> Result<(), Broken> {
        let held = Held::of(archive);
        // A chunk named between two looks, neither of which saw it named, was
        // still named after its mark.
        let before = kept.checked_sub(WHOLE).unwrap_or(SystemTime::UNIX_EPOCH);
        let hashes = blocking({
            let held = held.clone();
            move || held.hashes()
        })
        .await?;
        for namespace in hashes.into_keys() {
            let catalog = Catalog::new(Keys::of(self.client.as_ref(), namespace));
            let marks = Marking::of(&catalog).mark(SystemTime::now()).await;
            if let Ok(marks) = marks {
                let held = held.clone();
                let is_named = move |hash: &[u8; 32]| marks.names(ChunkName::from_bytes(*hash));
                let _removed = blocking(move || held.trim(namespace, is_named, before)).await?;
            }
        }
        Ok(())
    }
}

/// What `work` gives, which may take long.
///
/// # Errors
///
/// Those of `work`, and when it panics.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Broken> + Send + 'static,
) -> Result<T, Broken> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(std::io::Error::other)?
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::{Reach, WHOLE};

    #[test]
    fn every_chunk_is_looked_at_once_a_day() {
        let then = SystemTime::UNIX_EPOCH;
        assert_eq!(Reach::since(None, then), Reach::Whole);
        for (after, reach) in [
            (Duration::ZERO, Reach::Fresh),
            (WHOLE.saturating_sub(Duration::from_secs(1)), Reach::Fresh),
            (WHOLE, Reach::Whole),
        ] {
            assert_eq!(Reach::since(Some(then), then + after), reach, "{after:?}");
        }
        assert_eq!(
            Reach::since(Some(then + WHOLE), then),
            Reach::Whole,
            "a clock set back"
        );
    }
}
