//! Deleting the bodies of old versions of apps that nothing needs any more,
//! neither a replica that starts again nor a restore from the archive.
//!
//! The node that leads the meta shard does so, by what every node reported of
//! its replicas' images ([`report`](crate::chores::report)). An archive that only
//! other nodes send to is not seen from here: give every node the same.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::{Archived, Assurance, Placement, Registry, Space};
use oleaph_net::Store;
use oleaph_raft::Archive;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, Revision};

/// How long a replica may go back to before a change of its apps, for want of
/// writes: it writes an image then, as it would have after more of them.
const PATIENCE: Duration = Duration::from_secs(3600);

/// How long after a look into the archive the next one is: it may be far away,
/// and gets a new image of a shard now and then alone.
const LOOKS: Duration = Duration::from_secs(600);

/// What a round does about the archive.
#[derive(Debug, Clone, Copy)]
enum Look<'archive> {
    /// There is none.
    Nowhere,
    /// It is looked into on a later round. Nothing goes that it may need.
    Later,
    /// It is looked into.
    Into(&'archive Archive),
}

/// What this node does for old versions to go, from round to round.
#[derive(Debug, Default)]
pub struct Discarding {
    /// Since when the replicas here have no image of their shards' last
    /// change of apps.
    behind: BTreeMap<ShardId, Deadline>,
    /// When the node looked into the archive last.
    looked: Option<Deadline>,
}

impl Discarding {
    /// Does what is due of it now. What fails is tried again on a later round.
    pub async fn next(&mut self, store: &Store, archive: Option<&Archive>) {
        let now = Deadline::of(SystemTime::now());
        self.catch_up(store, now);
        let _gone: Option<usize> = discard(store, self.look(archive, now)).await;
    }

    /// What a round at `now` does about `archive`.
    fn look<'archive>(
        &mut self,
        archive: Option<&'archive Archive>,
        now: Deadline,
    ) -> Look<'archive> {
        match archive {
            None => Look::Nowhere,
            Some(archive) if self.is_look_due(now) => Look::Into(archive),
            Some(_) => Look::Later,
        }
    }

    /// Whether to look into the archive again at `now`.
    fn is_look_due(&mut self, now: Deadline) -> bool {
        let due = self.looked.is_none_or(|last| now.since(last) >= LOOKS);
        if due {
            self.looked = Some(now);
        }
        due
    }

    /// Has each replica of `store` that has been behind for [`PATIENCE`] at
    /// `now` write an image. Until every replica did, no body goes.
    fn catch_up(&mut self, store: &Store, now: Deadline) {
        for replica in store.replicas() {
            let Some(footing) = replica.footing() else {
                continue;
            };
            let last = replica.read_local(|state| state.kv().revision());
            if self.is_overdue(replica.shard_id(), (footing.revision(), last), now) {
                replica.compact();
            }
        }
    }

    /// Whether `shard`, whose apps are at the revision `last`, has had no
    /// image of it for long at `now`, but one of the revision `imaged`.
    fn is_overdue(
        &mut self,
        shard: ShardId,
        (imaged, last): (Revision, Revision),
        now: Deadline,
    ) -> bool {
        if imaged >= last {
            let _since = self.behind.remove(&shard);
            return false;
        }
        let since = *self.behind.entry(shard).or_insert(now);
        now.since(since) >= PATIENCE
    }
}

/// Deletes what nothing needs any more, the archive included.
///
/// Only the node whose [`Duty`] the meta shard's chores are does. It is how
/// many bodies went, or `None` when another node does, or it failed, and is
/// to be tried again.
async fn discard(store: &Store, look: Look<'_>) -> Option<usize> {
    let meta = store.inbox().replica(ShardId::META)?;
    if meta.duty() != Duty::Mine {
        return None;
    }
    let (some, registry) = meta.read_local(|state| {
        let some = oleaph_meta::is_any_left(state.kv());
        (some, Registry::read(state.kv()))
    });
    if !some.ok()? {
        return Some(0);
    }
    let now = Deadline::of(SystemTime::now());
    let archived = match look {
        Look::Nowhere => Archived::Nowhere,
        Look::Later => Archived::Since(None),
        Look::Into(archive) => {
            Archived::Since(grounded(archive.clone(), &registry.ok()?, now).await?)
        }
    };
    oleaph_meta::discard(&meta, now, archived).await.ok()
}

