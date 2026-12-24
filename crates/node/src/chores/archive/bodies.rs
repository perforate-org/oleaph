//! Sending the chunks that lie beside the shards to the archive: the bodies
//! of large objects, which the shards' logs only name. See
//! [`oleaph_raft::Held`].

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_client::{ChunkName, Client, Shards};
use oleaph_net::{Quic, Wall};
use oleaph_objects::{Catalog, Depot, Keys, Marking, Store};
use oleaph_raft::{Archive, Broken, Held};
use oleaph_shard::NamespaceId;

/// How often a node looks for chunks it keeps that the archive lacks,
/// whether it saw them come or not.
const WHOLE: Duration = Duration::from_secs(24 * 60 * 60);

/// The chunks a node keeps, and what names them.
#[derive(Debug, Clone)]
pub struct Bodies<S = Arc<Client<Quic, Wall>>> {
    depot: Arc<Depot>,
    /// Reads the catalogs that name them.
    client: S,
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

impl<S: Shards> Bodies<S> {
    /// The chunks in `depot`, named by the catalogs `client` reaches.
    #[must_use]
    pub const fn new(depot: Arc<Depot>, client: S) -> Self {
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

    /// Sees to the chunks of `archive` that are of `namespaces`: it gets those
    /// it lacks from whichever node keeps them, and lets those go that no
    /// moment from `kept` on needs.
    ///
    /// # Errors
    ///
    /// When the archive cannot be read or changed.
    pub async fn tend(
        self,
        archive: Archive,
        namespaces: Those,
        kept: SystemTime,
    ) -> Result<(), Broken> {
        let held = Held::of(archive);
        let mut hashes = blocking({
            let held = held.clone();
            move || held.hashes()
        })
        .await?;
        let namespaces = match namespaces {
            Those::Of(ours) => ours,
            Those::Every(ours) => hashes.keys().copied().chain(ours).collect(),
        };
        for namespace in namespaces {
            let there = hashes.remove(&namespace).unwrap_or_default();
            let catalog = Catalog::new(Keys::of(&self.client, namespace));
            tended(&held, (namespace, there), &catalog, kept).await?;
        }
        Ok(())
    }
}

/// The namespaces whose chunks in the archive a node sees to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Those {
    /// These, those of its BFT shards: each member of a committee sees to
    /// what it archives itself.
    Of(BTreeSet<NamespaceId>),
    /// These, and every other the archive holds chunks of, as the node that
    /// leads the meta shard does.
    Every(BTreeSet<NamespaceId>),
}

/// Puts the chunks that `catalog`, that of `namespace`, names in `held`, but
/// for those `there` already: a node may archive a shard whose other
/// replicas alone took a chunk. Then removes those it did not name since
/// `kept`, marking those it does not name now.
///
/// A chunk that no node hands over goes with the next look, and those of a
/// catalog that cannot be read whole stay as they are.
///
/// # Errors
///
/// When the archive cannot be read or changed.
async fn tended<S: Store>(
    held: &Held,
    (namespace, there): (NamespaceId, BTreeSet<[u8; 32]>),
    catalog: &Catalog<S>,
    kept: SystemTime,
) -> Result<(), Broken> {
    // As of long ago: it only reads.
    let marks = Marking::of(catalog).mark(SystemTime::UNIX_EPOCH).await;
    let Ok(marks) = marks else {
        return Ok(());
    };
    for (name, at) in marks.iter() {
        if there.contains(name.as_bytes()) {
            continue;
        }
        if let Ok(Some(chunk)) = catalog.store().chunk(at, name).await {
            let held = held.clone();
            blocking(move || held.put(namespace, chunk.as_bytes())).await?;
        }
    }
    // A chunk named between two looks, neither of which saw it named, was
    // still named after its mark.
    let before = kept.checked_sub(WHOLE).unwrap_or(SystemTime::UNIX_EPOCH);
    let held = held.clone();
    let is_named = move |hash: &[u8; 32]| marks.names(ChunkName::from_bytes(*hash));
    let _removed = blocking(move || held.trim(namespace, is_named, before)).await?;
    Ok(())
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
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use oleaph_client::{Call, Chunk, ChunkName, Reply, Shards};
    use oleaph_meta::Assurance;
    use oleaph_objects::{Depot, Store as _, When};
    use oleaph_raft::{Archive, Held};
    use oleaph_shard::{NamespaceId, Shard, ShardId};
    use oleaph_storage::{Deadline, TxnId};

    use super::{Bodies, Reach, Those, WHOLE, lacking, send, tended};
    use crate::bodies::shelf::Shelf;

    /// No shard at all.
    struct Nowhere;

    impl Shards for Nowhere {
        fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
            None
        }

        async fn refresh(&self) -> Vec<Shard> {
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            None
        }

        fn now(&self) -> Deadline {
            Deadline::new(0)
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }
    }

