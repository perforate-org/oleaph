//! What a ledger says of the secrets that its committee deals, of which the
//! random values of its heights are made.
//!
//! The members deal secrets ahead. Each dealer has the root
//! of its deal ordered, and each member that holds its shares of one says so.
//! From these words, whoever reads the same heights finds the same:
//!
//! - A deal is held once a quorum of members said so: `f + 1` of them are
//!   honest, and can open it whatever the others do.
//! - The first `f + 1` deals that are held make a [`Batch`]. One dealer at least
//!   is honest, and tells nobody its secrets.
//! - A height that asks takes the next [`Place`] of the batch as the committee
//!   commits it, whatever its commands come to. Only then do honest members show
//!   their shares of it: so nobody knew its value when its commands were ordered.
//! - Once another committee decides, nothing dealt before counts.
//!
//! `specs/beacon/beacon.qnt` models it. The consensus of a member reads the
//! heights as it commits them, to have the values by when the ledger runs them,
//! and the ledger as it runs them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Write};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{NodeId, Tolerance};
use oleaph_crypto::merkle::Digest;

use crate::hand::Place;
use crate::sitting::Sitting;
use crate::tree::Root;
use crate::wire::{put_count, put_node, read_count, read_node};

/// How many heights later than the one before it each dealer that is not
/// among the first starts, if they still lack one.
const APART: u64 = 32;

/// How much of a batch is left when the next is dealt.
const LEFT: u16 = Place::COUNT >> 1;

const DEALS: u8 = 0;
const HOLDS: u8 = 1;

/// What a member says in the ledger of the deals for one batch: signed, or it
/// counts for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Word {
    /// It dealt one that has this root.
    Deals(u64, Root),
    /// It holds its shares of the one that has this root.
    Holds(u64, Root),
}

impl Word {
    /// Its bytes: `tag u8 | batch u64 | root`.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let (tag, batch, root) = match self {
            Self::Deals(batch, root) => (DEALS, batch, root),
            Self::Holds(batch, root) => (HOLDS, batch, root),
        };
        [&[tag][..], &batch.to_le_bytes(), root.as_bytes()].concat()
    }

    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let (tag, batch) = (reader.read::<u8>()?, reader.read()?);
        let root = Root::decode(&mut reader)?;
        reader.finish()?;
        match tag {
            DEALS => Ok(Self::Deals(batch, root)),
            HOLDS => Ok(Self::Holds(batch, root)),
            _ => Err(DecodeError::Tag(tag)),
        }
    }
}

/// The deals that values are made of, each with its dealer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Batch(BTreeMap<NodeId, Root>);

impl Batch {
    /// The roots, in the order in which a value is made of them.
    pub(crate) fn roots(&self) -> impl Iterator<Item = Root> + '_ {
        self.0.values().copied()
    }
}

/// The place whose value a height has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    batch: Arc<Batch>,
    place: Place,
}

impl Taken {
    /// The deals its value is made of.
    pub(crate) fn batch(&self) -> &Batch {
        &self.batch
    }

    /// The place in each.
    pub(crate) const fn place(&self) -> Place {
        self.place
    }
}

/// A deal for the next batch.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Dealt {
    root: Root,
    holders: BTreeSet<NodeId>,
}

/// Whether anything asked for a value since the committee sits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Need {
    /// Nothing did: nobody deals.
    #[default]
    None,
    /// Something did, or the batch in use runs out, since this height.
    Since(u64),
}

/// The deals that count, and the places taken: see the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draws {
    /// The committee they are of.
    committee: Option<Digest>,
    /// Those to use, the one in use first.
    ready: VecDeque<Arc<Batch>>,
    /// How many places of the first are taken.
    taken: u16,
    /// Which batch is dealt next, from 0.
    number: u64,
    /// The deals for it so far.
    next: BTreeMap<NodeId, Dealt>,
    need: Need,
}

impl Draws {
    /// Learns that `sitting` committed the height that is read next: once
    /// another committee does, nothing dealt before counts.
    pub fn sits(&mut self, sitting: &Sitting) {
        if self.committee != Some(sitting.name()) {
            *self = Self {
                committee: Some(sitting.name()),
                ..Self::default()
            };
        }
    }

