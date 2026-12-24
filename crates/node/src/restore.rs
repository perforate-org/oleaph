//! Founding a new cluster from what an old one left: a backup its console
//! wrote, or the archive its nodes kept, as of a moment.
//!
//! Each shard comes back as its own log had it, and the meta shard's
//! records of the others may be of a little earlier or later. So the
//! records are put right before anything starts: they list the shards that
//! came back and no other, and the next split gets an id none of them has.
//! An archive that lacks a shard which existed at the moment is refused: a
//! part of the keys would be gone without a word.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::ops::Bound;
use std::path::Path;
use std::str::FromStr;
use std::time::UNIX_EPOCH;

use oleaph_client::{Chunk, ChunkName};
use oleaph_meta::{Assurance, NamespaceName, Placement, Registry, Unread};
use oleaph_objects::{Catalog, Depot, Failed, Found, Marking, Put, Refused, Store, When};
use oleaph_raft::{Archive, Audit, Backup, Broken, Check, Deadline, Held, NodeId, Peer, Verdict};
use oleaph_shard::{NamespaceId, ShardId};
use oleaph_storage::{KvState, Sure as _};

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
    /// The records of a namespace's objects do not decode.
    #[error("the objects of {0}: {1}")]
    Catalog(NamespaceId, Refused),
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
    let backup = reconciled(from.rewind(at.0)?, node)?;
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
    let depot = Depot::open(dir.join("chunks"))?;
    let mut lost = 0_usize;
    for (namespace, states) in shards {
        let catalog = Catalog::new(Still(states));
        let marks = Marking::of(&catalog).mark(UNIX_EPOCH).await;
        let marks = marks.map_err(|error| Unrestored::Catalog(namespace, error))?;
        for name in marks.iter() {
            match held.get(namespace, name.as_bytes())?.and_then(Chunk::new) {
                Some(chunk) => depot.hold(namespace, &chunk)?,
                None => lost = lost.saturating_add(1),
            }
        }
    }
    Ok(lost)
}

/// The keys of the shards of a namespace, which nothing changes.
#[derive(Debug)]
struct Still<'a>(Vec<&'a KvState>);

impl Store for Still<'_> {
    async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Failed> {
        let held = self.0.iter().map(|shard| shard.get(key).sure());
        Ok(held.flatten().next().map(Cow::into_owned))
    }

    async fn scan(&self, start: &[u8], end: &[u8], most: usize) -> Result<Found, Failed> {
        let mut found = Found::new();
        for shard in &self.0 {
            let entries = shard.range(Bound::Included(start), Bound::Excluded(end));
            found.extend(entries.take(most).map(|entry| {
                let (key, value) = entry.sure();
                (key.into_owned(), value.into_owned())
            }));
        }
        found.sort_unstable();
        found.truncate(most);
        Ok(found)
    }

    async fn put(&self, _key: Vec<u8>, _value: Vec<u8>, _when: When) -> Result<Put, Failed> {
        Err(Failed::new("nothing changes it"))
    }

    async fn delete(&self, _key: Vec<u8>) -> Result<(), Failed> {
        Err(Failed::new("nothing changes it"))
    }

    async fn hold(&self, _key: &[u8], _chunk: &Chunk) -> Result<(), Failed> {
        Err(Failed::new("nothing changes it"))
    }

    async fn chunk(&self, _key: &[u8], _name: ChunkName) -> Result<Option<Chunk>, Failed> {
        Ok(None)
    }
}

