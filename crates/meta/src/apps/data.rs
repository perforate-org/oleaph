//! Which formats the data of each app may be in, as the meta shard records
//! it, and the changes of the one that is written: what
//! `specs/shapes/shapes.qnt` says of the records.
//!
//! ```text
//! formats/<digest [u8; 32]>               the formats that a body knows, as text,
//!                                         unless its data never changed
//! data/<id u32 BE><name>                  the formats that the app's data may be
//!                                         in, and the one it is to come to
//! looked/<id u32 BE><name>/<shard u64 BE> how far a shard is
//! ```
//!
//! A version may run only if it reads all that may be there. It writes the
//! format of before at first. Once every key is in a shard that runs it, the
//! format changes to its newest, and each shard rewrites the values that it
//! holds. The formats of before leave the records once all are rewritten.
//!
//! A version of before that cannot read the new format runs again after the
//! same in the other direction: the one that runs rewrites the values first.
//!
//! What an app may have kept stays known when it is uninstalled, as the data
//! stays too.
//!
//! An app's data begins as its setup leaves it ([`starting`]), and that of one
//! that stands in for another for a pull request ends with it ([`stand_ins`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;

use oleaph_changes::Change;
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_consensus::Transaction;
use oleaph_data::{Format, Formats};
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{
    Abort, AppName, Debut, Digest, Edition, Editions, KvStateOn, Medium, Spans, Start, WriteBatch,
    Writing,
};

use self::looked::{Far, Look, Looked};
use super::history::Act;
use super::{app_key, editions, keep, named_key, spelled, turn, versions};
use crate::{Result, Unread};

pub(crate) mod looked;
pub(crate) mod stand_ins;
pub(crate) mod starting;

/// What the key of the formats of a body begins with.
const FORMATS: &[u8] = b"formats/";
/// The prefix of the key of every app's data's formats.
pub(super) const DATA: &[u8] = b"data/";
/// The first key after those.
pub(super) const DATA_END: &[u8] = b"data0";

/// Why an app does not get a version of it, by the format of its data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Misfit {
    /// It does not read this format, which some of the data may be in.
    #[error("some of its data may be in the format {0}, which this version does not read")]
    Unreadable(Format),
    /// It cannot write this format, which the version that the others get reads,
    /// so nobody can get it before everybody does.
    #[error(
        "this version cannot write format {0}, which the version that runs reads: nobody can get \
         it before everybody does"
    )]
    Hasty(Format),
    /// It cannot write this format, so none of before could run again, and nobody
    /// said that this is meant.
    #[error("{}", Abort::Parting(*.0))]
    Parting(Format),
}

const UNREADABLE: u8 = 1;
const HASTY: u8 = 2;
const PARTING: u8 = 3;

impl Misfit {
    /// Writes `(1 unreadable | 2 hasty | 3 parting) format u32`.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        let (tag, format) = match self {
            Self::Unreadable(format) => (UNREADABLE, format),
            Self::Hasty(format) => (HASTY, format),
            Self::Parting(format) => (PARTING, format),
        };
        out.push(tag);
        put(out, format);
    }

    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let why = match reader.read::<u8>()? {
            UNREADABLE => Self::Unreadable,
            HASTY => Self::Hasty,
            PARTING => Self::Parting,
            other => return Err(DecodeError::Tag(other)),
        };
        format(reader).map(why)
    }
}

/// The format that an app's data is to be in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Goal {
    format: Format,
    /// The stamp of the records since which only the version that now runs does.
    since: u64,
    /// The version that runs once it is so, and who asked for that.
    back: Option<(Digest, Act)>,
}

/// The formats that an app's data may be in, and the one it is to come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Data {
    present: BTreeSet<Format>,
    goal: Option<Goal>,
}

impl Data {
    /// That of an app all of whose data is in `format`.
    fn all(format: Format) -> Self {
        Self {
            present: BTreeSet::from([format]),
            goal: None,
        }
    }

    /// The formats that some of the data may be in, the oldest first.
    fn present(&self) -> impl Iterator<Item = Format> {
        self.present.iter().copied()
    }

    /// The format that the app is to write once all its shards run its version.
    fn goal(&self) -> Option<Format> {
        self.goal.as_ref().map(|goal| goal.format)
    }

    /// The version that the app goes back to once its data is in that format.
    fn back(&self) -> Option<Edition> {
        let (digest, _) = self.goal.as_ref()?.back.as_ref()?;
        Some(Edition::of(*digest))
    }

