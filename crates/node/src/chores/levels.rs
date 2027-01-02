//! Brings each CFT shard to the course that the meta shard decided on: the level
//! its commands are done by (`specs/levels`).
//!
//! The node that leads the meta shard records the first course, and raises the
//! level once every node knows the next one and waited
//! [`PATIENCE`], unless the operator holds it. Each node
//! has the shards that it leads take the last course, and writes an image of
//! each of its replicas that took one: only then can the node go back to the
//! release before, after the level went back.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::SystemTime;

use oleaph_bft::{Running, Time};
use oleaph_consensus::{Duty, NodeId, Replicated as _};
use oleaph_levels::{Course, Release};
use oleaph_meta::{Heading, Meta, MetaError, PATIENCE, Registry};
use oleaph_net::{Quic, Replica, Store};
use oleaph_release as release;
use oleaph_shard::ShardId;
use oleaph_vault::Directory;

/// The course that a shard begins on which starts now, as `registry` records it.
///
/// That of `meta`, this node's replica of the meta shard, if none is recorded
/// yet.
#[must_use]
pub fn course(registry: &Registry, meta: &Replica) -> Course {
    let heading = registry.heading();
    heading.map_or_else(|| meta.course(), |heading| heading.course())
}

/// How a node with the directory `dir` runs its release.
///
/// It tells the others of it once it ran that for a while, as they may raise the
/// level of a BFT shard then, and no node goes back to the release before after
/// that. Where the directory does not tell since when, it counts from now.
#[must_use]
pub fn running(dir: &Path) -> Running {
    let since = release::since(&Directory::new(dir.to_owned()));
    let since = since.ok().flatten().unwrap_or_else(SystemTime::now);
    let from = since.checked_add(PATIENCE).unwrap_or(since);
    Running::new(Release::OURS).told_from(Time::of(from))
}

/// A round: what is left undone is done on the next one.
///
/// # Errors
///
/// When the meta shard did not record what it decided on.
pub async fn follow(store: &Store, ask: &Quic) -> Result<(), MetaError> {
    let Some(meta) = store.inbox().replica(ShardId::META) else {
        return Ok(());
    };
    // It may be behind: then a later round goes on.
    let Ok(registry) = meta.read_local(|state| Registry::read(state.kv())) else {
        return Ok(());
    };
    if let Some(heading) = registry.heading() {
        for replica in store.replicas() {
            take(&replica, heading.course()).await;
        }
    }
    if meta.duty() == Duty::Mine
        && let Some(next) = decided(&registry, &meta, SystemTime::now())
    {
        let _recorded = Meta::new(&meta, ask).head(next).await?;
    }
    Ok(())
}

/// Has the shard of `replica` take `course` if it leads it, and its own disk
/// hold a state from after that.
async fn take(replica: &Replica, course: Course) {
    if !replica.is_initialized() {
        return;
    }
    let held = replica.course();
    if replica.duty() == Duty::Mine && held.taking(course) != held {
        // One that did not is asked again on the next round.
        drop(replica.take_course(course).await);
    }
    let on = replica.course();
    if replica
        .footing()
        .is_some_and(|footing| footing.course() != on)
    {
        replica.compact();
    }
}

/// What the meta shard, whose leader is `meta`, is to decide on at `now`, if
/// anything.
fn decided(registry: &Registry, meta: &Replica, now: SystemTime) -> Option<Heading> {
    if registry.heading().is_none() {
        return Some(Heading::new(meta.course()));
    }
    let ready = registry.ready(&members(meta), meta.course()).ok()?;
    let rest = ready.rest(now)?;
    rest.is_zero().then(|| ready.raised())
}