/// The moments `archive` gives back, in words, and those its
/// checks found it does not, a line each.
///
/// # Errors
///
/// When it cannot be read.
pub fn covered(archive: Archive) -> Result<String, Unrestored> {
    let founding = [ShardId::META, ShardId::FIRST].map(|shard| archive.since(shard));
    let [Some(meta), Some(first)] = founding.map(Result::ok).map(Option::flatten) else {
        return Ok("nothing yet".to_owned());
    };
    let covered = between(meta.max(first), archive.until()?);
    let checks = Audit::of(archive).unsound()?;
    let unsound = checks.iter().filter_map(unsound);
    Ok(std::iter::once(covered)
        .chain(unsound)
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The moments from `since` to `until`, in words.
fn between(since: Deadline, until: Option<Deadline>) -> String {
    match until {
        Some(until) if until >= since => format!("{} to {}", Moment(since), Moment(until)),
        Some(_) | None => "nothing yet".to_owned(),
    }
}

/// What to say of `check`, when it found that the archive does not restore.
#[must_use]
pub fn unsound(check: &Check) -> Option<String> {
    let Verdict::Unsound(reason) = &check.verdict else {
        return None;
    };
    let (from, to) = (Moment(check.from), Moment(check.to));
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

/// A moment, as RFC 3339 writes it: `2026-12-23T15:00:00+09:00`, whose
/// seconds may be left out, and may have up to three decimals. The offset
/// must be there: a node does not know the zone of whoever asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moment(Deadline);

/// A text that is no [`Moment`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a moment reads like 2026-12-23T15:00:00+09:00")]
#[non_exhaustive]
pub struct BadMoment;

const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;

impl FromStr for Moment {
    type Err = BadMoment;

    fn from_str(text: &str) -> Result<Self, BadMoment> {
        moment(text).ok_or(BadMoment)
    }
}

/// The moment `text` writes.
fn moment(text: &str) -> Option<Moment> {
    let (date, time) = text.split_once('T')?;
    let mut date = date.split('-');
    let (year, month, day) = (
        number(date.next()?, 4)?,
        number(date.next()?, 2)?,
        number(date.next()?, 2)?,
    );
    if date.next().is_some() {
        return None;
    }
    let (time, ahead) = time
        .strip_suffix('Z')
        .map_or_else(|| offset(time), |time| Some((time, 0)))?;
    let mut time = time.splitn(3, ':');
    let minutes = clock(time.next()?, time.next()?)?;
    let millis = time.next().map_or(Some(0), seconds)?;
    let since = days(year, month, day)?
        .checked_mul(DAY)?
        .checked_add(minutes.checked_sub(ahead)?.checked_mul(MINUTE)?)?
        .checked_add(millis)?;
    Some(Moment(Deadline::new(u64::try_from(since).ok()?)))
}

/// The time `text` writes before its offset, and how many minutes ahead of
/// UTC that is.
fn offset(text: &str) -> Option<(&str, i64)> {
    let (time, offset) = text.split_at_checked(text.rfind(['+', '-'])?)?;
    let (hours, minutes) = offset.get(1..)?.split_once(':')?;
    let minutes = clock(hours, minutes)?;
    let ahead = if offset.starts_with('-') {
        minutes.checked_neg()?
    } else {
        minutes
    };
    Some((time, ahead))
}

/// The number `text` writes in `width` digits.
fn number(text: &str, width: usize) -> Option<i64> {
    let digits = text.len() == width && text.bytes().all(|byte| byte.is_ascii_digit());
    digits.then(|| text.parse().ok()).flatten()
}

/// How many minutes into the day `hours` and `minutes` are.
fn clock(hours: &str, minutes: &str) -> Option<i64> {
    let hours = number(hours, 2).filter(|hours| *hours < 24)?;
    let minutes = number(minutes, 2).filter(|minutes| *minutes < 60)?;
    hours.checked_mul(60)?.checked_add(minutes)
}

/// How many milliseconds `text`, seconds and perhaps decimals of them, is.
fn seconds(text: &str) -> Option<i64> {
    let (whole, decimals) = text.split_once('.').unwrap_or((text, "0"));
    let whole = number(whole, 2).filter(|seconds| *seconds < 60)?;
    let decimals = (1..=3)
        .contains(&decimals.len())
        .then(|| number(&format!("{decimals:0<3}"), 3))??;
    whole.checked_mul(1000)?.checked_add(decimals)
}

/// How many days the day `day` of `month` in `year` is after the Unix
/// epoch's, when there is such a day.
fn days(year: i64, month: i64, day: i64) -> Option<i64> {
    // A guess, then the date it is, counted back.
    let guess = year
        .checked_sub(1970)?
        .checked_mul(365)?
        .checked_add(month.checked_sub(1)?.checked_mul(28)?)?;
    (guess.max(0)..)
        .take(1000)
        .find(|at| date(*at) == Some((year, month, day)))
}

/// The date `days` after the Unix epoch's, by the civil calendar: years are
/// counted from March, so that a leap day ends one, in eras of 400.
fn date(days: i64) -> Option<(i64, i64, i64)> {
    let days = days.checked_add(719_468)?;
    let era = days.checked_div_euclid(146_097)?;
    let day_of_era = days.checked_rem_euclid(146_097)?;
    let leaps = day_of_era
        .checked_div(1_460)?
        .checked_sub(day_of_era.checked_div(36_524)?)?
        .checked_add(day_of_era.checked_div(146_096)?)?;
    let year_of_era = day_of_era.checked_sub(leaps)?.checked_div(365)?;
    let before = year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era.checked_div(4)?)?
        .checked_sub(year_of_era.checked_div(100)?)?;
    let day_of_year = day_of_era.checked_sub(before)?;
    let from_march = day_of_year
        .checked_mul(5)?
        .checked_add(2)?
        .checked_div(153)?;
    let months = from_march
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?;
    let day = day_of_year.checked_sub(months)?.checked_add(1)?;
    let (month, later) = if from_march < 10 {
        (from_march.checked_add(3)?, 0)
    } else {
        (from_march.checked_sub(9)?, 1)
    };
    let year = era
        .checked_mul(400)?
        .checked_add(year_of_era)?
        .checked_add(later)?;
    Some((year, month, day))
}

impl fmt::Display for Moment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = i64::try_from(self.0.millis()).unwrap_or(i64::MAX);
        let (days, within) = (at.div_euclid(DAY), at.rem_euclid(DAY));
        let (year, month, day) = date(days).unwrap_or_default();
        let (minute, within) = (within.div_euclid(MINUTE), within.rem_euclid(MINUTE));
        let (hours, minutes) = (minute.div_euclid(60), minute.rem_euclid(60));
        let (seconds, millis) = (within.div_euclid(1000), within.rem_euclid(1000));
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{millis:03}Z"
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use oleaph_client::Chunk;
    use oleaph_consensus::NodeId;
    use oleaph_objects::{Store as _, When};
    use oleaph_raft::{Archive, Backup, Check, Deadline, Verdict};
    use oleaph_shard::{Epoch, NamespaceId, Shard, ShardId, ShardState, Split};
    use oleaph_storage::{Command, KvState, Memory, Sure as _, Version, WriteBatch};

    use super::{Moment, Still, Unrestored, reconciled, registry};

    fn read(text: &str) -> Option<u64> {
        text.parse().ok().map(|Moment(at)| at.millis())
    }

    #[test]
    fn a_moment_reads_as_rfc_3339_writes_it() {
        assert_eq!(read("1970-01-01T00:00Z"), Some(0));
        assert_eq!(read("2026-12-23T15:00:00+09:00"), Some(1_798_005_600_000));
        assert_eq!(read("2026-12-23T06:00:00Z"), Some(1_798_005_600_000));
        assert_eq!(read("2026-12-22T23:30-06:30"), Some(1_798_005_600_000));
        assert_eq!(read("2026-12-23T06:00:59.25Z"), Some(1_798_005_659_250));
        assert_eq!(read("2024-02-29T00:00Z"), Some(1_709_164_800_000));
        for bad in [
            "",
            "yesterday",
            "2026-12-23",
            "2026-12-23T15:00:00",
            "2026-02-29T00:00Z",
            "2026-13-01T00:00Z",
            "2026-12-00T00:00Z",
            "2026-12-23T24:00Z",
            "2026-12-23T00:60Z",
            "2026-12-23T00:00:60Z",
            "2026-12-23T00:00:00.Z",
            "2026-12-23T00:00:00.1234Z",
            "2026-12-23-01T00:00Z",
            "2026-1-23T00:00Z",
            "2026-+1-23T00:00Z",
            "26-12-23T00:00Z",
            "2026-12-23T00:00+0900",
            "1969-12-31T23:59Z",
            "1970-01-01T00:00+01:00",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_moment_shows_as_it_reads() {
        // A prime number of milliseconds apart, over 400 years.
        for at in (0..12_622_780_800_000).step_by(9_999_999_967) {
            let moment = Moment(Deadline::new(at));
            assert_eq!(read(&moment.to_string()), Some(at), "{moment}");
        }
        let shown = Moment(Deadline::new(1_798_005_659_250)).to_string();
        assert_eq!(shown, "2026-12-23T06:00:59.250Z");
    }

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

    #[tokio::test]
    async fn the_keys_restored_are_read_and_not_changed() {
        let [(left, _), (mut right, _)] = halves();
        let last = WriteBatch::new().put("z", "2");
        let _applied = right.apply(Version::new(9), Command::Kv(last));
        let still = Still(vec![right.kv(), left.kv()]);
        assert_eq!(still.get(b"a").await.unwrap(), Some(b"1".to_vec()));
        assert_eq!(still.get(b"z").await.unwrap(), Some(b"2".to_vec()));
        assert_eq!(still.get(b"b").await.unwrap(), None);

        let chunk = Chunk::new(b"body".to_vec()).unwrap();
        assert_eq!(still.chunk(b"a", chunk.name()).await.unwrap(), None);
        assert!(still.hold(b"a", &chunk).await.is_err());
        assert!(still.delete(b"a".to_vec()).await.is_err());
        let put = still.put(b"b".to_vec(), Vec::new(), When::Always);
        assert!(put.await.is_err());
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