    /// Whether a change of the format is under way, for which the app's shards
    /// are to say how far they are.
    pub(crate) fn changes(&self) -> bool {
        self.goal.is_some() || self.present.len() > 1
    }

    /// Whether a version that knows `formats` reads all that may be there.
    fn readable(&self, formats: &Formats) -> std::result::Result<(), Misfit> {
        let unread = self.present().find(|format| !formats.reads(*format));
        unread.map_or(Ok(()), |format| Err(Misfit::Unreadable(format)))
    }

    /// Writes `count u8 | format u32* | (0 | 1 format u32 | since u64 | (0 | 1
    /// digest | bytes(act)))`.
    ///
    /// # Errors
    ///
    /// When there are more than its count tells.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        super::put_count(out, self.present.len())?;
        self.present().for_each(|format| put(out, format));
        let Some(goal) = &self.goal else {
            out.push(NONE);
            return Ok(());
        };
        out.push(SOME);
        put(out, goal.format);
        out.extend_from_slice(&goal.since.to_le_bytes());
        let Some((digest, act)) = &goal.back else {
            out.push(NONE);
            return Ok(());
        };
        out.push(SOME);
        digest.encode(out);
        put_bytes(out, act.to_string().as_bytes())
    }

    /// Reads what [`Data::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let mut present = BTreeSet::new();
        for _ in 0..reader.read::<u32>()? {
            let format = format(reader)?;
            if present.last().is_some_and(|last| *last >= format) {
                return Err(DecodeError::Invalid);
            }
            let _new = present.insert(format);
        }
        if present.is_empty() {
            return Err(DecodeError::Invalid);
        }
        let goal = if is_some(reader)? {
            Some(Goal {
                format: format(reader)?,
                since: reader.read()?,
                back: if is_some(reader)? {
                    Some((Digest::decode(reader)?, spelled(reader.bytes()?)?))
                } else {
                    None
                },
            })
        } else {
            None
        };
        Ok(Self { present, goal })
    }
}

const NONE: u8 = 0;
const SOME: u8 = 1;

/// Reads whether something follows.
fn is_some(reader: &mut Reader<'_>) -> std::result::Result<bool, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(false),
        SOME => Ok(true),
        other => Err(DecodeError::Tag(other)),
    }
}

fn put(out: &mut Vec<u8>, format: Format) {
    out.extend_from_slice(&format.get().to_le_bytes());
}

fn format(reader: &mut Reader<'_>) -> std::result::Result<Format, DecodeError> {
    match reader.read()? {
        0 => Err(DecodeError::Invalid),
        number => Ok(Format::new(number)),
    }
}

/// The data that a record holds.
pub(super) fn held(record: &[u8]) -> std::result::Result<Data, DecodeError> {
    let mut reader = Reader::new(record);
    let data = Data::decode(&mut reader)?;
    reader.finish()?;
    Ok(data)
}

/// Records in `txn` the formats that the body of `digest` knows.
pub(super) fn know(txn: &mut impl Transaction, digest: Digest, formats: &Formats) {
    if !formats.is_first() {
        txn.put(formats_key(digest), formats.to_string());
    }
}

/// Forgets those in `txn`, with the body.
pub(super) fn unknow(txn: &mut impl Transaction, digest: Digest) {
    txn.delete(formats_key(digest));
}

/// Those that `txn` reads recorded.
fn known(txn: &mut impl Transaction, digest: Digest) -> Result<Formats> {
    let record = txn.get(&formats_key(digest))?;
    Ok(record.map_or_else(|| Ok(Formats::default()), |record| spelled(&record))?)
}

/// What is recorded of the data of an app of a space, if it may have any.
pub(crate) fn read(
    txn: &mut impl Transaction,
    (space, app): (SpaceId, &AppName),
) -> Result<Option<Data>> {
    let record = txn.get(&named_key(DATA, space, app))?;
    Ok(record.map(|record| held(&record)).transpose()?)
}

/// How far an app is with its data, for whoever runs it to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    writing: Writing,
    data: Data,
    looks: Vec<(ShardId, Look)>,
}

impl Migration {
    /// How far each shard that said so is with the change of the format.
    fn shards(&self) -> impl Iterator<Item = (ShardId, Far<'_>)> {
        let looks = self.looks.iter();
        looks.map(|(shard, look)| (*shard, look.far(self.writing)))
    }

