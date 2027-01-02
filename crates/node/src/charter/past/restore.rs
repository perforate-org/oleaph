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
use std::fmt::Display;
use std::io;
use std::path::Path;

use oleaph_meta::{
    Assurance, Placement, Registry, SpaceName, Unread, carried, module, overtaken, restarted,
};
use oleaph_objects::Depot;
use oleaph_raft::{
    Archive, Audit, Backup, Broken, Check, Deadline, Find, Held, NodeId, Peer, Verdict,
};
use oleaph_shard::{ShardId, ShardState, SpaceId};
use oleaph_storage::{Digest, Edition, Revision, Sure as _};

use crate::args::archival::moment::Moment;
use crate::charter::bodies::{self, CHUNKS, Source, Uncarried};
use crate::charter::past::chronicle::Chronicle;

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
    /// The bodies of a space's objects do not come back.
    #[error("the objects of {0}: {1}")]
    Bodies(SpaceId, Uncarried),
    /// The body of a version that a shard keeps is not there.
    #[error("the body of version {0} of an app is missing")]
    Lacking(Edition),
    /// A record cannot be encoded.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The archive lacks the meta shard, or a part of the keys of a
    /// space.
    #[error(
        "the archive does not hold every shard of {} at that moment: it began too late, or a shard was just being split; ask for another moment",
        .0.as_ref().map_or_else(|| "the cluster".to_owned(), ToString::to_string)
    )]
    Partial(Option<SpaceName>),
}

impl Unrestored {
    /// The version whose body is of `digest` is lacking.
    fn lacking(digest: Digest) -> Self {
        Self::Lacking(Edition::of(digest))
    }
}

impl<E: Display> From<Unread<E>> for Unrestored {
    fn from(error: Unread<E>) -> Self {
        Self::Registry(error.to_string())
    }
}

/// How the bodies of apps are found in a meta shard that an archive has.
pub const BODIES: Find = |meta, digest| module(meta, digest).ok()??.body();

/// Plants the backup in `from` in the node directory `dir`, with `node`,
/// reached as `peer`, as the only voter of every shard, and the chunks of the
/// objects they name: how many of those the backup lacks.
///
/// A node that restored before holds its shards already, and goes on from
/// them.
///
/// # Errors
///
/// When the backup cannot be read, or not planted.
pub async fn backup(
    from: &Path,
    dir: &Path,
    node: NodeId,
    peer: Peer,
) -> Result<usize, Unrestored> {
    if Backup::is_planted(dir)? {
        return Ok(0);
    }
    let backup = Backup::read(from)?;
    // A backup of a node that held some shards alone gives those back.
    let backup = match reconciled(backup.clone(), node, || Ok(None)) {
        Err(Unrestored::Partial(_)) => backup,
        reconciled => reconciled?,
    };
    let kept = from.join(CHUNKS);
    // One written before backups held them lacks them all. Opening it would
    // make it, and the backup stays as it is.
    let kept = kept.is_dir().then(|| Depot::open(kept)).transpose()?;
    // Before the shards that name them: a restore cut short begins again.
    let lost = bodies(&backup, &kept, dir).await?;
    backup.plant(dir, node, peer)?;
    Ok(lost)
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
    let at = at.deadline();
    let backup = reconciled(from.rewind(at, BODIES)?, node, || Ok(from.recorded(at)?))?;
    let lost = bodies(&backup, &Held::of(from.clone()), dir).await?;
    backup.plant(dir, node, peer)?;
    Ok(lost)
}

/// Puts the chunks that the objects of `backup` lie in, and `source` has,
/// where a node in `dir` keeps them: how many it lacks.
async fn bodies(
    backup: &Backup,
    source: &(impl Source + Sync),
    dir: &Path,
) -> Result<usize, Unrestored> {
    let depot = Depot::open(dir.join(CHUNKS))?;
    let gathered = bodies::gathered(backup, source, &depot).await;
    gathered.map_err(|(space, error)| Unrestored::Bodies(space, error))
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
            |since| Moment::from(since).to_string(),
        );
        let until = Moment::before(covered.until());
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

