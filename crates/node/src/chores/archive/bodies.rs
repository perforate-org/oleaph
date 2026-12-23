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
        if is_recent(whole, now, WHOLE) {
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
        send(&self.depot, &Held::of(archive), namespaces, reach)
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

/// Sends the chunks of `namespaces` in `depot` to `held`, and has `depot`
/// give those that failed as fresh once more.
fn send(
    depot: &Depot,
    held: &Held,
    namespaces: &BTreeSet<NamespaceId>,
    reach: Reach,
) -> Result<(), Broken> {
    let mut due = depot.fresh();
    let sent = lacking(depot, held, reach).and_then(|lacking| {
        due.extend(lacking);
        due.retain(|(namespace, _)| namespaces.contains(namespace));
        each(depot, held, &mut due)
    });
    depot.renew(due);
    sent
}

/// Sends each of `due` in `depot` to `held`, and takes it out.
fn each(
    depot: &Depot,
    held: &Held,
    due: &mut BTreeSet<(NamespaceId, ChunkName)>,
) -> Result<(), Broken> {
    while let Some((namespace, name)) = due.first().copied() {
        // One swept since is named by nothing.
        if let Some(chunk) = depot.chunk(namespace, name)? {
            held.put(namespace, chunk.as_bytes())?;
        }
        let _sent = due.pop_first();
    }
    Ok(())
}

/// The chunks of `depot` to send to `held` beside the fresh ones.
fn lacking(
    depot: &Depot,
    held: &Held,
    reach: Reach,
) -> Result<BTreeSet<(NamespaceId, ChunkName)>, Broken> {
    let mut lacking = BTreeSet::new();
    if reach == Reach::Fresh {
        return Ok(lacking);
    }
    let there = held.hashes()?;
    for namespace in depot.namespaces()? {
        let there = there.get(&namespace);
        let names = depot.names(namespace)?.into_iter();
        lacking.extend(
            names
                .filter(|name| !there.is_some_and(|there| there.contains(name.as_bytes())))
                .map(|name| (namespace, name)),
        );
    }
    Ok(lacking)
}

/// Whether `last` was less than `within` before `now`. A clock set back does
/// what is asked early, which does no harm.
#[must_use]
pub fn is_recent(last: Option<SystemTime>, now: SystemTime, within: Duration) -> bool {
    last.and_then(|last| now.duration_since(last).ok())
        .is_some_and(|since| since < within)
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
    use std::collections::BTreeSet;
    use std::time::{Duration, SystemTime};

    use oleaph_client::{Chunk, ChunkName};
    use oleaph_objects::Depot;
    use oleaph_raft::{Archive, Held};
    use oleaph_shard::NamespaceId;

    use super::{Reach, WHOLE, lacking, send};

    #[test]
    fn every_chunk_is_looked_at_once_a_day() {
        assert_eq!(WHOLE, Duration::from_hours(24));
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

    #[test]
    fn a_round_sends_what_the_archive_lacks_of_the_namespaces_it_is_for() {
        let root = tempfile::tempdir().unwrap();
        let depot = Depot::open(root.path().join("chunks")).unwrap();
        let held = Held::of(Archive::new(root.path().join("archive")));
        let (ours, other) = (NamespaceId::new(1), NamespaceId::new(2));
        let all = BTreeSet::from([ours]);
        let put = |namespace, bytes: &[u8]| -> ChunkName {
            let chunk = Chunk::new(bytes.to_vec()).unwrap();
            depot.hold(namespace, &chunk).unwrap();
            chunk.name()
        };
        let there = |name: &ChunkName| {
            let hashes = held.hashes().unwrap();
            assert!(!hashes.contains_key(&other), "of a shard elsewhere");
            let hashes = hashes.get(&ours);
            hashes.is_some_and(|hashes| hashes.contains(name.as_bytes()))
        };

        // Held before the depot noted what is fresh.
        let old = put(ours, b"old");
        let _elsewhere = put(other, b"other");
        send(&depot, &held, &all, Reach::Fresh).unwrap();
        assert!(!there(&old), "not fresh");
        let new = put(ours, b"new");
        send(&depot, &held, &all, Reach::Fresh).unwrap();
        assert!(there(&new) && !there(&old));
        assert!(depot.fresh().is_empty(), "sent once");
        let whole = |namespace| {
            let lacking = lacking(&depot, &held, Reach::Whole).unwrap();
            let of = lacking.into_iter().filter(|(of, _)| *of == namespace);
            of.map(|(_, name)| name).collect::<Vec<_>>()
        };
        assert_eq!(whole(ours), [old], "and none it holds");
        send(&depot, &held, &all, Reach::Whole).unwrap();
        assert!(there(&old));
        assert!(whole(ours).is_empty());
    }
}