    /// Writes `writing | data | count u32 | (shard u64 | look)*`.
    ///
    /// # Errors
    ///
    /// As [`Look::encode`].
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.writing.encode(out);
        self.data.encode(out)?;
        super::put_count(out, self.looks.len())?;
        for (shard, look) in &self.looks {
            out.extend_from_slice(&shard.get().to_le_bytes());
            look.encode(out)?;
        }
        Ok(())
    }

    /// Reads what [`Migration::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> std::result::Result<Self, DecodeError> {
        let writing = Writing::decode(reader)?;
        let data = Data::decode(reader)?;
        let mut looks = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            looks.push((ShardId::new(reader.read()?), Look::decode(reader)?));
        }
        Ok(Self {
            writing,
            data,
            looks,
        })
    }
}

/// As whoever asked is told: which format the app writes, those that its data
/// may be in, what it is to come to, and a line for each shard while the format
/// changes.
impl fmt::Display for Migration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "writes {}\nholds", self.writing.format())?;
        for format in self.data.present() {
            write!(f, " {format}")?;
        }
        if let Some(goal) = self.data.goal() {
            write!(f, "\nnext {goal}, ")?;
            match self.data.back() {
                Some(version) => write!(f, "then back to version {version}")?,
                None => f.write_str("once every shard runs this version")?,
            }
        }
        for (shard, far) in self.shards() {
            write!(f, "\n{shard} {far}")?;
        }
        Ok(())
    }
}

/// How far an app of a space is with its data, by what `txn` reads: `None` when
/// it is not installed.
pub(crate) fn migration(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
) -> Result<Option<Migration>> {
    let Some(kept) = editions(txn, of.0, of.1)? else {
        return Ok(None);
    };
    let writing = kept.writing();
    Ok(Some(Migration {
        writing,
        data: read(txn, of)?.unwrap_or_else(|| Data::all(writing.format())),
        looks: looked::all(txn, of)?,
    }))
}

/// Records `data`, which has another goal than before or none, in `txn`. What the
/// shards said so far is forgotten: what they say next is news then, and lets the
/// change go on.
fn record(txn: &mut impl Transaction, of: (SpaceId, &AppName), data: &Data) -> Result<()> {
    looked::forget(txn, of)?;
    let mut record = Vec::new();
    data.encode(&mut record)?;
    txn.put(named_key(DATA, of.0, of.1), record);
    Ok(())
}

/// How an app that is not set up yet writes its data, whose install has the
/// number `install` and is of `live`. It writes the newest format that `live`
/// knows from the start, over what an app of the name left there before too:
/// nothing else runs.
fn begin(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (kept, live): (Option<&Editions>, Digest),
    install: u64,
) -> Result<std::result::Result<Writing, Misfit>> {
    let formats = known(txn, live)?;
    let newest = formats.newest();
    let writing = Writing::begun(newest, install);
    // One that this one replaces may have been set up already.
    let before = kept.map(|kept| Data::all(kept.writing().format()));
    let Some(mut data) = read(txn, of)?.or(before) else {
        return Ok(Ok(writing));
    };
    if let Err(misfit) = data.readable(&formats) {
        return Ok(Err(misfit));
    }
    let same = data.present == BTreeSet::from([newest]);
    let _new = data.present.insert(newest);
    data.goal = None;
    record(txn, of, &data)?;
    Ok(Ok(if same {
        writing
    } else {
        writing.switched(newest)
    }))
}

/// Records in `txn` that the app of `kept` is set up, and so may have data.
fn began(txn: &mut impl Transaction, of: (SpaceId, &AppName), kept: &Editions) -> Result<()> {
    if read(txn, of)?.is_none() {
        record(txn, of, &Data::all(kept.writing().format()))?;
    }
    Ok(())
}

/// Has the app of `after`, which runs another version than before from now on,
/// come to the newest format of that. A version that cannot write the format of
/// now writes its own at once, and there is no way back from that: it does so
/// only if `debut` says that the app is to leave that format.
pub(super) fn turned(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    after: Editions,
    debut: Debut,
) -> Result<std::result::Result<Editions, Misfit>> {
    let formats = known(txn, after.live())?;
    let writing = after.writing();
    let mut data = read(txn, of)?.unwrap_or_else(|| Data::all(writing.format()));
    if let Err(misfit) = data.readable(&formats) {
        return Ok(Err(misfit));
    }
    let (newest, writes) = (formats.newest(), formats.writes(writing.format()));
    if !writes && !debut.leaves(writing.format()) {
        return Ok(Err(Misfit::Parting(writing.format())));
    }
    data.goal = None;
    let after = if !writes {
        let _new = data.present.insert(newest);
        after.writes(writing.switched(newest))
    } else if newest == writing.format() {
        after
    } else {
        data.goal = Some(Goal {
            format: newest,
            since: writing.stamp(),
            back: None,
        });
        after
    };
    record(txn, of, &data)?;
    Ok(Ok(after))
}