    #[tokio::test]
    async fn what_a_catalog_out_of_reach_names_stays() {
        let root = tempfile::tempdir().unwrap();
        let depot = Arc::new(Depot::open(root.path().join("chunks")).unwrap());
        let archive = Archive::new(root.path().join("archive"));
        let held = Held::of(archive.clone());
        let ours = NamespaceId::new(1);
        held.put(ours, b"a chunk").unwrap();
        let bodies = Bodies::new(depot, Arc::new(Nowhere));
        let later = SystemTime::UNIX_EPOCH + 100_000 * WHOLE;
        let every = Those::Every(BTreeSet::new());
        for those in [Those::Of([ours].into()), every.clone(), every] {
            let tended = bodies.clone().tend(archive.clone(), those, later);
            tended.await.unwrap();
        }
        assert_eq!(held.hashes().unwrap()[&ours].len(), 1, "nobody read it");

        let file = root.path().join("file");
        std::fs::write(&file, "").unwrap();
        let none = Those::Of(BTreeSet::new());
        let tended = bodies.tend(Archive::new(file), none, later).await;
        assert!(tended.is_err(), "no archive lies in a file");
    }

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

    #[tokio::test]
    async fn the_archive_gets_what_a_catalog_names_from_whoever_keeps_it() {
        let root = tempfile::tempdir().unwrap();
        let held = Held::of(Archive::new(root.path().to_owned()));
        let (shelf, ours) = (Shelf::default(), NamespaceId::new(1));
        let there = || held.hashes().unwrap().remove(&ours).unwrap_or_default();
        let all = |chunks: &[&Chunk]| -> BTreeSet<[u8; 32]> {
            chunks
                .iter()
                .map(|chunk| *chunk.name().as_bytes())
                .collect()
        };
        let look = async |kept| {
            tended(&held, (ours, there()), &shelf.catalog(), kept)
                .await
                .unwrap();
        };

        // Long after any mark it makes.
        let later = SystemTime::UNIX_EPOCH + 100_000 * WHOLE;

        let (kept, lost) = (shelf.stock(1).await, shelf.stock(2).await);
        shelf.lose(&lost);
        look(SystemTime::UNIX_EPOCH).await;
        assert_eq!(there(), all(&[&kept]), "what a node hands over");
        shelf.hold(b"", &lost).await.unwrap();
        look(SystemTime::UNIX_EPOCH).await;
        assert_eq!(there(), all(&[&kept, &lost]), "the rest with the next look");
        shelf.lose(&kept);
        look(SystemTime::UNIX_EPOCH).await;
        assert_eq!(there().len(), 2, "it holds that itself");

        let key = b"objects/notes/k/1".to_vec();
        shelf.delete(key).await.unwrap();
        look(SystemTime::UNIX_EPOCH).await;
        look(SystemTime::UNIX_EPOCH).await;
        assert_eq!(there().len(), 2, "a moment to be kept may name it");
        look(later).await;
        assert_eq!(there(), all(&[&lost]), "none does any more");
        let broken = b"objects/notes/k/2".to_vec();
        let _put = shelf.put(broken, vec![0xff], When::Always).await.unwrap();
        look(SystemTime::UNIX_EPOCH).await;
        look(later).await;
        assert_eq!(there(), all(&[&lost]), "nothing goes by a catalog not read");
    }
}