/// Records in the meta shard of `backup` the bodies that its shards lack.
///
/// They are those of the versions of apps that the shards keep, from
/// `source`, which is the meta shard of about that time: the clocks of
/// shards differ a little. Without a meta shard there is nothing to put
/// right.
///
/// # Errors
///
/// [`Unrestored::Lacking`] when it is not there either.
pub fn completed(
    backup: &mut Backup,
    source: impl FnOnce() -> Result<Option<ShardState>, Unrestored>,
) -> Result<(), Unrestored> {
    let Ok(meta) = meta(backup) else {
        return Ok(());
    };
    let mut lacking = BTreeSet::new();
    for shard in backup.shards() {
        let kept = shard.kv().apps().flat_map(|(_, versions)| versions.all());
        lacking.extend(kept.filter(|digest| module(meta.kv(), *digest).sure().is_none()));
    }
    let Some(first) = lacking.first() else {
        return Ok(());
    };
    let source = source()?.ok_or_else(|| Unrestored::lacking(*first))?;
    for digest in lacking {
        let found = carried(source.kv(), digest).sure();
        backup.amend(
            ShardId::META,
            found.ok_or_else(|| Unrestored::lacking(digest))?,
        )?;
    }
    Ok(())
}

/// `backup` with the records of its meta shard put right, as the module
/// says, for `node` to hold every shard alone. What it lacks of the bodies of
/// apps is in `source`.
fn reconciled(
    mut backup: Backup,
    node: NodeId,
    source: impl FnOnce() -> Result<Option<ShardState>, Unrestored>,
) -> Result<Backup, Unrestored> {
    let registry = registry(&backup)?;
    let known: BTreeSet<SpaceId> = registry.spaces().map(|(_, space)| space.id()).collect();
    let mut planted = Vec::new();
    let mut strange = Vec::new();
    for (shard, last, course) in backup.planting() {
        if shard.id() == ShardId::META {
            continue;
        }
        if known.contains(&shard.space()) {
            let placed = Placement::new(shard.clone(), BTreeSet::from([node]), last);
            planted.push(placed.on(course));
        } else {
            strange.push(shard.id());
        }
    }
    // Its space was only being made: nothing was written to it.
    for shard in strange {
        backup.leave_out(shard);
    }
    let ahead = revisions(&backup);
    backup.amend(ShardId::META, registry.reconcile(&planted, &ahead)?)?;
    let mut kept = Vec::new();
    for state in backup.shards() {
        let space = state.shard().space();
        kept.extend(state.kv().apps().map(|(app, of)| (space, app, of)));
    }
    let overtaken = overtaken(meta(&backup)?.kv(), kept)?;
    backup.amend(ShardId::META, overtaken)?;
    let righted = self::registry(&backup)?;
    let restarted = restarted(meta(&backup)?.kv(), |space| righted.revision(space));
    backup.amend(ShardId::META, restarted?)?;
    completed(&mut backup, source)?;
    for (name, space) in righted.spaces() {
        if space.assurance() == Assurance::Cft && righted.map(space.id()).is_none() {
            return Err(Unrestored::Partial(Some(name.clone())));
        }
    }
    Ok(backup)
}

/// The latest revision of its space's apps that any shard of `backup` is at.
fn revisions(backup: &Backup) -> BTreeMap<SpaceId, Revision> {
    let mut latest: BTreeMap<SpaceId, Revision> = BTreeMap::new();
    for state in backup.shards() {
        let kept = latest.entry(state.shard().space()).or_default();
        *kept = state.kv().revision().max(*kept);
    }
    latest
}

/// What the meta shard of `backup` records.
fn registry(backup: &Backup) -> Result<Registry, Unrestored> {
    Ok(Registry::read(meta(backup)?.kv())?)
}