/// The moment that `archive` has an image of every shard from after which
/// runs apps by the records of `registry`, as [`Archive::grounded`] tells at
/// `now`: `None` when it cannot be read.
async fn grounded(
    archive: Archive,
    registry: &Registry,
    now: Deadline,
) -> Option<Option<Deadline>> {
    let spaces = registry.spaces().map(|(_, space)| space);
    let spaces = spaces.filter(|space| space.assurance() == Assurance::Cft);
    let spaces: Vec<SpaceId> = spaces.map(Space::id).collect();
    let shards = registry.placements().map(Placement::shard);
    let shards = shards.filter(|shard| spaces.contains(&shard.space()));
    let shards: Vec<ShardId> = shards.map(Shard::id).collect();
    let looking = tokio::task::spawn_blocking(move || archive.grounded(shards, now));
    looking.await.ok()?.ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroU64;
    use std::path::Path;
    use std::sync::Arc;

    use oleaph_consensus::Replicated as _;
    use oleaph_crypto::NodeSecret;
    use oleaph_net::{Endpoint, Replica, Server};
    use oleaph_raft::{Member, NodeId, Role, Settings};
    use oleaph_storage::{Command, Install, Lineup, WriteBatch};

    use super::{
        Archive, Deadline, Discarding, LOOKS, Look, PATIENCE, Registry, Revision, ShardId, Store,
        grounded,
    };

    const START: Deadline = Deadline::from_millis(1_000);

    /// A node in `dir` that founded a cluster of its own, serving until the
    /// server goes. It keeps what its shards applied for an archive.
    pub(crate) fn founded(dir: &Path) -> (Store, Server) {
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let here = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(here, member.secret(), BTreeMap::new()).unwrap();
        let peer = member.peer(endpoint.local_addr().unwrap());
        let located = member.at(peer.addr());
        let settings = Settings::default().trailing(NonZeroU64::new(1 << 26).unwrap());
        let store = Store::open(located, dir, settings, endpoint.transport()).unwrap();
        let server = endpoint.serve(store.inbox()).unwrap();
        store.found([(NodeId::new(1), peer)]).unwrap();
        (store, server)
    }

    /// The replica of `shard` in `store`, once it leads.
    pub(crate) async fn leading(store: &Store, shard: ShardId) -> Arc<Replica> {
        let replica = store.inbox().replica(shard).unwrap();
        loop {
            let change = replica.changes();
            if replica.status().role() == Role::Leader {
                return replica;
            }
            change.await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_replica_behind_for_long_writes_an_image() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _server) = founded(dir.path());
        let first = leading(&store, ShardId::FIRST).await;
        let lineup = Lineup::new(Revision::new(4), BTreeMap::new());
        let changed = Command::Install(Install::Versions(lineup));
        let _done = first.propose(changed).await.unwrap();
        let revision = || first.footing().unwrap().revision();
        let mut discarding = Discarding::default();
        discarding.catch_up(&store, START);
        discarding.catch_up(&store, START.after(PATIENCE));
        // It writes the image beside them, and they are too few for one.
        let mut tries = 0..1_000;
        while revision() < Revision::new(4) && tries.next().is_some() {
            let put = Command::Kv(WriteBatch::new().put("a", "1"));
            let _put = first.propose(put).await.unwrap();
        }
        assert_eq!(revision(), Revision::new(4));
    }

    #[tokio::test]
    async fn an_archive_is_grounded_once_it_has_every_shard_that_runs_apps() {
        let [node, kept] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let (store, _server) = founded(node.path());
        let first = leading(&store, ShardId::FIRST).await;
        let meta = leading(&store, ShardId::META).await;
        let registry = meta.read_local(|state| Registry::read(state.kv()));
        let registry = registry.unwrap();
        let archive = Archive::new(kept.path().to_owned());
        let grounded = |now| grounded(archive.clone(), &registry, now);
        assert_eq!(grounded(START).await, Some(None));
        // Its clock is where it began, as nobody wrote to it.
        let _sent = archive.round(store.id(), &[first], || START).unwrap();
        assert_eq!(grounded(START).await, Some(Some(Deadline::ZERO)));
    }

    #[test]
    fn a_round_looks_into_an_archive_when_it_is_due() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::new(dir.path().to_owned());
        let mut discarding = Discarding::default();
        assert!(matches!(discarding.look(None, START), Look::Nowhere));
        assert!(matches!(
            discarding.look(Some(&archive), START),
            Look::Into(_)
        ));
        assert!(matches!(
            discarding.look(Some(&archive), START),
            Look::Later
        ));
    }

    #[test]
    fn a_replica_is_overdue_once_it_was_behind_for_long() {
        let [three, four] = [3, 4].map(ShardId::new);
        let at = |imaged, last| (Revision::new(imaged), Revision::new(last));
        let later = START.after(PATIENCE);
        let mut behind = Discarding::default();
        assert!(!behind.is_overdue(three, at(1, 2), START));
        assert!(!behind.is_overdue(three, at(1, 3), START.after(PATIENCE / 2)));
        assert!(!behind.is_overdue(four, at(1, 2), later), "not for long");
        assert!(behind.is_overdue(three, at(2, 3), later));
        assert!(!behind.is_overdue(three, at(3, 3), later), "it wrote one");
        assert!(!behind.is_overdue(three, at(3, 4), later), "anew");
    }

    #[test]
    fn the_archive_is_looked_into_now_and_then() {
        let mut discarding = Discarding::default();
        assert!(discarding.is_look_due(START));
        assert!(!discarding.is_look_due(START.after(LOOKS / 2)));
        assert!(discarding.is_look_due(START.after(LOOKS)));
        assert!(!discarding.is_look_due(START.after(LOOKS + LOOKS / 2)));
    }
}
