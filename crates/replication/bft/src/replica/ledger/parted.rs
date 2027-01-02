//! The start of a shard that came of another.

use std::io::{self, Write};
use std::path::Path;

use oleaph_codec::{DecodeError, Reader};
use oleaph_shard::{FieldedShard, Shard, ShardId, ShardState, Split, Unsplit};
use oleaph_storage::{Fielded, Housing as _, KvState, KvStateOn, Shelf, Version};
use oleaph_wal::disk;

pub use self::reunion::{Unwhole, reunite};
use crate::checkpoint::{Framed, cut};
use crate::committee::Vouchers;
use crate::rejection::{Fault, Faulty as _, Undone};
use crate::replica::certified::{Offshoot, Sapling, Touched};
use crate::replica::imports::Imports;
use crate::replica::listing::{Issue, Unlisted};
use crate::replica::pieces::Piece;
use crate::replica::rules::apps::Apps;
use crate::replica::states::undecodable;
use crate::replica::terms::Terms;
use crate::replica::{Birth, Birthmark, Fate};

mod reunion;

/// The start of a shard a split made, or one founded beside another.
///
/// The ledger of the shard it came of hands it on: the keys from the
/// split on and the bodies of its apps, or nothing of a founded one, and the
/// terms that the other held once it followed the listing that recorded it.
///
/// Every member of the committee makes the same shard at the same block,
/// so every member hands on the same: the new shard's replicas start
/// alike, and their first state needs no certificate of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parted {
    state: FieldedShard,
    apps: Apps,
    terms: Terms,
    /// The trees over its keys and its graph, if they came along.
    sapling: Sapling,
    /// Where its node says what became of it, if it was handed to one.
    mark: Birthmark,
}

impl Parted {
    /// The new shard holding `state`, on `terms`, as a split hands it on,
    /// with no app installed.
    #[must_use]
    pub fn new(state: FieldedShard, terms: Terms) -> Self {
        Self {
            state,
            apps: Apps::new(),
            terms,
            sapling: Sapling::default(),
            mark: Birthmark::default(),
        }
    }

    /// `shard`, founded beside another, on `terms`: it holds nothing.
    pub(in crate::replica) fn founded(shard: Shard, terms: Terms) -> Self {
        let state = ShardState::new(shard, KvState::default());
        Self::new(state.into_medium(), terms)
    }

    /// The same, with `apps` what it keeps for its apps.
    pub(in crate::replica) fn with(self, apps: Apps) -> Self {
        Self { apps, ..self }
    }

    /// The same, for the shard `shard`, which holds every key of its
    /// space, on `terms`: `None` unless this one does too. Its level is no
    /// earlier than the last that this one settled.
    #[must_use]
    pub fn renamed(self, shard: Shard, terms: Terms) -> Option<Self> {
        let state = self.state.renamed(shard)?;
        Some(Self {
            state,
            terms: terms.since(&self.terms),
            ..self
        })
    }

    /// Has the trees over its keys and its graph go along, a part of those
    /// `offshoot` has: so that it starts without going through all of them.
    ///
    /// # Errors
    ///
    /// When a key cannot be read.
    pub(super) fn grow(&mut self, offshoot: &mut Offshoot) -> Result<(), Fault> {
        self.sapling = offshoot.sapling(&self.state)?;
        Ok(())
    }

    /// The same, for a node to [tell](Parted::tell) what became of it, and
    /// how the replica that hands it on learns of that.
    pub(crate) fn handed(&self) -> (Self, Birth) {
        let (mark, birth) = Birthmark::new();
        let handed = Self {
            mark,
            ..self.clone()
        };
        (handed, birth)
    }

    /// Tells the replica that handed it on what became of it at its node.
    ///
    /// Until it is [`Fate::Kept`], that replica keeps on disk what makes it
    /// again, so it is to be told once this is on disk, not before. The first
    /// told stays, and one that every holder let go of untold is
    /// [`Fate::Lost`].
    pub fn tell(&self, fate: Fate) {
        self.mark.tell(fate);
    }

    /// The new shard's id.
    #[must_use]
    pub const fn shard(&self) -> ShardId {
        self.state.shard().id()
    }

    /// The keys it starts with.
    #[must_use]
    pub const fn kv(&self) -> &KvStateOn<Fielded> {
        self.state.kv()
    }

    /// Who vouches for the new shard from its first epoch, as the
    /// registry listed it, if it did.
    #[must_use]
    pub fn vouchers(&self) -> Option<&Vouchers> {
        self.terms.believes(self.shard())
    }