/// The meta shard of `backup`.
fn meta(backup: &Backup) -> Result<&ShardState, Unrestored> {
    let mut shards = backup.shards();
    let meta = shards.find(|state| state.shard().id() == ShardId::META);
    meta.ok_or(Unrestored::Partial(None))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use oleaph_consensus::NodeId;
    use oleaph_raft::{Archive, Backup, Check, Deadline, Verdict};
    use oleaph_shard::{Epoch, Shard, ShardId, ShardState, SpaceId, Split};
    use oleaph_storage::{
        AppName, Command, Digest, Editions, Install, KvState, Lineup, Listed, Memory, Revision,
        Sure as _, Version, WriteBatch,
    };

    use super::{SpaceName, Unrestored, completed, module, reconciled, registry};
    use crate::chores::install::discard::tests::{founded, leading};

    #[test]
    fn an_archive_covers_nothing_before_it_reaches_its_first_base() {
        let between = |until: Option<u64>| {
            super::between(
                Deadline::from_millis(60_000),
                until.map(Deadline::from_millis),
            )
        };
        assert_eq!(between(None), "nothing yet");
        assert_eq!(between(Some(59_999)), "nothing yet");
        let one = "1970-01-01T00:01:00.000000000Z to 1970-01-01T00:01:00.000000000Z";
        assert_eq!(between(Some(60_000)), one);
    }

    #[test]
    fn a_check_that_found_nothing_wrong_says_nothing() {
        let said = |verdict| {
            let (from, to) = (Deadline::ZERO, Deadline::from_millis(60_000));
            super::unsound(&Check::new(ShardId::FIRST, from, to, verdict))
        };
        assert_eq!(said(Verdict::Sound), None);
        let told = said(Verdict::Unsound("a gap".to_owned())).unwrap();
        let wanted = "s1 does not restore between 1970-01-01T00:00:00.000000000Z \
                      and 1970-01-01T00:01:00.000000000Z: a gap";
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
        let shard = Shard::whole(SpaceId::DEFAULT, ShardId::META);
        (ShardState::new(shard, KvState::default()), 3)
    }

    #[test]
    fn the_records_are_put_right_for_the_shards_that_came_back() {
        let [left, right] = halves();
        let strange = Shard::whole(SpaceId::new(9), ShardId::new(5));
        let strange = (ShardState::new(strange, KvState::default()), 7);
        let backup = Backup::new([meta(), left, right, strange]);
        let righted = reconciled(backup, NodeId::new(4), || Ok(None)).unwrap();
        let registry = registry(&righted).unwrap();
        assert_eq!(registry.next(), ShardId::new(3), "after the last");
        for shard in [ShardId::FIRST, ShardId::new(2)] {
            let placement = registry.placement(shard).unwrap();
            assert_eq!(placement.replicas(), &BTreeSet::from([NodeId::new(4)]));
        }
        assert!(registry.map(SpaceId::DEFAULT).is_some(), "whole");
        let shards: Vec<ShardId> = righted.planting().map(|(shard, ..)| shard.id()).collect();
        assert_eq!(
            shards,
            [ShardId::META, ShardId::FIRST, ShardId::new(2)],
            "none of a space nobody made"
        );
    }

    #[test]
    fn records_of_apps_go_past_the_shard_furthest_ahead() {
        let [(mut left, last), right] = halves();
        let lineup = Lineup::new(Revision::new(4), BTreeMap::new());
        let installed = Command::Install(Install::Versions(lineup));
        let _applied = left.apply(Version::new(2), installed);
        let backup = Backup::new([meta(), (left, last), right]);
        let righted = reconciled(backup, NodeId::new(4), || Ok(None)).unwrap();
        let revision = registry(&righted).unwrap().revision(SpaceId::DEFAULT);
        assert_eq!(revision, Revision::new(5));
    }

    #[tokio::test]
    async fn a_meta_shard_gets_the_bodies_that_the_shards_need() {
        let dir = tempfile::tempdir().unwrap();
        let (store, _server) = founded(dir.path());
        let source = leading(&store, ShardId::META).await;
        let app: AppName = "shop".parse().unwrap();
        let body = b"shop 1".to_vec();
        let digest = Digest::component(&body);
        let install = Install::App {
            app: app.clone(),
            body,
        };
        let space = SpaceName::default_name();
        let _done = oleaph_meta::install(&*source, &space, &install)
            .await
            .unwrap();

        let [(mut left, last), right] = halves();
        let runs = BTreeMap::from([(app, Listed::Recorded(Editions::new(digest)))]);
        let lineup = Lineup::new(Revision::new(1), runs);
        let _applied = left.apply(Version::new(2), Command::Install(Install::Versions(lineup)));
        let mut backup = Backup::new([meta(), (left, last), right]);
        assert!(matches!(
            completed(&mut backup, || Ok(None)),
            Err(Unrestored::Lacking(_))
        ));
        completed(&mut backup, || Ok(Some(source.copied()?))).unwrap();
        let recorded = super::meta(&backup).unwrap();
        assert!(module(recorded.kv(), digest).sure().is_some());
    }

    #[test]
    fn a_part_of_the_shards_is_refused() {
        let [left, right] = halves();
        for part in [vec![meta(), left], vec![meta(), right.clone()]] {
            assert!(matches!(
                reconciled(Backup::new(part), NodeId::new(4), || Ok(None)),
                Err(Unrestored::Partial(Some(_)))
            ));
        }
        assert!(matches!(
            reconciled(Backup::new([right]), NodeId::new(4), || Ok(None)),
            Err(Unrestored::Partial(None))
        ));
        assert_eq!(
            super::covered(Archive::new("nowhere".into())).unwrap(),
            "nothing yet"
        );
    }
}
