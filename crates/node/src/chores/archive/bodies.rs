//! Sending the chunks that lie beside the shards to the archive: the bodies
//! of large objects, which the shards' logs only name. See
//! [`oleaph_raft::Held`].

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oleaph_client::{Chunk, ChunkName, Client, Direct, Shards};
use oleaph_consensus::NodeId;
use oleaph_net::{Near, Wall};
use oleaph_objects::{Catalog, Depot, Keys, Marking, Store};
use oleaph_raft::{Archive, Broken, Held};
use oleaph_shard::NamespaceId;

/// How often a node looks for chunks it keeps that the archive lacks,
/// whether it saw them come or not.
const WHOLE: Duration = Duration::from_secs(24 * 60 * 60);

/// The chunks a node keeps, and what names them.
#[derive(Debug, Clone)]
pub struct Bodies<S = Arc<Client<Near, Wall>>> {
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

    /// Sends the chunks this node, `me`, keeps to `archive`: those of
    /// `namespaces` it keeps whole, and those of whose keepers it is the
    /// first, whatever part of them it keeps. What failed goes with the next
    /// round.
    ///
    /// # Errors
    ///
    /// When they cannot be read, or the archive cannot be written.
    pub async fn send(
        &self,
        archive: Archive,
        (me, namespaces): (NodeId, BTreeSet<NamespaceId>),
        reach: Reach,
    ) -> Result<(), Broken> {
        let held = Held::of(archive);
        let mut due = self.depot.fresh();
        let sent = async {
            due.extend(self.lacking(&held, reach).await?);
            if !due.is_empty() {
                // Its keepers may be others than when this client learned them
                // last, and one that does not know that it is the first of
                // them passes the chunk over.
                let _shards = self.client.refresh().await;
            }
            due.retain(|(namespace, name)| {
                let keepers = Direct::new(&self.client).seats(*namespace, None, *name);
                let first = keepers.map(|keepers| keepers.first());
                first.map_or_else(|| namespaces.contains(namespace), |first| first == Some(me))
            });
            self.each(&held, &mut due).await
        }
        .await;
        self.depot.renew(due);
        sent
    }

    /// Sends each of `due` to `held`, and takes it out. One that cannot be
    /// had now holds none of the others up.
    async fn each(
        &self,
        held: &Held,
        due: &mut BTreeSet<(NamespaceId, ChunkName)>,
    ) -> Result<(), Broken> {
        let mut had = Ok(());
        for (namespace, name) in due.clone() {
            let there = held.clone();
            // One whose pieces moved is fresh with others, and there.
            if blocking(move || there.keeps(namespace, name.as_bytes())).await? {
                let _there = due.remove(&(namespace, name));
                continue;
            }
            match self.whole(namespace, name).await {
                Ok(Some(chunk)) => {
                    let held = held.clone();
                    blocking(move || held.put(namespace, chunk.as_bytes())).await?;
                }
                // Of one just put, the others may not have their pieces yet.
                Ok(None) if self.keeps(namespace, name).await? => continue,
                // One swept since is named by nothing.
                Ok(None) => {}
                Err(error) => {
                    had = Err(error.into());
                    continue;
                }
            }
            let _sent = due.remove(&(namespace, name));
        }
        had
    }

    /// Whether this node keeps any part of the chunk of `namespace` named
    /// `name`.
    async fn keeps(&self, namespace: NamespaceId, name: ChunkName) -> Result<bool, Broken> {
        let depot = Arc::clone(&self.depot);
        blocking(move || Ok(!depot.shares(namespace, name)?.is_empty())).await
    }

    /// The chunk of `namespace` named `name`, from this node if it keeps it
    /// whole, and else from those that keep its pieces.
    async fn whole(
        &self,
        namespace: NamespaceId,
        name: ChunkName,
    ) -> std::io::Result<Option<Chunk>> {
        let depot = Arc::clone(&self.depot);
        let kept = tokio::task::spawn_blocking(move || depot.chunk(namespace, name));
        if let Some(chunk) = kept.await?? {
            return Ok(Some(chunk));
        }
        let made = Direct::new(&self.client).chunk(namespace, None, name);
        made.await.map_err(std::io::Error::other)
    }

    /// The chunks to send to `held` beside the fresh ones.
    async fn lacking(
        &self,
        held: &Held,
        reach: Reach,
    ) -> Result<BTreeSet<(NamespaceId, ChunkName)>, Broken> {
        if reach == Reach::Fresh {
            return Ok(BTreeSet::new());
        }
        let (depot, held) = (Arc::clone(&self.depot), held.clone());
        blocking(move || {
            let there = held.hashes()?;
            let mut lacking = BTreeSet::new();
            for namespace in depot.namespaces()? {
                let there = there.get(&namespace);
                let names = depot.kept(namespace)?.into_keys();
                lacking.extend(
                    names
                        .filter(|name| !there.is_some_and(|there| there.contains(name.as_bytes())))
                        .map(|name| (namespace, name)),
                );
            }
            Ok(lacking)
        })
        .await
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
        // Who keeps them may have changed since the last look.
        let _shards = self.client.refresh().await;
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
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, SystemTime};

