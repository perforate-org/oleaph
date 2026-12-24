//! Founding a new cluster from what an old one left: a backup its console
//! wrote, or the archive its nodes kept, as of a moment.
//!
//! Each shard comes back as its own log had it, and the meta shard's
//! records of the others may be of a little earlier or later. So the
//! records are put right before anything starts: they list the shards that
//! came back and no other, and the next split gets an id none of them has.
//! An archive that lacks a shard which existed at the moment is refused: a
//! part of the keys would be gone without a word.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use oleaph_client::{Chunk, ChunkName};
use oleaph_meta::{Assurance, NamespaceName, Placement, Registry, Unread};
use oleaph_objects::Depot;
use oleaph_raft::{Archive, Audit, Backup, Broken, Check, Deadline, Held, NodeId, Peer, Verdict};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::KvState;

use crate::args::moment::Moment;
use crate::bodies::{self, CHUNKS, Uncarried};
use crate::charter::chronicle::Chronicle;

/// Why no cluster was founded from a backup or an archive.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Unrestored {
    /// The backup cannot be read or planted.
    #[error(transparent)]
    Raft(#[from] oleaph_raft::Error),
    /// The archive does not give the moment back.
    #[error(transparent)]
    Archive(#[from] Broken),
    /// The records of the old cluster do not decode.
    #[error("the old cluster's meta shard: {0}")]
    Registry(String),
    /// The bodies of a namespace's objects do not come back.
    #[error("the objects of {0}: {1}")]
    Bodies(NamespaceId, Uncarried),
    /// A record cannot be encoded.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The archive lacks the meta shard, or a part of the keys of a
    /// namespace.
    #[error(
        "the archive does not hold every shard of {} at that moment: it began too late, or a shard was just being split; ask for another moment",
        .0.as_ref().map_or_else(|| "the cluster".to_owned(), ToString::to_string)
    )]
    Partial(Option<NamespaceName>),
}

/// Plants the backup in `from` in the node directory `dir`, with `node`,
/// reached as `peer`, as the only voter of every shard. A node that
/// restored before holds its shards already, and goes on from them.
///
/// # Errors
///
/// When the backup cannot be read, or not planted.
pub fn backup(from: &Path, dir: &Path, node: NodeId, peer: Peer) -> Result<(), Unrestored> {
    if Backup::is_planted(dir)? {
        return Ok(());
    }
    let backup = Backup::read(from)?;
    // A backup of a node that held some shards alone gives those back.
    let backup = match reconciled(backup.clone(), node) {
        Err(Unrestored::Partial(_)) => backup,
        reconciled => reconciled?,
    };
    Ok(backup.plant(dir, node, peer)?)
}

/// Plants every shard of the archive in `from` as it was at `at`, as
/// [`backup`] plants a backup, and the chunks of the objects they name: how
/// many of those the archive lacks.
///
/// # Errors
///
/// When the archive does not give the moment back whole, or it cannot be
/// planted.
pub async fn rewound(
    from: &Archive,
    at: Moment,
    dir: &Path,
    node: NodeId,
    peer: Peer,
) -> Result<usize, Unrestored> {
    if Backup::is_planted(dir)? {
        return Ok(0);
    }
    let backup = reconciled(from.rewind(at.deadline())?, node)?;
    // Before the shards that name them: a restore cut short begins again.
    let lost = bodies(&backup, &Held::of(from.clone()), dir).await?;
    backup.plant(dir, node, peer)?;
    Ok(lost)
}

/// Puts the chunks of objects that the shards of `backup` name, and `held`
/// has, where a node in `dir` keeps them: how many `held` lacks.
async fn bodies(backup: &Backup, held: &Held, dir: &Path) -> Result<usize, Unrestored> {
    let mut shards = BTreeMap::<NamespaceId, Vec<&KvState>>::new();
    for state in backup.shards() {
        let namespace = state.shard().namespace();
        shards.entry(namespace).or_default().push(state.kv());
    }
    let depot = Depot::open(dir.join(CHUNKS))?;
    let mut lost = 0_usize;
    for (namespace, states) in shards {
        let find = |name: ChunkName| Ok(held.get(namespace, name.as_bytes())?.and_then(Chunk::new));
        let carried = bodies::carried(states, find, |chunk| depot.hold(namespace, chunk)).await;
        let missed = carried.map_err(|error| Unrestored::Bodies(namespace, error))?;
        lost = lost.saturating_add(missed);
    }
    Ok(lost)
}