    /// Has `height`, which asks for a value, take the next place, if there is
    /// one.
    pub fn take(&mut self, height: u64) -> Option<Taken> {
        let taken = self.ready.front().and_then(|batch| {
            Some(Taken {
                batch: Arc::clone(batch),
                place: Place::new(self.taken)?,
            })
        });
        if taken.is_some() {
            self.taken = self.taken.saturating_add(1);
        }
        if self.taken >= Place::COUNT {
            let _used = self.ready.pop_front();
            self.taken = 0;
        }
        let few = Place::COUNT.saturating_sub(self.taken) <= LEFT;
        let lacks = match self.ready.len() {
            0 => true,
            1 => few,
            _ => false,
        };
        if lacks && self.need == Need::None {
            self.need = Need::Since(height);
        }
        taken
    }

    /// Learns `word`, which `by` is to have said as a member of `sitting`, if
    /// it is one that counts now, and `is_signed` says that it did.
    pub fn hear(
        &mut self,
        (by, word): (NodeId, &[u8]),
        sitting: &Sitting,
        is_signed: impl FnOnce() -> bool,
    ) {
        let Ok(said) = Word::decode(word) else {
            return;
        };
        // What says nothing new costs no look at its signature.
        if !self.is_news(by, said) || !is_signed() {
            return;
        }
        match said {
            Word::Deals(_, root) => {
                let holders = BTreeSet::new();
                let _none = self.next.insert(by, Dealt { root, holders });
            }
            Word::Holds(_, root) => {
                let dealt = self.next.values_mut().find(|dealt| dealt.root == root);
                let _new = dealt.map(|dealt| dealt.holders.insert(by));
                self.complete(sitting.tolerance());
            }
        }
    }

    /// Whether `member` saying `word` would change anything.
    fn is_news(&self, member: NodeId, word: Word) -> bool {
        match word {
            Word::Deals(batch, root) => {
                batch == self.number
                    && !self.next.contains_key(&member)
                    && self.next.values().all(|dealt| dealt.root != root)
            }
            Word::Holds(batch, root) => {
                let mut dealt = self.next.values();
                batch == self.number
                    && dealt.any(|dealt| dealt.root == root && !dealt.holders.contains(&member))
            }
        }
    }

    /// Makes a batch of the deals held, once they are enough. As one word comes
    /// after another, they never are more.
    fn complete(&mut self, tolerance: Tolerance) {
        let held = self.next.iter();
        let held = held.filter(|(_, dealt)| dealt.holders.len() >= tolerance.quorum());
        let held: BTreeMap<NodeId, Root> = held.map(|(node, dealt)| (*node, dealt.root)).collect();
        if held.len() <= tolerance.faults() {
            return;
        }
        self.ready.push_back(Arc::new(Batch(held)));
        self.next.clear();
        self.number = self.number.saturating_add(1);
        self.need = Need::None;
    }

    /// Whether `node`, a member of `sitting`, is to deal at `height`: the first
    /// `f + 1` at once, whichever they are for this batch, and the others one
    /// after another, as long as it is not complete.
    pub(crate) fn has_dealing(&self, node: NodeId, height: u64, sitting: &Sitting) -> bool {
        let Need::Since(since) = self.need else {
            return false;
        };
        let Some(rank) = sitting.behind(self.number, node) else {
            return false;
        };
        let faults = u64::try_from(sitting.tolerance().faults()).unwrap_or(u64::MAX);
        let waits = rank.saturating_sub(faults).saturating_mul(APART);
        !self.next.contains_key(&node) && height.saturating_sub(since) >= waits
    }

    /// Whether another member than `node` had `root` ordered as its own deal,
    /// which it saw on its way: `node` is to deal another.
    pub(crate) fn is_taken(&self, root: Root, node: NodeId) -> bool {
        let mut next = self.next.iter();
        next.any(|(dealer, dealt)| *dealer != node && dealt.root == root)
    }

    /// Whether another batch is to be dealt.
    pub(crate) fn is_dealing(&self) -> bool {
        self.need != Need::None
    }