    use oleaph_client::{Call, Chunk, ChunkName, Direct, Reply, Request, Shards, Share, Sharing};
    use oleaph_consensus::NodeId;
    use oleaph_meta::Assurance;
    use oleaph_meta::keepers::{Keeper, Layouts, Room};
    use oleaph_objects::{Depot, Store as _, When};
    use oleaph_raft::{Archive, Held};
    use oleaph_shard::{NamespaceId, Shard, ShardId};
    use oleaph_storage::{Deadline, TxnId};

    use super::{Bodies, Reach, Those, WHOLE, tended};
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
            Deadline::ZERO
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

    /// A cluster whose keepers are nodes 1 to `keepers`, each of which has
    /// all of the chunk that `gives` is. Who they are is not known until it is
    /// asked for.
    struct Keeping {
        layouts: Arc<Layouts>,
        learned: OnceLock<()>,
        gives: Option<Chunk>,
    }

    impl Keeping {
        fn new(keepers: u64, gives: Option<Chunk>) -> Arc<Self> {
            let room = Room::new(1).unwrap();
            let keepers = (1..=keepers).map(|id| Keeper::new(NodeId::new(id), room, None));
            let keepers: Vec<Keeper> = keepers.collect();
            let layouts = Layouts::default().next(&keepers, &BTreeSet::new());
            let layouts = Arc::new(layouts.unwrap_or_default());
            Arc::new(Self {
                layouts,
                learned: OnceLock::new(),
                gives,
            })
        }

        /// The first keeper of the chunk `name` of `namespace`.
        async fn first(&self, namespace: NamespaceId, name: ChunkName) -> NodeId {
            let _shards = self.refresh().await;
            let seats = Direct::new(self).seats(namespace, None, name);
            seats.unwrap().first().unwrap()
        }
    }

    impl Shards for Keeping {
        fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
            None
        }

        fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
            Some(Assurance::Cft)
        }

        async fn refresh(&self) -> Vec<Shard> {
            let _first = self.learned.get_or_init(|| ());
            Vec::new()
        }

        async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
            None
        }

        fn now(&self) -> Deadline {
            Deadline::ZERO
        }

        fn next_txn(&self) -> TxnId {
            TxnId::new(1)
        }

        fn layouts(&self) -> Arc<Layouts> {
            let known = self.learned.get().map(|()| Arc::clone(&self.layouts));
            known.unwrap_or_default()
        }

        fn nodes(&self) -> BTreeSet<NodeId> {
            (1..=6).map(NodeId::new).collect()
        }

        async fn ask_one(&self, _node: NodeId, request: Request) -> Option<Reply> {
            let Request::Share(_, sharing) = request else {
                return None;
            };
            let gives = self.gives.as_ref()?;
            Some(Reply::Shares(match sharing {
                Sharing::Give(_, part) => Share::of(gives, [part]),
                Sharing::Hold(_) | Sharing::Affirm(..) | Sharing::Any(_) | _ => Vec::new(),
            }))
        }
    }

    #[tokio::test]
    async fn a_round_sends_what_the_archive_lacks_of_the_namespaces_it_is_for() {
        let root = tempfile::tempdir().unwrap();
        let depot = Arc::new(Depot::open(root.path().join("chunks")).unwrap());
        let archive = Archive::new(root.path().join("archive"));
        let held = Held::of(archive.clone());
        let (ours, other) = (NamespaceId::new(1), NamespaceId::new(2));
        let bodies = Bodies::new(Arc::clone(&depot), Keeping::new(0, None));
        let send = async |reach| {
            let of = (NodeId::new(1), BTreeSet::from([ours]));
            bodies.send(archive.clone(), of, reach).await.unwrap();
        };
        let put = |namespace, bytes: &[u8]| -> ChunkName {
            let chunk = Chunk::new(bytes.to_vec()).unwrap();
            depot.hold(namespace, &Share::Whole(chunk.clone())).unwrap();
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
        send(Reach::Fresh).await;
        assert!(!there(&old), "not fresh");
        let new = put(ours, b"new");
        send(Reach::Fresh).await;
        assert!(there(&new) && !there(&old));
        assert!(depot.fresh().is_empty(), "sent once");
        let whole = async |namespace| {
            let lacking = bodies.lacking(&held, Reach::Whole).await.unwrap();
            let of = lacking.into_iter().filter(|(of, _)| *of == namespace);
            of.map(|(_, name)| name).collect::<Vec<_>>()
        };
        assert_eq!(whole(ours).await, [old], "and none it holds");
        send(Reach::Whole).await;
        assert!(there(&old));
        assert!(whole(ours).await.is_empty());
    }

    #[tokio::test]
    async fn the_first_keeper_of_a_chunk_sends_it_whole() {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let held = Held::of(archive.clone());
        let ours = NamespaceId::new(1);
        let chunk = Chunk::new(b"in pieces".to_vec()).unwrap();
        let name = chunk.name();
        let cluster = || Keeping::new(6, Some(chunk.clone()));
        let first = cluster().first(ours, name).await;
        let mut senders = Vec::new();
        for id in (1..=6).map(NodeId::new) {
            let depot = Depot::open(root.path().join(id.get().to_string())).unwrap();
            let _from_now_on = depot.fresh();
            let piece = Share::of(&chunk, ["4+2.0".parse().unwrap()]);
            depot.hold(ours, &piece[0]).unwrap();
            let bodies = Bodies::new(Arc::new(depot), cluster());
            let before = held.hashes().unwrap().len();
            // It holds no shard of the namespace.
            let of = (id, BTreeSet::new());
            bodies
                .send(archive.clone(), of, Reach::Fresh)
                .await
                .unwrap();
            let after = held.hashes().unwrap().len();
            senders.extend((after > before).then_some(id));
        }
        assert_eq!(senders, [first]);
        let whole = held.get(ours, name.as_bytes()).unwrap();
        assert_eq!(whole.as_deref(), Some(chunk.as_bytes()));

        // One that cannot be made now goes with a later round.
        let depot = Arc::new(Depot::open(root.path().join("late")).unwrap());
        let _from_now_on = depot.fresh();
        let late = Chunk::new(b"late".to_vec()).unwrap();
        let piece = Share::of(&late, ["4+2.0".parse().unwrap()]);
        depot.hold(ours, &piece[0]).unwrap();
        let round = async |gives| {
            let giving = Keeping::new(6, gives);
            let of = (giving.first(ours, late.name()).await, BTreeSet::new());
            let bodies = Bodies::new(Arc::clone(&depot), giving);
            bodies.send(archive.clone(), of, Reach::Fresh).await
        };
        assert!(round(None).await.is_err());
        // They answer, and have none of it yet.
        assert!(round(Some(chunk.clone())).await.is_ok());
        assert!(held.get(ours, late.name().as_bytes()).unwrap().is_none());
        assert!(round(Some(late.clone())).await.is_ok());
        assert!(held.get(ours, late.name().as_bytes()).unwrap().is_some());
    }

    /// A chunk the archive has is not made again for a piece that moved.
    #[tokio::test]
    async fn a_chunk_that_is_there_is_not_sent_again() {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let ours = NamespaceId::new(1);
        let chunk = Chunk::new(b"a chunk".to_vec()).unwrap();
        let held = Held::of(archive.clone());
        held.put(ours, chunk.as_bytes()).unwrap();
        let depot = Arc::new(Depot::open(root.path().join("depot")).unwrap());
        let _from_now_on = depot.fresh();
        let piece = Share::of(&chunk, ["4+2.0".parse().unwrap()]);
        depot.hold(ours, &piece[0]).unwrap();
        // None of them would give a piece of it.
        let keeping = Keeping::new(6, None);
        let of = (keeping.first(ours, chunk.name()).await, BTreeSet::new());
        let bodies = Bodies::new(Arc::clone(&depot), keeping);
        let sent = bodies.send(archive, of, Reach::Fresh).await;
        assert!(sent.is_ok() && depot.fresh().is_empty());
    }

    /// A chunk that no one has is looked for again only while this node keeps
    /// a part of it: one swept since is named by nothing.
    #[tokio::test]
    async fn a_chunk_swept_before_it_was_sent_is_not_due_any_more() {
        let root = tempfile::tempdir().unwrap();
        let archive = Archive::new(root.path().join("archive"));
        let ours = NamespaceId::new(1);
        let depot = Arc::new(Depot::open(root.path().join("depot")).unwrap());
        // The others answer, and have nothing but this.
        let other = Chunk::new(b"another".to_vec()).unwrap();
        let round = async |name| {
            let _before = depot.fresh();
            depot.renew(BTreeSet::from([(ours, name)]));
            let keeping = Keeping::new(6, Some(other.clone()));
            let of = (keeping.first(ours, name).await, BTreeSet::new());
            let bodies = Bodies::new(Arc::clone(&depot), keeping);
            let sent = bodies.send(archive.clone(), of, Reach::Fresh).await;
            sent.unwrap();
            depot.fresh()
        };

        let kept = Chunk::new(b"kept".to_vec()).unwrap();
        let piece = Share::of(&kept, ["4+2.0".parse().unwrap()]);
        depot.hold(ours, &piece[0]).unwrap();
        assert_eq!(round(kept.name()).await, [(ours, kept.name())].into());
        let gone = Chunk::new(b"gone".to_vec()).unwrap().name();
        assert_eq!(round(gone).await, BTreeSet::new());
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