/// The nodes that hold a replica of the meta shard.
pub(crate) fn members(meta: &Replica) -> BTreeSet<NodeId> {
    meta.members().peers().map(|(node, _)| node).collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use oleaph_crypto::NodeSecret;
    use oleaph_levels::Step;
    use oleaph_meta::{Announcement, Known, Placement, Reported};
    use oleaph_net::{Endpoint, Server};
    use oleaph_raft::{Member, Settings};
    use oleaph_storage::{Command, WriteBatch};

    use super::*;
    use crate::chores::install::discard::tests::{founded, leading};

    /// The node of [`founded`], started again on `dir` as one of `release`.
    fn opened(dir: &Path, release: Release) -> (Store, Quic, Server) {
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let here = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(here, member.secret(), [].into()).unwrap();
        let located = member.at(endpoint.local_addr().unwrap());
        let settings = Settings::default().releasing(release);
        let quic = endpoint.transport();
        let store = Store::open(located, dir, settings, quic.clone()).unwrap();
        let server = endpoint.serve(store.inbox()).unwrap();
        (store, quic, server)
    }

    /// Has each shard of `store` follow until its disk holds what it did at the
    /// level of `heading`, which the meta shard records first.
    async fn brought(store: &Store, ask: &Quic, heading: Heading) {
        let meta = leading(store, ShardId::META).await;
        let said = Meta::new(&meta, ask).head(heading).await.unwrap();
        assert_eq!(said, Reported::Recorded);
        let on = |replica: &Replica| replica.footing().map(|footing| footing.course());
        let mut rounds = 0..1_000;
        while rounds.next().is_some() {
            follow(store, ask).await.unwrap();
            let replicas = store.replicas();
            if replicas.iter().all(|it| on(it) == Some(heading.course())) {
                assert!(replicas.iter().all(|it| it.course() == heading.course()));
                return;
            }
            // What it follows by goes on meanwhile.
            let put = Command::Kv(WriteBatch::new().put("a", "1"));
            let _put = meta.propose(put).await.unwrap();
        }
        panic!("a shard never took {heading:?}");
    }

    #[test]
    fn a_node_tells_of_its_release_a_day_after_it_first_ran_that() {
        let root = tempfile::tempdir().unwrap();
        let files = Directory::new(root.path().to_owned());
        release::claim(&files, || Ok(false)).unwrap();
        let since = release::since(&files).unwrap().unwrap();
        let day = Duration::from_secs(24 * 60 * 60);
        let told = Running::new(Release::OURS).told_from(Time::of(since + day));
        assert_eq!(running(root.path()), told);
        assert_eq!(running(root.path()), told, "nor later if it starts again");
    }

    //= docs/cluster.md#levels
    //# A day after the last node told that it knows the next level, the shards go
    //# to it.
    #[tokio::test]
    async fn shards_go_to_the_next_level_once_every_node_knew_it_for_a_day_and_back() {
        let dir = tempfile::tempdir().unwrap();
        let first = {
            let (store, _server) = founded(dir.path());
            leading(&store, ShardId::FIRST).await.course()
        };

        let next = Release::of(first.level().next());
        let (store, ask, _server) = opened(dir.path(), next);
        let meta = leading(&store, ShardId::META).await;
        let calls = Meta::new(&meta, &ask);
        follow(&store, &ask).await.unwrap();
        let recorded = || meta.read_local(|state| Registry::read(state.kv()).unwrap());
        let heading = recorded().heading();
        assert_eq!(heading, Some(Heading::new(first)), "the one it is on");
        assert_eq!(course(&recorded(), &meta), first);
        assert_eq!(members(&meta), BTreeSet::from([meta.id()]));

        let now = SystemTime::UNIX_EPOCH;
        let after = |rest| decided(&recorded(), &meta, now.checked_add(rest).unwrap());
        let known = Known::new(meta.id(), next, now);
        let told = calls.announce(Announcement::Release(known)).await.unwrap();
        assert_eq!(told, Reported::Recorded);
        assert_eq!(after(PATIENCE), None, "s1 did not tell its level");
        let data = leading(&store, ShardId::FIRST).await;
        let placed = Placement::of(&data).on(data.course());
        assert_eq!(calls.report(&placed).await.unwrap(), Reported::Recorded);
        assert_eq!(after(Duration::ZERO), None, "it may still go back alone");
        let raised = after(PATIENCE).unwrap();
        assert_eq!(raised.course(), first.then(Step::Raise).unwrap());

        brought(&store, &ask, raised).await;
        brought(&store, &ask, raised.then(Step::Lower).unwrap()).await;

        let applied = data.status().applied();
        follow(&store, &ask).await.unwrap();
        assert_eq!(data.status().applied(), applied, "it is asked once");
    }
}