    /// Writes it framed: its terms and what bodies its apps have as the first
    /// chunk, then their chunks, then the state in its chunks, as [`ShardState::chunks_after`] cuts it.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key or value is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        let (own, apps) = self.lead()?;
        let mut chunks = [vec![own], apps].concat();
        for chunk in self.state.chunks_after(None) {
            chunks.push(chunk?.0);
        }
        out.write_all(&Framed::frame(&chunks)?)
    }

    /// Reads what [`Parted::encode`] wrote, all of `bytes`.
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut chunks = Framed::read(bytes)?.chunks();
        let mut reader = Reader::new(chunks.next().ok_or(DecodeError::Truncated)?);
        let (terms, apps) = led(&mut reader, &mut chunks)?;
        reader.finish()?;
        let state = ShardState::assemble(chunks)?.into_medium();
        Ok(Self::new(state, terms).with(apps))
    }

    /// Keeps its keys in the directory `dir`, which is for them alone, and
    /// writes the rest to `out`, framed: its terms, what bodies its apps have
    /// and what the keys are kept as in the first chunk, then the apps' chunks,
    /// then the head of the state and its graph's pages. It gives the same,
    /// which goes by the files there.
    ///
    /// Keys in files already are linked there, neither read nor written: so
    /// it takes no longer for a large shard. All is on the disk by then but
    /// what `out` took.
    ///
    /// # Errors
    ///
    /// When a file cannot be written or linked, or `out` fails.
    pub fn keep(&self, dir: &Path, out: &mut dyn Write) -> io::Result<Self> {
        disk::create_dir_all(dir)?;
        let mut kept = self.clone();
        kept.state.house(dir).map_err(io::Error::other)?;
        let shelving = kept.state.shelving();
        let shelving = shelving.ok_or_else(|| io::Error::other("keys kept nowhere"))?;
        let shelved = shelving.write().map_err(io::Error::other)?;
        kept.state.shelved(&shelved);
        let (mut own, apps) = self.lead()?;
        shelved.shelf().encode(&mut own)?;
        let mut chunks = [vec![own], apps].concat();
        for chunk in cut(&self.state) {
            chunks.push(chunk?);
        }
        out.write_all(&Framed::frame(&chunks)?)?;
        Ok(kept)
    }

    /// What [`Parted::keep`] kept in `dir`, all of `bytes` being what it wrote
    /// beside. It reads of the files no more than their indexes, and what
    /// changed since they were written.
    ///
    /// # Errors
    ///
    /// When `bytes` hold anything else, or a file is missing or cannot be read.
    pub fn open(dir: &Path, bytes: &[u8]) -> io::Result<Self> {
        let framed = Framed::read(bytes).map_err(undecodable)?;
        let mut chunks = framed.chunks();
        let own = chunks.next().ok_or(DecodeError::Truncated);
        let mut reader = Reader::new(own.map_err(undecodable)?);
        let (terms, apps) = led(&mut reader, &mut chunks).map_err(undecodable)?;
        let shelf = Shelf::decode(&mut reader).map_err(undecodable)?;
        reader.finish().map_err(undecodable)?;
        let head = chunks.next().ok_or(DecodeError::Truncated);
        let head = head.map_err(undecodable)?;
        let keys = Fielded::open(dir, &shelf, &[], Version::new(u64::MAX));
        let keys = keys.map_err(io::Error::other)?;
        let state = FieldedShard::over(keys, head, chunks).map_err(undecodable)?;
        Ok(Self::new(state, terms).with(apps))
    }

    /// Its terms and what bodies its apps have, and then the apps' chunks:
    /// what [`led`] reads.
    fn lead(&self) -> io::Result<(Vec<u8>, Vec<Vec<u8>>)> {
        let mut own = Vec::new();
        self.terms.encode(&mut own)?;
        let apps = self.apps.split_off().cut(&mut own)?;
        let apps = apps.into_iter().filter_map(Piece::into_fresh);
        Ok((own, apps.collect()))
    }

    /// The keys with their trees, what it keeps for its apps, and its terms.
    pub(in crate::replica) fn into_parts(self) -> ((FieldedShard, Sapling), Apps, Terms) {
        ((self.state, self.sapling), self.apps, self.terms)
    }
}

/// The shards that come of `issue`, which the registry records, on the terms
/// `born`: the ones a split of `state` made, with what `apps` keeps, or one
/// founded beside it.
///
/// A split waits only for a prepared transaction or an open import, which wait
/// the first as much as the rest: none is made, or all are. Each new shard
/// starts on the terms that list its committee and leaves.
pub(super) fn issued(
    (state, touched): (&mut FieldedShard, &mut Touched),
    (imports, apps): (&Imports, &Apps),
    (issue, born): (&Issue, Terms),
) -> Result<Option<Parted>, Undone<Unlisted>> {
    match issue {
        Issue::Split(_) if !imports.is_empty() => Err(Unlisted::Importing.into()),
        Issue::Split(split) => {
            let made = part(state, touched, split)?;
            Ok(made.map(|right| Parted::new(right, born).with(apps.split_off())))
        }
        Issue::Founded(shard) => {
            let shard = Shard::whole(state.shard().space(), *shard);
            Ok(Some(Parted::founded(shard, born)))
        }
    }
}

/// Splits `state` as `split` says, if its span is in the split's epoch,
/// with the leaves it changes in `touched`, and returns the keys it hands
/// on; a split made already, or not of this shard, changes nothing.
pub(super) fn part(
    state: &mut FieldedShard,
    touched: &mut Touched,
    split: &Split,
) -> Result<Option<FieldedShard>, Undone<Unlisted>> {
    match state.split(split, Fielded::default()).faulty()? {
        Ok((_halves, right)) => {
            touched.parted(split.at());
            Ok(Some(right))
        }
        Err(Unsplit::Locked) => Err(Unlisted::Locked.into()),
        Err(Unsplit::Misfit(_) | _) => Ok(None),
    }
}

/// Reads what [`Parted::lead`] made: the first part from `own`, and then the
/// apps' chunks from `chunks`.
fn led<'c>(
    own: &mut Reader<'c>,
    chunks: &mut impl Iterator<Item = &'c [u8]>,
) -> Result<(Terms, Apps), DecodeError> {
    let terms = Terms::decode(own)?;
    let apps = Apps::decode(own, chunks)?;
    Ok((terms, apps))
}

#[cfg(test)]
mod tests;