    /// Which batch is dealt next.
    pub(crate) const fn number(&self) -> u64 {
        self.number
    }

    /// The deals for the next batch that `node` did not say it holds, with
    /// their dealers.
    pub(crate) fn unheld(&self, node: NodeId) -> impl Iterator<Item = (NodeId, Root)> + '_ {
        let dealt = self.next.iter();
        let dealt = dealt.filter(move |(_, dealt)| !dealt.holders.contains(&node));
        dealt.map(|(dealer, dealt)| (*dealer, dealt.root))
    }

    /// Every deal that a value may yet be made of.
    pub(crate) fn roots(&self) -> BTreeSet<Root> {
        let ready = self.ready.iter().flat_map(|batch| batch.roots());
        ready
            .chain(self.next.values().map(|dealt| dealt.root))
            .collect()
    }

    /// Whether a place of `root` is one that no height took yet.
    pub(crate) fn is_ahead(&self, root: Root, place: Place) -> bool {
        let mut later = self.ready.iter();
        let first = later.next();
        let is_of = |batch: &Arc<Batch>| batch.roots().any(|other| other == root);
        first.is_some_and(|batch| is_of(batch) && place.get() >= self.taken)
            || later.any(is_of)
            || self.next.values().any(|dealt| dealt.root == root)
    }

    /// Writes it: `0`, or `1 | committee`, then the count of the batches and of
    /// each the count of its deals and each, `node | root`; how many places are
    /// taken, `u16`; the next batch, `u64`; the count of its deals, and each,
    /// `node | root`, the count of its holders and each; and `0`, or `1` and
    /// since when one is needed.
    ///
    /// # Errors
    ///
    /// When `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        match &self.committee {
            None => out.write_all(&[0])?,
            Some(name) => {
                out.write_all(&[1])?;
                out.write_all(name.as_bytes())?;
            }
        }
        put_count(out, self.ready.len())?;
        for batch in &self.ready {
            put_count(out, batch.0.len())?;
            for (node, root) in &batch.0 {
                put_node(out, *node)?;
                out.write_all(root.as_bytes())?;
            }
        }
        out.write_all(&self.taken.to_le_bytes())?;
        out.write_all(&self.number.to_le_bytes())?;
        put_count(out, self.next.len())?;
        for (node, dealt) in &self.next {
            put_node(out, *node)?;
            out.write_all(dealt.root.as_bytes())?;
            put_count(out, dealt.holders.len())?;
            for holder in &dealt.holders {
                put_node(out, *holder)?;
            }
        }
        match self.need {
            Need::None => out.write_all(&[0]),
            Need::Since(height) => {
                out.write_all(&[1])?;
                out.write_all(&height.to_le_bytes())
            }
        }
    }

    /// Reads what [`Draws::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is none.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let committee = match reader.read::<u8>()? {
            0 => None,
            1 => Some(Digest::new(reader.read()?)),
            tag => return Err(DecodeError::Tag(tag)),
        };
        let ready = (0..read_count(reader)?).map(|_| {
            let dealt = (0..read_count(reader)?)
                .map(|_| Ok((read_node(reader)?, Root::decode(reader)?)))
                .collect::<Result<_, DecodeError>>()?;
            Ok(Arc::new(Batch(dealt)))
        });
        let ready = ready.collect::<Result<_, DecodeError>>()?;
        let (taken, number) = (reader.read()?, reader.read()?);
        let next = (0..read_count(reader)?).map(|_| {
            let (node, root) = (read_node(reader)?, Root::decode(reader)?);
            let holders = (0..read_count(reader)?).map(|_| read_node(reader));
            let holders = holders.collect::<Result<_, _>>()?;
            Ok((node, Dealt { root, holders }))
        });
        let next = next.collect::<Result<_, DecodeError>>()?;
        let need = match reader.read::<u8>()? {
            0 => Need::None,
            1 => Need::Since(reader.read()?),
            tag => return Err(DecodeError::Tag(tag)),
        };
        Ok(Self {
            committee,
            ready,
            taken,
            number,
            next,
            need,
        })
    }
}

#[cfg(test)]
mod tests;