/// Whether the version of `digest` reads all of the app's data.
pub(super) fn reads(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    digest: Digest,
) -> Result<std::result::Result<(), Misfit>> {
    let formats = known(txn, digest)?;
    let data = read(txn, of)?;
    Ok(data.map_or(Ok(()), |data| data.readable(&formats)))
}

/// Whether the version of `digest` can run for some people beside the one that
/// the others get by `kept`: each reads what the other writes.
pub(super) fn beside(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (kept, digest): (&Editions, Digest),
) -> Result<std::result::Result<(), Misfit>> {
    let read = reads(txn, of, digest)?;
    let format = kept.writing().format();
    let writes = known(txn, digest)?.writes(format);
    Ok(read.and(if writes {
        Ok(())
    } else {
        Err(Misfit::Hasty(format))
    }))
}

/// Has a change of the format wait for each shard to have dropped the version
/// that some people of the app of `kept` got until now.
pub(super) fn alone(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    kept: &Editions,
) -> Result<()> {
    let Some(mut data) = read(txn, of)? else {
        return Ok(());
    };
    let Some(goal) = &mut data.goal else {
        return Ok(());
    };
    goal.since = kept.writing().stamp();
    record(txn, of, &data)
}

/// How a version comes to an app of a space from which no way back is needed.
pub(super) fn for_good(txn: &mut impl Transaction, of: (SpaceId, &AppName)) -> Result<Debut> {
    let kept = editions(txn, of.0, of.1)?;
    Ok(kept.map_or(Debut::Live, |kept| Debut::Leaving(kept.writing().format())))
}

/// Has the app of `kept` go back to the version of `digest`, which does not read
/// all of its data, by `act`: the version that runs rewrites that first, in the
/// newest format that both know. `None` when they have none in common.
pub(super) fn go_back(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    (kept, digest): (&Editions, Digest),
    act: &Act,
) -> Result<Option<Format>> {
    let Some(mut data) = read(txn, of)? else {
        return Ok(None);
    };
    let (runs, next) = (known(txn, kept.live())?, known(txn, digest)?);
    let Some(format) = runs.shared_with(&next) else {
        return Ok(None);
    };
    data.goal = Some(Goal {
        format,
        since: kept.writing().stamp(),
        back: Some((digest, act.clone())),
    });
    record(txn, of, &data)?;
    Ok(Some(format))
}

/// Records in `txn` what a shard's leader says in `looked`, and goes on with the
/// change of the format where that lets it: whether that is news.
///
/// # Errors
///
/// When the records of the app do not read.
pub(crate) fn hear(txn: &mut impl Transaction, looked: &Looked) -> Result<bool> {
    let of = looked.of();
    let (Some(data), Some(kept)) = (read(txn, of)?, editions(txn, of.0, of.1)?) else {
        return Ok(false);
    };
    if !data.changes() || !looked::keep(txn, looked)? {
        return Ok(false);
    }
    go_on(txn, of, data, &kept)?;
    Ok(true)
}