/// The moments `archive` gives back, in words, and those its
/// checks found it does not, a line each.
///
/// # Errors
///
/// When it cannot be read.
pub fn covered(archive: Archive) -> Result<String, Unrestored> {
    let mut chronicled = Vec::new();
    for chronicle in Chronicle::all(&archive)? {
        chronicled.extend(told(&chronicle)?);
    }
    let founding = [ShardId::META, ShardId::FIRST].map(|shard| archive.since(shard));
    let [Some(meta), Some(first)] = founding.map(Result::ok).map(Option::flatten) else {
        let nothing = || "nothing yet".to_owned();
        return Ok(Some(chronicled.join("\n"))
            .filter(|told| !told.is_empty())
            .unwrap_or_else(nothing));
    };
    let covered = between(meta.max(first), archive.until()?);
    let checks = Audit::of(archive).unsound()?;
    let unsound = checks.iter().filter_map(unsound);
    Ok(std::iter::once(covered)
        .chain(unsound)
        .chain(chronicled)
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The moments from `since` to `until`, in words.
fn between(since: Deadline, until: Option<Deadline>) -> String {
    match until {
        Some(until) if until >= since => format!("{} to {}", Moment::at(since), Moment::at(until)),
        Some(_) | None => "nothing yet".to_owned(),
    }
}

/// The moments `chronicle` gives a BFT shard back at, in words, if any.
fn told(chronicle: &Chronicle) -> Result<Option<String>, Broken> {
    let covered = chronicle.covered()?;
    Ok(covered.map(|covered| {
        let since = covered.since().map_or_else(
            || "its beginning".to_owned(),
            |since| Moment::of(since).to_string(),
        );
        let until = Moment::of(covered.until());
        format!("{} (bft): {since} to {until}", chronicle.shard())
    }))
}

/// What to say of `check`, when it found that the archive does not restore.
#[must_use]
pub fn unsound(check: &Check) -> Option<String> {
    let Verdict::Unsound(reason) = &check.verdict else {
        return None;
    };
    let (from, to) = (Moment::at(check.from), Moment::at(check.to));
    Some(format!(
        "{} does not restore between {from} and {to}: {reason}",
        check.shard
    ))
}

/// `backup` with the records of its meta shard put right, as the module
/// says, for `node` to hold every shard alone.
fn reconciled(mut backup: Backup, node: NodeId) -> Result<Backup, Unrestored> {
    let registry = registry(&backup)?;
    let known: BTreeSet<NamespaceId> = registry
        .namespaces()
        .map(|(_, namespace)| namespace.id())
        .collect();
    let mut planted = Vec::new();
    let mut strange = Vec::new();
    for (shard, last) in backup.planting() {
        if shard.id() == ShardId::META {
            continue;
        }
        if known.contains(&shard.namespace()) {
            planted.push(Placement::new(shard.clone(), BTreeSet::from([node]), last));
        } else {
            strange.push(shard.id());
        }
    }
    // Its namespace was only being made: nothing was written to it.
    for shard in strange {
        backup.leave_out(shard);
    }
    backup.amend(ShardId::META, registry.reconcile(&planted)?)?;
    let righted = self::registry(&backup)?;
    for (name, namespace) in righted.namespaces() {
        if namespace.assurance() == Assurance::Cft && righted.map(namespace.id()).is_none() {
            return Err(Unrestored::Partial(Some(name.clone())));
        }
    }
    Ok(backup)
}

/// What the meta shard of `backup` records.
fn registry(backup: &Backup) -> Result<Registry, Unrestored> {
    let meta = backup
        .shards()
        .find(|state| state.shard().id() == ShardId::META)
        .ok_or(Unrestored::Partial(None))?;
    Registry::read(meta.kv()).map_err(|error: Unread<_>| Unrestored::Registry(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_consensus::NodeId;
    use oleaph_raft::{Archive, Backup, Check, Deadline, Verdict};
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardState, Split};
    use oleaph_storage::{Command, KvState, Memory, Sure as _, Version, WriteBatch};

    use super::{Unrestored, reconciled, registry};

    #[test]
    fn an_archive_covers_nothing_before_it_reaches_its_first_base() {
        let between =
            |until: Option<u64>| super::between(Deadline::new(60_000), until.map(Deadline::new));
        assert_eq!(between(None), "nothing yet");
        assert_eq!(between(Some(59_999)), "nothing yet");
        let one = "1970-01-01T00:01:00.000Z to 1970-01-01T00:01:00.000Z";
        assert_eq!(between(Some(60_000)), one);
    }

    #[test]
    fn a_check_that_found_nothing_wrong_says_nothing() {
        let said = |verdict| {
            let (from, to) = (Deadline::new(0), Deadline::new(60_000));
            super::unsound(&Check::new(ShardId::FIRST, from, to, verdict))
        };
        assert_eq!(said(Verdict::Sound), None);
        let told = said(Verdict::Unsound("a gap".to_owned())).unwrap();
        let wanted = "s1 does not restore between 1970-01-01T00:00:00.000Z \
                      and 1970-01-01T00:01:00.000Z: a gap";
        assert_eq!(told, wanted);
    }

    /// The first shard split at `m`: both halves, as of entry 7.
    fn halves() -> [(ShardState, u64); 2] {
        let mut left = ShardState::default();
        let _applied = left.apply(
            Version::new(1),
            Command::Kv(WriteBatch::new().put("a", "1")),
        );
        let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
        let (_, right) = left.split(&split, Memory::default()).sure().unwrap();
        [(left, 7), (right, 7)]
    }

    /// The meta shard, which recorded nothing.
    fn meta() -> (ShardState, u64) {
        let shard = Shard::whole(NamespaceId::DEFAULT, ShardId::META);
        (ShardState::new(shard, KvState::default()), 3)
    }

    #[test]
    fn the_records_are_put_right_for_the_shards_that_came_back() {
        let [left, right] = halves();
        let strange = Shard::whole(NamespaceId::new(9), ShardId::new(5));
        let strange = (ShardState::new(strange, KvState::default()), 7);
        let backup = Backup::new([meta(), left, right, strange]);
        let righted = reconciled(backup, NodeId::new(4)).unwrap();
        let registry = registry(&righted).unwrap();
        assert_eq!(registry.next(), ShardId::new(3), "after the last");
        for shard in [ShardId::FIRST, ShardId::new(2)] {
            let placement = registry.placement(shard).unwrap();
            assert_eq!(placement.replicas(), &BTreeSet::from([NodeId::new(4)]));
        }
        assert!(registry.map(NamespaceId::DEFAULT).is_some(), "whole");
        let shards: Vec<ShardId> = righted.planting().map(|(shard, _)| shard.id()).collect();
        assert_eq!(
            shards,
            [ShardId::META, ShardId::FIRST, ShardId::new(2)],
            "none of a namespace nobody made"
        );
    }

    #[test]
    fn a_part_of_the_shards_is_refused() {
        let [left, right] = halves();
        for part in [vec![meta(), left], vec![meta(), right.clone()]] {
            assert!(matches!(
                reconciled(Backup::new(part), NodeId::new(4)),
                Err(Unrestored::Partial(Some(_)))
            ));
        }
        assert!(matches!(
            reconciled(Backup::new([right]), NodeId::new(4)),
            Err(Unrestored::Partial(None))
        ));
        assert_eq!(
            super::covered(Archive::new("nowhere".into())).unwrap(),
            "nothing yet"
        );
    }
}