/// What to change in the meta shard's state `kv` before a cluster starts again
/// from it, whose shards keep the apps `kept`.
///
/// A shard may be of a little later than the records. An app that it has by a
/// later one stays as that said: some of its data may be in the format of that.
///
/// # Errors
///
/// When the medium fails, or a record does not decode.
pub fn overtaken<'a, M: Medium>(
    kv: &KvStateOn<M>,
    kept: impl IntoIterator<Item = (SpaceId, &'a AppName, &'a Editions)>,
) -> std::result::Result<WriteBatch, Unread<M::Error>> {
    let mut kept: Vec<_> = kept.into_iter().collect();
    kept.sort_by_key(|(_, _, editions)| editions.writing().stamp());
    let last = kept
        .into_iter()
        .map(|(space, app, editions)| ((space, app), editions));
    // The last of each app stays.
    let last: BTreeMap<_, _> = last.collect();
    let read = |key: &[u8]| {
        let record = kv.latest().get(key).map_err(Unread::Medium)?;
        Ok::<_, Unread<M::Error>>(record.map(|record| record.to_vec()))
    };
    let mut batch = WriteBatch::new();
    for ((space, app), editions) in last {
        let key = app_key(space, app);
        let Some(recorded) = read(&key)? else {
            continue;
        };
        let recorded = Editions::decode(&mut Reader::new(&recorded))?;
        if recorded.writing().stamp() >= editions.writing().stamp() {
            continue;
        }
        batch = batch.put(key, versions(editions));
        let of_data = named_key(DATA, space, app);
        // Without a record of its own, all is as the app wrote it by the older one.
        let of_older = || Data::all(recorded.writing().format());
        let mut data = read(&of_data)?.map_or_else(|| Ok(of_older()), |record| held(&record))?;
        let _new = data.present.insert(editions.writing().format());
        let mut righted = Vec::new();
        let encoded = data.encode(&mut righted);
        encoded.map_err(|_too_many| DecodeError::Invalid)?;
        batch = batch.put(of_data, righted);
    }
    Ok(batch)
}

/// Whether every key of the app is in a shard that is as `is` says.
fn everywhere(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    is: impl Fn(&Look) -> bool,
) -> Result<bool> {
    let mut covered = Spans::default();
    let looks = looked::all(txn, of)?;
    let there = looks.iter().filter(|(_, look)| is(look));
    for span in there.flat_map(|(_, look)| look.keys().iter()) {
        covered.insert(&span);
    }
    Ok(of.1.keys().without(&covered).is_empty())
}

/// Takes the next step of the change of `data` that the reports allow, if any.
/// While some people get another version, the app goes on to no other format, nor
/// back to a version of before.
fn go_on(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    mut data: Data,
    kept: &Editions,
) -> Result<()> {
    let writing = kept.writing();
    let is_shared = kept.candidate().is_some();
    if let Some(goal) = data.goal.clone()
        && goal.format != writing.format()
    {
        if is_shared || !everywhere(txn, of, |look| look.stamp() >= goal.since)? {
            return Ok(());
        }
        let _new = data.present.insert(goal.format);
        if goal.back.is_none() {
            data.goal = None;
        }
        let after = kept.clone().writes(writing.switched(goal.format));
        keep(txn, of, Some(kept), Some(&after))?;
        return record(txn, of, &data);
    }
    let written = BTreeSet::from([writing.format()]);
    if data.present != written {
        if !everywhere(txn, of, |look| look.is_done_with(writing.changed()))? {
            return Ok(());
        }
        data.present = written;
    }
    if is_shared {
        return record(txn, of, &data);
    }
    let back = data.goal.take().and_then(|goal| goal.back);
    record(txn, of, &data)?;
    let Some((digest, act)) = back else {
        return Ok(());
    };
    let mut after = kept.clone();
    // One that was dropped since is not gone back to.
    if after.switch(digest)
        && let Ok(after) = turned(txn, of, after, Debut::Leaving(writing.format()))?
    {
        turn(
            txn,
            of,
            (Some(kept), &after),
            (Change::Switched, digest),
            &act,
        )?;
    }
    Ok(())
}

/// Has no change of the format of an app under way that `kept` says is
/// uninstalled, and forgets what its setup was told and why it failed. What it
/// wrote stays there, and so does what is known of that.
pub(super) fn leave(
    txn: &mut impl Transaction,
    of: (SpaceId, &AppName),
    kept: Option<&Editions>,
) -> Result<()> {
    starting::forget(txn, of);
    let begun = kept.filter(|kept| kept.start() != Start::Running);
    let begun = begun.map(|editions| Data::all(editions.writing().format()));
    if let Some(mut data) = read(txn, of)?.or(begun) {
        data.goal = None;
        record(txn, of, &data)?;
    }
    Ok(())
}

/// Forgets that an app of a space ever had data: it was erased.
fn forget(txn: &mut impl Transaction, of: (SpaceId, &AppName)) -> Result<()> {
    txn.delete(named_key(DATA, of.0, of.1));
    looked::forget(txn, of)
}

/// The key of the formats of the body of `digest`.
fn formats_key(digest: Digest) -> Vec<u8> {
    [FORMATS, digest.bytes()].concat()
}

#[cfg(test)]
pub(crate) mod tests;
